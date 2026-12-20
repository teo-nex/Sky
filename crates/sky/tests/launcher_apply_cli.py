"""Exercise the installed launcher contract with a loopback-only model fixture."""
import argparse
import json
import os
import subprocess
import sys
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path


class Model(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def next_call(self, request, tools, turn):
        if turn == 0:
            if getattr(self.server, "block_result", False):
                run = max((self.server.base / "runs").glob("run-*"), key=lambda p: p.stat().st_mtime_ns)
                (run / "RESULT.json").mkdir()
            name = "code_write" if "code_write" in tools else "write"
            args = {"path": "answer.md", "content": "OK\n"}
        elif turn == 1:
            name = "code_verify"
            args = {"complete": True}
            if self.server.edit_during_run:
                self.server.task.write_text("A newer task\n")
        else:
            self.send_error(400, "Unexpected model turn")
            return None
        return name, args

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        tools = {tool["function"]["name"] for tool in request["tools"]}
        turn = self.server.turn
        self.server.turn += 1
        next_call = self.next_call(request, tools, turn)
        if next_call is None:
            return
        name, args = next_call
        call = {"index": 0, "id": f"step{turn}", "type": "function",
                "function": {"name": name, "arguments": json.dumps(args)}}
        frames = [
            {"choices": [{"index": 0, "delta": {"role": "assistant", "tool_calls": [call]},
                          "finish_reason": "tool_calls"}]},
            {"choices": [], "usage": {"prompt_tokens": 100, "completion_tokens": 20}},
        ]
        body = "".join(f"data: {json.dumps(frame)}\n\n" for frame in frames) + "data: [DONE]\n\n"
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body.encode())


def exercise(binary, root, model):
    project = root / "project"
    project.mkdir()
    model.task = project / "TASK.md"
    model.task.write_text("Create answer.md containing OK.\n")
    answer = project / "answer.md"
    base = root / "install"
    subprocess.run([binary, "install", "--prefix", base], env=dict(os.environ, SKY_TELEMETRY="off"), check=True, capture_output=True)
    binary = base / "bin" / ("sky-rs.exe" if os.name == "nt" else "sky-rs")
    engine = "native" if sys.platform == "darwin" else "host"
    subprocess.run([binary, "setup", "--base", base, "--engine", engine, "--model", "fixture", "--base-url",
                    f"http://127.0.0.1:{model.server_port}/v1"], check=True, capture_output=True)
    check = (
        'python3 -I -B -c "from pathlib import Path; '
        "assert Path('answer.md').read_text().strip() == 'OK'\""
    )
    command = [binary, "run", "--engine", engine, "--base", base, "--project", project,
               "--task-file", "TASK.md", "--create", "answer.md", "--check", check]
    env = dict(os.environ, SKY_API_KEY="offline-fixture-token")
    model.base = base
    for scenario in ("preview", "stale_preview", "stale_apply", "blocked_apply", "apply"):
        model.block_result = scenario == "blocked_apply"
        model.task.write_text("Create answer.md containing OK.\n")
        model.turn = 0
        model.edit_during_run = scenario.startswith("stale")
        result = subprocess.run(command + (["--apply"] if scenario.endswith("apply") else []),
                                env=env, capture_output=True, text=True, timeout=45)
        receipt = json.loads(result.stdout)
        assert receipt.get("submitted"), receipt
        assert receipt["changed_file_count"] == 1, receipt
        assert len(receipt["candidate_receipt_sha256"]) == 64, receipt
        assert receipt["source_changed_without_apply"] == model.edit_during_run, receipt
        if scenario == "stale_preview":
            assert model.task.read_text() == "A newer task\n"
            assert (Path(receipt["candidate"]) / "TASK.md").read_text() == "Create answer.md containing OK.\n"
        if scenario == "blocked_apply":
            assert result.returncode == 2 and not receipt["ok"] and receipt["applied"], receipt
            assert receipt["error_code"] == "RESULT_WRITE_FAILED", receipt
            assert receipt["execution_status"] == "DONE", receipt
            run = Path(receipt["artifacts"])
            terminal = [row for row in map(json.loads, (run / "events.jsonl").read_text().splitlines())
                        if row["event"] == "run_done"]
            assert len(terminal) == 1 and terminal[0]["applied"] and terminal[0]["submitted"]
            assert json.loads((run / "APPLY-STATUS.json").read_text())["status"] == "applied"
            assert answer.read_text() == "OK\n"
            answer.unlink()
        elif scenario == "stale_apply":
            assert result.returncode != 0 and receipt["status"] == "FAILED", receipt
            assert "Source changed" in receipt["error"] and not answer.exists(), receipt
        else:
            assert result.returncode == 0 and receipt["status"] == "DONE", receipt
            assert receipt["applied"] == (scenario == "apply"), receipt
            if scenario == "apply":
                assert answer.read_text() == "OK\n"
            else:
                assert not answer.exists()
        print(engine, scenario, receipt["status"], flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, type=Path)
    binary = parser.parse_args().binary.resolve(strict=True)
    with tempfile.TemporaryDirectory() as tmp, HTTPServer(("127.0.0.1", 0), Model) as model:
        thread = threading.Thread(target=model.serve_forever, daemon=True)
        thread.start()
        try:
            exercise(binary, Path(tmp).resolve(), model)
        finally:
            model.shutdown()
            thread.join()
