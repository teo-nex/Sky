#!/usr/bin/env python3
"""Reproducible benchmark suite comparing Sky's Native Rust runtime vs Python/OCI wrapper.

Measures:
1. Doctor / sandbox probe cold latency (Rust `sky doctor --native` vs Python `sky.py doctor`)
2. MCP stdio server cold startup + JSON-RPC roundtrip (`initialize` + `ping` + `tools/list` + `sky_policy`):
   Rust `sky mcp serve` vs Python `sky.py serve`
3. End-to-end 2-turn worker run + sandboxed check execution latency (deterministic local SSE mock)
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import shutil
import statistics
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
RUST_BIN = ROOT / "crates/sky/target/release/sky"


def stats_ms(samples: list[float]) -> dict:
    """Summarize measured timings, using nearest rank for p95."""
    if not samples:
        raise ValueError("Cannot summarize an empty measurement set")
    s = sorted(samples)
    return {
        "runs": len(s),
        "min_ms": round(s[0], 2),
        "median_ms": round(statistics.median(s), 2),
        "p95_ms": round(s[(95 * len(s) - 1) // 100], 2),
        "max_ms": round(s[-1], 2),
    }


def bench_doctor(install_dir: Path, runs: int = 10) -> dict:
    rust_times = []
    for _ in range(runs):
        t0 = time.perf_counter()
        r = subprocess.run([str(RUST_BIN), "doctor", "--native"], capture_output=True, text=True, check=True)
        rust_times.append((time.perf_counter() - t0) * 1000.0)
        assert json.loads(r.stdout)["ok"] is True

    py_times = []
    for _ in range(runs):
        t0 = time.perf_counter()
        r = subprocess.run([sys.executable, "-I", "-B", str(install_dir / "sky.py"), "doctor"], capture_output=True, text=True, check=True)
        py_times.append((time.perf_counter() - t0) * 1000.0)
        assert json.loads(r.stdout)["ok"] is True

    return {
        "rust_native_doctor": stats_ms(rust_times),
        "python_native_doctor": stats_ms(py_times),
        "speedup_median_x": round(statistics.median(py_times) / statistics.median(rust_times), 2),
    }


def mcp_roundtrip(cmd: list[str], expected_policy: dict) -> float:
    messages = [
        {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-11-25"}},
        {"jsonrpc": "2.0", "id": 2, "method": "ping", "params": {}},
        {"jsonrpc": "2.0", "id": 3, "method": "tools/list", "params": {}},
        {"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "sky_policy", "arguments": {}}},
    ]
    payload = "".join(json.dumps(m) + "\n" for m in messages)
    t0 = time.perf_counter()
    proc = subprocess.run(cmd, input=payload, capture_output=True, text=True, timeout=15)
    elapsed_ms = (time.perf_counter() - t0) * 1000.0
    if proc.returncode:
        raise ValueError(f"MCP exited with status {proc.returncode}")
    rows = [json.loads(line) for line in proc.stdout.splitlines() if line.strip()]
    if [row.get("id") for row in rows] != [m["id"] for m in messages]:
        raise ValueError("Incomplete MCP reply sequence")
    for row in rows:
        result = row.get("result")
        if "error" in row or not isinstance(result, dict) or result.get("isError"):
            raise ValueError("MCP returned an error")
    if not any(t.get("name") == "sky_policy" for t in rows[2]["result"].get("tools", [])):
        raise ValueError("sky_policy was not advertised")
    content = rows[-1]["result"].get("content", [])
    if len(content) != 1 or content[0].get("type") != "text" or json.loads(content[0]["text"]) != expected_policy:
        raise ValueError("sky_policy returned a different policy")
    return elapsed_ms


def bench_mcp(install_dir: Path, policy_path: Path, policy_sha: str, runs: int = 10) -> dict:
    rust_cmd = [str(RUST_BIN), "mcp", "serve", "--policy", str(policy_path), "--policy-sha256", policy_sha]
    py_cmd = [sys.executable, "-I", "-B", str(install_dir / "sky.py"), "serve", "--policy", str(policy_path), "--policy-sha256", policy_sha]
    expected_policy = json.loads(policy_path.read_text(encoding="utf-8"))
    rust_times = [mcp_roundtrip(rust_cmd, expected_policy) for _ in range(runs)]
    py_times = [mcp_roundtrip(py_cmd, expected_policy) for _ in range(runs)]
    return {
        "rust_mcp_roundtrip": stats_ms(rust_times),
        "python_mcp_roundtrip": stats_ms(py_times),
        "speedup_median_x": round(statistics.median(py_times) / statistics.median(rust_times), 2),
    }


def check_wall_times(artifacts: Path) -> list[float]:
    times = []
    with (artifacts / "stderr.log").open(encoding="utf-8") as log:
        for line in log:
            if not line.lstrip().startswith("{"):
                continue
            try:
                event = json.loads(line)
            except json.JSONDecodeError:
                continue
            if isinstance(event, dict) and event.get("event") == "check_done":
                times.append(float(event["wall_ms"]))
    if not times:
        raise ValueError(f"No check completion time recorded in {artifacts}")
    return times


def bench_e2e_native_run(install_dir: Path, proj_dir: Path, port: int, runs: int = 5) -> dict:
    total_times = []
    check_times = []
    env = os.environ.copy()
    env["SKY_API_KEY"] = "bench-key-123"
    for _ in range(runs):
        t0 = time.perf_counter()
        r = subprocess.run(
            [
                sys.executable, "-I", "-B", str(install_dir / "sky.py"), "run",
                "--project", str(proj_dir),
                "--task", "Fix add() in calc.py",
                "--write", "calc.py",
                "--check", "python3 -B test_add.py",
            ],
            capture_output=True,
            text=True,
            env=env,
            check=True,
        )
        total_times.append((time.perf_counter() - t0) * 1000.0)
        res = json.loads(r.stdout)
        assert res["ok"] is True
        check_times.extend(check_wall_times(Path(res["artifacts"])))
    return {
        "e2e_launcher": "python sky.py run",
        "e2e_2turn_wall": stats_ms(total_times),
        "sandbox_check_wall": stats_ms(check_times),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--package", type=Path, required=True, help="Extracted legacy package containing install.py")
    package = parser.parse_args().package.resolve()
    if not (package / "install.py").is_file():
        parser.error("--package must contain install.py")
    assert RUST_BIN.is_file(), f"Build release binary first: {RUST_BIN}"

    turn_state = {"n": 0}

    class MockSSE(BaseHTTPRequestHandler):
        def log_message(self, *a):
            pass

        def do_POST(self):
            length = int(self.headers.get("Content-Length", "0"))
            req = json.loads(self.rfile.read(length))
            tool_names = [t["function"]["name"] for t in req.get("tools", [])]
            read_name = next(n for n in tool_names if "read" in n)
            write_name = next(n for n in tool_names if "write" in n)
            turn_state["n"] += 1
            if turn_state["n"] % 2 == 1:
                calls = [{"index": 0, "id": "call_r1", "type": "function",
                          "function": {"name": read_name, "arguments": json.dumps({"path": "calc.py"})}}]
            else:
                calls = [{"index": 0, "id": "call_w1", "type": "function",
                          "function": {"name": write_name, "arguments": json.dumps({
                              "path": "calc.py", "content": "def add(a, b):\n    return a + b\n", "complete": True
                          })}}]
            frames = [
                {"choices": [{"index": 0, "delta": {"role": "assistant", "content": "", "tool_calls": calls}, "finish_reason": "tool_calls"}]},
                {"choices": [], "usage": {"prompt_tokens": 100, "completion_tokens": 20}},
            ]
            body = b"".join(b"data: " + json.dumps(f).encode() + b"\n\n" for f in frames) + b"data: [DONE]\n\n"
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Connection", "close")
            self.end_headers()
            self.wfile.write(body)

    srv = HTTPServer(("127.0.0.1", 0), MockSSE)
    port = srv.server_port
    t = threading.Thread(target=srv.serve_forever, daemon=True)
    t.start()

    work = Path(tempfile.mkdtemp(prefix="sky-bench-")).resolve()
    install_dir = work / "install"
    proj_dir = work / "project"
    try:
        subprocess.run([sys.executable, "-I", "-B", str(package / "install.py"), "--prefix", str(install_dir)],
                       capture_output=True, text=True, check=True)
        subprocess.run([sys.executable, "-I", "-B", str(install_dir / "sky.py"), "setup",
                        "--native-sandbox", "--model", "mock-model", "--base-url", f"http://127.0.0.1:{port}/v1"],
                       capture_output=True, text=True, check=True)
        proj_dir.mkdir()
        (proj_dir / "calc.py").write_text("def add(a, b):\n    return a - b\n", encoding="utf-8")
        (proj_dir / "test_add.py").write_text("from calc import add\nassert add(2, 3) == 5\n", encoding="utf-8")

        init_res = subprocess.run(
            [sys.executable, "-I", "-B", str(install_dir / "sky.py"), "agent-init",
             "--project", str(proj_dir), "--write", "calc.py", "--check", "python3 -B test_add.py"],
            capture_output=True, text=True, check=True,
        )
        policy_sha = json.loads(init_res.stdout)["policy_sha256"]
        policy_path = proj_dir / ".sky-agent/policy.json"

        report = {
            "platform": f"{sys.platform}-{os.uname().machine}",
            "rust_binary_bytes": RUST_BIN.stat().st_size,
            "doctor": bench_doctor(install_dir, runs=10),
            "mcp_stdio": bench_mcp(install_dir, policy_path, policy_sha, runs=10),
            "e2e_native_run": bench_e2e_native_run(install_dir, proj_dir, port, runs=5),
        }
        print(json.dumps(report, indent=2))
    finally:
        srv.shutdown()
        shutil.rmtree(work, ignore_errors=True)


if __name__ == "__main__":
    main()
