# SPDX-License-Identifier: MPL-2.0
"""Round-trip admitted long paths through an installed CLI and real OCI tar extraction."""
import argparse
import hashlib
from http.server import HTTPServer
import json
import os
from pathlib import Path
import subprocess
import tempfile
import threading
import time

from launcher_apply_cli import Model


def exercise(binary, root, peer, image):
    base, project = root / "install", root / "project"
    project.mkdir()
    names = ["a" * 96 + ".txt", "b" * 97 + ".txt", "c" * 236 + ".txt",
             "я" * 60 + ".txt", "д" * 52 + "/short.txt",
             "д" * 52 + "/" + "в" * 52 + ".txt", "after.txt"]
    for name in names:
        target = project / name
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(name.encode("utf-8"))
    check = ("from pathlib import Path\n"
             f"names = {names!r}\n"
             "for name in names:\n"
             "    assert Path(name).read_bytes() == name.encode('utf-8'), name\n"
             "assert Path('answer.md').read_text() == 'OK\\n'\n")
    (project / "tests.py").write_text(check, encoding="utf-8")
    before = {name: (project / name).read_bytes() for name in names}
    env = {key: os.environ[key] for key in ("PATH", "SystemRoot", "TEMP", "TMP", "WINDIR") if key in os.environ}
    env.update(HOME=str(root), USERPROFILE=str(root), SKY_API_KEY="fixture-only")

    def cli(*args):
        proc = subprocess.run([str(binary), *map(str, args)], env=env, cwd=root,
                              capture_output=True, timeout=120)
        assert proc.returncode == 0, (proc.returncode, proc.stderr, proc.stdout)
        return json.loads(proc.stdout)

    cli("install", "--prefix", base)
    binary = base / "bin" / ("sky-rs.exe" if os.name == "nt" else "sky-rs")
    cli("setup", "--base", base, "--engine", "docker", "--image", image,
        "--model", "fixture", "--base-url", f"http://127.0.0.1:{peer.server_port}/v1")
    result = cli("run", "--base", base, "--project", project, "--create", "answer.md",
                 "--check", "python3 -B tests.py", "--task", "Create answer.md containing OK and a newline.")
    assert result["ok"] and result["submitted"] and result["status"] == "DONE", result
    receipt = Path(result["artifacts"], "state", "VERIFIED-CANDIDATE.json")
    assert hashlib.sha256(receipt.read_bytes()).hexdigest() == result["candidate_receipt_sha256"]
    assert (Path(result["candidate"]) / "answer.md").read_bytes() == b"OK\n"
    assert all((project / name).read_bytes() == content for name, content in before.items())
    print("OCI checks and independent review preserved 100/101/240-byte, Unicode and nested long paths", flush=True)

    cancel_project = root / "cancel-project"
    for index in range(64):
        parent = cancel_project / f"package{index}" / "src"
        parent.mkdir(parents=True)
        (parent / "input.txt").write_bytes(b"proof")
    marker = root / "CANCEL"
    previous_runs = set((base / "runs").glob("run-*"))
    calls_before = peer.turn
    command = [str(binary), "run", "--base", str(base), "--project", str(cancel_project),
               "--create", "answer.md", "--check", "python3 -c pass",
               "--task", "Create answer.md containing OK and a newline.", "--cancel-file", str(marker)]
    with (root / "cancel.stdout").open("wb") as stdout, (root / "cancel.stderr").open("wb") as stderr:
        proc = subprocess.Popen(command, env=env, cwd=root, stdout=stdout, stderr=stderr)
        try:
            deadline = time.monotonic() + 90
            while proc.poll() is None and time.monotonic() < deadline:
                if any((run / "state/prepared/workspace").is_dir()
                       for run in set((base / "runs").glob("run-*")) - previous_runs):
                    marker.write_bytes(b"1")
                    break
                time.sleep(.01)
            assert marker.exists(), "Fixture must cancel during workspace preparation"
            assert proc.wait(timeout=60) == 2
        finally:
            if proc.poll() is None:
                marker.write_bytes(b"1")
                try:
                    proc.wait(timeout=60)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait()
    result = json.loads((root / "cancel.stdout").read_bytes())
    assert result["status"] == result["error"] == "CANCELLED", result
    assert not result["ok"] and not result["submitted"]
    assert json.loads(Path(result["artifacts"], "RESULT.json").read_bytes()) == result
    assert peer.turn == calls_before, "A cancelled startup must not spend a model call"
    print("Cancellation during preparation retained terminal evidence and made zero provider requests", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--image", required=True)
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    with tempfile.TemporaryDirectory() as tmp, HTTPServer(("127.0.0.1", 0), Model) as peer:
        peer.turn, peer.edit_during_run = 0, False
        thread = threading.Thread(target=peer.serve_forever, daemon=True)
        thread.start()
        try:
            exercise(binary, Path(tmp).resolve(), peer, args.image)
        finally:
            peer.shutdown()
            thread.join()
