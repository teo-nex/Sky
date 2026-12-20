"""Cold-process and accepted-task timings. Offline by default; no user project is used."""
import argparse
from contextlib import contextmanager
import hashlib
import json
import math
import os
from pathlib import Path
import platform
import statistics
import subprocess
import sys
import tempfile
import threading
import time
from http.server import HTTPServer

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "crates/sky/tests"))
from launcher_apply_cli import Model
sys.path.insert(0, str(ROOT / "beta"))
sys.path.insert(0, str(ROOT / "beta/runtime"))
from chatgpt_auth import Session
from chatgpt_provider import Bridge


@contextmanager
def route(live_url, chatgpt_prefix):
    if chatgpt_prefix:
        config = json.loads((chatgpt_prefix / "config.json").read_text())
        if config.get("provider") != "chatgpt" or config.get("model") != "gpt-6.2-sol":
            raise ValueError("Expected an existing Sky ChatGPT installation configured for Sol")
        bridge = Bridge(Session(chatgpt_prefix), "gpt-6.2-sol", max_requests=4)
        with bridge.listen() as url:
            yield url, None, bridge.token
        return
    if live_url:
        if not os.environ.get("SKY_API_KEY"):
            raise ValueError("Live mode requires SKY_API_KEY in the environment")
        yield live_url, None, os.environ["SKY_API_KEY"]
        return
    with HTTPServer(("127.0.0.1", 0), Model) as server:
        server.edit_during_run = False
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            yield f"http://127.0.0.1:{server.server_port}/v1", server, "offline-fixture-token"
        finally:
            server.shutdown()
            thread.join()


def invoke(command, *, env=None, stdin=None):
    start = time.perf_counter_ns()
    proc = subprocess.run(command, env=env, input=stdin, capture_output=True,
                          text=True, timeout=670, check=True)
    return (time.perf_counter_ns() - start) / 1e6, proc.stdout


def rpc(command, calls, env):
    messages = [("initialize", {"protocolVersion": "2025-11-25"}), *calls]
    payload = "".join(json.dumps({"jsonrpc": "2.0", "id": i, "method": method, "params": params}) + "\n"
                      for i, (method, params) in enumerate(messages))
    ms, stdout = invoke(command, env=env, stdin=payload)
    rows = [json.loads(line) for line in stdout.splitlines()]
    if [r.get("id") for r in rows] != list(range(len(messages))):
        raise ValueError("Incomplete MCP reply sequence")
    for row in rows:
        if "result" not in row or row["result"].get("isError"):
            raise ValueError("MCP returned an error")
    return ms, json.loads(rows[-1]["result"]["content"][0]["text"])


def summary(samples):
    values = sorted(samples)
    return {"n": len(values), "median_ms": round(statistics.median(values), 2),
            "p95_ms": round(values[math.ceil(.95 * len(values)) - 1], 2),
            "samples_ms": [round(v, 2) for v in samples]}


