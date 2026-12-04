import json
import sys
import tempfile
import threading
import unittest
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from urllib.error import HTTPError
from urllib.request import Request, urlopen

sys.path.insert(0, str(Path(__file__).resolve().parent))
import custom_provider


class CustomProviderTests(unittest.TestCase):
    def test_opencode_go_preset_defaults(self):
        preset = custom_provider.PRESETS["opencode-go"]
        self.assertEqual(preset["base_url"], "https://opencode.ai/zen/go/v1")
        self.assertEqual(preset["default_model"], "deepseek-v4.1-flash")
        self.assertEqual(preset["default_key_env"], "OPENCODE_API_KEY")

    def test_validate_upstream_url(self):
        self.assertEqual(
            custom_provider.validate_upstream_url("https://opencode.ai/zen/go/v1/"),
            "https://opencode.ai/zen/go/v1",
        )
        self.assertEqual(
            custom_provider.validate_upstream_url("http://127.0.0.1:8080/v1"),
            "http://127.0.0.1:8080/v1",
        )
        with self.assertRaises(ValueError):
            custom_provider.validate_upstream_url("http://example.com/v1")

    def test_rate_limit_has_a_result_receipt_code(self):
        class RateLimited(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def do_POST(self):
                self.send_error(429, "synthetic limit")

        with HTTPServer(("127.0.0.1", 0), RateLimited) as server:
            upstream = threading.Thread(target=server.serve_forever)
            upstream.start()
            try:
                bridge = custom_provider.Bridge(
                    f"http://127.0.0.1:{server.server_port}/v1", "fixture", "fixture")
                with bridge.listen() as base:
                    request = Request(base + "/chat/completions",
                                      data=b'{"model":"fixture","messages":[],"stream":true}',
                                      headers={"Authorization": "Bearer " + bridge.token,
                                               "Content-Type": "application/json"})
                    with self.assertRaises(HTTPError) as response:
                        urlopen(request, timeout=5)
                    self.assertEqual(response.exception.code, 429)
                    response.exception.close()
                self.assertEqual(bridge.failure.status, 429)
                self.assertEqual(bridge.failure.code, "PROVIDER_RATE_LIMIT")
            finally:
                server.shutdown()
                upstream.join()

    def test_bridge_forwards_sse_and_logs(self):
        seen = {}
        first_frame_read = threading.Event()

        class MockUpstream(BaseHTTPRequestHandler):
            def log_message(self, *a):
                pass

            def do_POST(self):
                seen["path"] = self.path
                seen["auth"] = self.headers.get("Authorization")
                body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                seen["model"] = body["model"]
                frame = b'data: {"choices":[{"index":0,"delta":{"content":"ok"},"finish_reason":"stop"}]}\n'
                end = b'\ndata: [DONE]\n\n'
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.send_header("Content-Length", str(len(frame) + len(end)))
                self.end_headers()
                self.wfile.write(frame)
                seen["streaming"] = first_frame_read.wait(timeout=3)
                self.wfile.write(end)

        srv = HTTPServer(("127.0.0.1", 0), MockUpstream)
        t = threading.Thread(target=srv.serve_forever, daemon=True)
        t.start()
        try:
            with tempfile.TemporaryDirectory() as tmp:
                log_path = Path(tmp) / "live.log"
                bridge = custom_provider.Bridge(
                    f"http://127.0.0.1:{srv.server_port}/v1",
                    "secret-opencode-key",
                    "deepseek-v4.1-flash",
                    log_path=log_path,
                )
                with bridge.listen() as base_url:
                    req = Request(
                        base_url + "/chat/completions",
                        data=json.dumps({"model": "deepseek-v4.1-flash", "messages": [], "stream": True}).encode(),
                        method="POST",
                        headers={"Authorization": "Bearer " + bridge.token, "Content-Type": "application/json"},
                    )
                    with urlopen(req, timeout=5) as resp:
                        self.assertIn(b'"content":"ok"', resp.readline())
                        first_frame_read.set()
                        out = resp.read().decode()
                self.assertTrue(seen["streaming"])
                self.assertIn("[DONE]", out)
                self.assertEqual(seen["path"], "/v1/chat/completions")
                self.assertEqual(seen["auth"], "Bearer secret-opencode-key")
                self.assertEqual(seen["model"], "deepseek-v4.1-flash")
                events = [json.loads(line)["event"] for line in log_path.read_text().splitlines()]
                self.assertEqual(events, ["provider_request", "provider_response"])
        finally:
            srv.shutdown()
            srv.server_close()
            t.join()


if __name__ == "__main__":
    unittest.main()
