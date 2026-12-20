"""Offline verified work replay through an installed sky-rs and local scripted SSE fixture."""
import argparse
import hashlib
import json
import os
import shutil
import stat
import subprocess
import sys
import tempfile
import threading
from http.server import ThreadingHTTPServer
from pathlib import Path

from work_and_check_cli import Provider


class CountedProvider(Provider):
    def do_POST(self):
        self.server.calls += 1
        super().do_POST()


def exercise(binary, root):
    base, ws = root / "install", root / "reports"
    env = {"SKY_TELEMETRY": "off", "PATH": os.environ["PATH"], "HOME": str(root), "SKY_API_KEY": "fixture-only"}

    def cli(*args, expected=0):
        proc = subprocess.run([binary, *args], env=env, cwd=root, text=True, capture_output=True, timeout=30)
        assert proc.returncode == expected, (args, proc.returncode, proc.stderr, proc.stdout)
        return json.loads(proc.stdout or proc.stderr)

    cli("install", "--prefix", base)
    binary = base / "bin/sky-rs"
    work = ["work", "--base", base, "--workspace", ws, "--engine", "host"]
    again = [*work, "--reuse"]

    with ThreadingHTTPServer(("127.0.0.1", 0), CountedProvider) as provider:
        provider.calls = 0
        thread = threading.Thread(target=provider.serve_forever, daemon=True)
        thread.start()
        try:
            cli("setup", "--base", base, "--model", "fixture", "--engine", "host", "--python", sys.executable,
                "--base-url", f"http://127.0.0.1:{provider.server_port}/v1")
            cli(*work, "--prepare")
            task = ws / "TASK.md"
            task.write_text("Calculate the total from the supplied local fixture. Snapshot date: 2026-12-01.")
            order = ws / "Inputs/order.txt"
            order.write_bytes(b"3\n")
            body = "# Orders\n\n3 items.\n"
            reports = []
            for content in [body, body, "# Another accepted version\n"]:
                provider.script = [("report", {"content": content}), ("code_verify", {"complete": True})]
                runs = provider.calls
                result = cli(*work)
                assert provider.calls == runs + 2 and not provider.script
                assert result["checks"] == [{"id": "acceptance", "passed": True}]
                assert result["work_reuse_key_v1"] and Path(result["report"]).read_text() == content
                reports.append(result)
            assert len({r["run_id"] for r in reports}) == 3
        finally:
            provider.shutdown()
            thread.join()

    del env["SKY_API_KEY"]
    recorded_runs = set((base / "runs").iterdir())

    def miss(*args):
        reply = cli(*(args or again), expected=1)
        assert not reply["reused"] and reply["model_calls"] == 0
        return reply

    def hit():
        replay = cli(*again)
        assert replay["ok"] and replay["reused"] and replay["model_calls"] == 0
        assert replay["markdown"] == body and replay["report_sha256"] == hashlib.sha256(body.encode()).hexdigest()
        assert replay["run_id"] in {r["run_id"] for r in reports[:2]}
        return replay

    assert "Multiple" in miss()["error"]
    # A legacy record carries no evidence of the generation settings or binary.
    legacy = Path(reports[-1]["artifacts"]) / "RESULT.json"
    old = json.loads(legacy.read_bytes())
    del old["work_reuse_key_v1"]
    legacy.write_text(json.dumps(old))
    hit()  # two matching receipts with identical report bytes
    (Path(reports[1]["artifacts"]) / "RESULT.json").unlink()

    report = Path(reports[0]["report"])
    original_times = order.stat()
    order.write_bytes(b"8\n")
    os.utime(order, ns=(original_times.st_atime_ns, original_times.st_mtime_ns))
    miss()
    order.write_bytes(b"3\n")
    assert hit()["report"] == str(report)
    (ws / "Inputs/new.csv").write_text("extra\n")
    miss()
    (ws / "Inputs/new.csv").unlink()
    original_task = task.read_bytes()
    task.write_bytes(original_task.replace(b"12-01", b"12-02"))
    miss()
    task.write_bytes(original_task)
    hit()

    alias = root / "different-project"
    shutil.copytree(ws, alias)
    miss("work", "--base", base, "--workspace", alias, "--engine", "host", "--reuse")
    ws.rename(root / "original-project")
    shutil.copytree(root / "original-project", ws)
    miss()
    ws.rename(root / "replacement-project")
    (root / "original-project").rename(ws)
    hit()

    miss(*again, "--model", "another-model")
    config = base / "config.json"
    original_config = config.read_bytes()
    for changed in [dict(reasoning_effort="low"), dict(max_output_tokens=2048),
                    dict(base_url="http://127.0.0.1:1/v1"), dict(provider="custom", upstream_url="https://fixture.invalid/v1")]:
        config.write_text(json.dumps(dict(json.loads(original_config), **changed)))
        miss()
    config.write_bytes(original_config)
    hit()

    for name in ["SELECTION.json", "state/VERIFIED-CANDIDATE.json", "RESULT.json"]:
        evidence = Path(reports[0]["artifacts"]) / name
        before = evidence.read_bytes()
        record = json.loads(before)
        if name == "RESULT.json":
            for changed in [dict(checks=[]), dict(submitted=False), dict(candidate_revision="forged"),
                            dict(report=str(ws / "Inputs/../" / report.name)), dict(run_id=reports[1]["run_id"])]:
                evidence.write_text(json.dumps(dict(record, **changed)))
                miss()
        elif name == "SELECTION.json":
            record["checks"] = [["echo", "ok"]]
            evidence.write_text(json.dumps(record))
            miss()
        else:
            evidence.write_bytes(before + b"\n")
            miss()
        evidence.write_bytes(before)
    hit()
    copy = root / "identical.md"
    original_mode = stat.S_IMODE(report.stat().st_mode)
    copy.write_bytes(report.read_bytes())
    report.unlink()
    miss()
    for link in (os.link, os.symlink):
        link(copy, report)
        miss()
        report.unlink()
    report.write_bytes(b"# damaged\n")
    # Recreating a file under a restrictive umask can change its recorded mode.
    # Restore the mode so this miss tests the content digest alone.
    if os.name == "posix":
        report.chmod(original_mode)
    miss()
    report.write_bytes(copy.read_bytes())
    hit()

    # Even during external writes, a successful response delivers its captured
    # bytes; only a verified digest may appear. A transient mismatch may decline.
    stop = threading.Event()

    def edit_report():
        while not stop.is_set():
            report.write_bytes(b"# damaged\n")
            report.write_bytes(body.encode())

    editor = threading.Thread(target=edit_report)
    editor.start()
    try:
        for _ in range(10):
            proc = subprocess.run([binary, *again], env=env, cwd=root, text=True, capture_output=True, timeout=30)
            assert proc.returncode in (0, 1), proc.stderr
            replay = json.loads(proc.stdout)
            assert replay["model_calls"] == 0
            if replay["reused"]:
                assert replay["markdown"] == body and replay["report_sha256"] == hashlib.sha256(body.encode()).hexdigest()
    finally:
        stop.set()
        editor.join()
    report.write_bytes(copy.read_bytes())
    hit()
    assert set((base / "runs").iterdir()) == recorded_runs
    print(json.dumps({"fresh_runs": 3, "provider_calls_fresh": provider.calls, "provider_calls_reuse": 0,
                      "offline_lookup": True, "race_trials": 10, "new_runs_during_reuse": 0}))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, type=Path)
    with tempfile.TemporaryDirectory() as tmp:
        exercise(parser.parse_args().binary.resolve(strict=True), Path(tmp).resolve())