def run(args, root, endpoint, mock, token):
    binary = args.binary.resolve(strict=True)
    engine = "native" if sys.platform == "darwin" else "host"
    model = "gpt-6.2-sol" if mock is None else "fixture"
    task = "Create answer.md with exactly the three bytes OK followed by a newline. Verify the candidate."
    project = root / "project"
    project.mkdir()
    (project / "TASK.md").write_text(task, encoding="utf-8")
    base = root / "install"
    invoke([binary, "install", "--prefix", base], env=dict(os.environ, SKY_TELEMETRY="off"))
    binary = base / "bin" / ("sky-rs.exe" if os.name == "nt" else "sky-rs")
    invoke([binary, "setup", "--base", base, "--engine", engine, "--model", model,
            "--reasoning-effort", "medium", "--base-url", endpoint])
    if args.builtin_check:
        answer_digest = hashlib.sha256(b"OK\n").hexdigest()
        check = f"sky-file-check sha256 answer.md {answer_digest}"
    else:
        check = """python3 -I -B -c "from pathlib import Path; assert Path('answer.md').read_bytes() == b'OK\\n'" """
    scope = ["--base", base, "--engine", engine, "--project", project, "--scoped", "--read", "TASK.md",
             "--create", "answer.md", "--check", check]
    registration = json.loads(invoke([binary, "agent-init", *scope, "--check-input", "TASK.md",
                                      "--max-jobs", str(args.runs)])[1])
    entry = registration["mcp"]
    command = [entry["command"], *entry["args"]]
    env = dict(os.environ, SKY_API_KEY=token)
    stats = {}
    rows = []
    def sample(key, ms):
        stats.setdefault(key, []).append(ms)

    policy_call = ("tools/call", {"name": "sky_policy", "arguments": {}})
    for i in range(args.runs):
        sample("rust_version", invoke([binary, "--version"])[0])
        sample("python_version", invoke([sys.executable, "-I", "-B", ROOT / "beta/sky.py", "--version"])[0])
        ms, policy = rpc(command, [("ping", {}), ("tools/list", {}), policy_call], env)
        assert policy["schema"] == 2, policy["schema"]
        assert project.samefile(policy["project"]), policy["project"]
        sample("mcp_four_rpc", ms)
        for path in (("direct", "mcp") if mock is not None else ("mcp",)):
            if mock is not None:
                mock.turn = 0
            if path == "direct":
                ms, output = invoke([binary, "run", *scope, "--task", task], env=env)
                receipt = json.loads(output)
            else:
                args_dict = {"request_id": f"bench-{i}", "task": task}
                ms, reply = rpc(command, [("tools/call", {"name": "sky_run", "arguments": args_dict})], env)
                if reply["final"]["state"] != "SUCCEEDED":
                    result = reply["final"].get("result", {})
                    raise RuntimeError(f"Worker failed: {result.get('error')}; usage={result.get('usage')}")
                receipt = reply["final"]["result"]
            assert receipt["ok"] and receipt["submitted"] and not receipt["applied"], receipt.get("error")
            assert (Path(receipt["candidate"]) / "answer.md").read_bytes() == b"OK\n"
            assert receipt["candidate_receipt_sha256"] and not (project / "answer.md").exists()
            assert (project / "TASK.md").read_text() == task
            log = (Path(receipt["artifacts"]) / "stderr.log").read_text()
            events = [json.loads(line) for line in log.splitlines() if line.startswith("{")]
            checks = [event for event in events if event.get("event") == "check_done"]
            assert checks and checks[-1]["exit_code"] == 0 and not checks[-1]["timed_out"]
            sample(path + "_verified_task", ms)
            sample(path + "_last_check", checks[-1]["wall_ms"])
            rows.append({"path": path, "usage": receipt["usage"], "backend": checks[-1]["backend"]})
    return {"platform": platform.platform(), "model": model, "live": mock is None,
            "binary_sha256": hashlib.sha256(binary.read_bytes()).hexdigest(),
            "binary_bytes": binary.stat().st_size, "measurements": {k: summary(v) for k, v in stats.items()},
            "accepted_tasks": rows}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument("--runs", type=int, default=None)
    parser.add_argument("--builtin-check", action="store_true",
                        help="Use the built-in SHA-256 check for cross-platform smoke runs")
    routes = parser.add_mutually_exclusive_group()
    routes.add_argument("--live-sol-url", help="Opt in to real Sol tasks via an authenticated local gateway")
    routes.add_argument("--chatgpt-prefix", type=Path, help="Use the existing Sky OAuth bridge; one task, at most four upstream calls")
    args = parser.parse_args()
    if args.runs is None:
        args.runs = 1 if args.live_sol_url or args.chatgpt_prefix else 10
    if args.chatgpt_prefix and args.runs != 1:
        parser.error("--chatgpt-prefix permits one task only")
    if not 1 <= args.runs <= 64:
        parser.error("--runs must be in 1..64")
    with tempfile.TemporaryDirectory() as directory, route(args.live_sol_url, args.chatgpt_prefix) as transport:
        print(json.dumps(run(args, Path(directory).resolve(), *transport), indent=2))
