"""Per-run ephemeral loopback bridge for custom OpenAI-compatible HTTPS providers
(e.g. OpenCode Go / DeepSeek, OpenRouter, Together, custom gateways).

Keeps real API keys out of the sky-core worker process environment while
streaming Chat Completions SSE and emitting structured live_log JSONL events.
"""
from provider_error import ProviderError
from contextlib import contextmanager
from http.client import HTTPException
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import hmac
import json
import re
import secrets
import ssl
import sys
import threading
import time
from urllib.error import HTTPError, URLError
from urllib.request import HTTPRedirectHandler, HTTPSHandler, Request, build_opener

MAX_REQUEST = 512_000
MAX_RESPONSE = 16 * 1024 * 1024  # Same wire-body budget as the Rust client.
TURN_DEADLINE_SECONDS = 420
SOCKET_TIMEOUT_SECONDS = 300

PRESETS = {
    "opencode-go": {
        "base_url": "https://opencode.ai/zen/go/v1",
        "default_model": "deepseek-v4.1-flash",
        "default_key_env": "OPENCODE_API_KEY",
    },
}


def validate_upstream_url(url: str) -> str:
    if not isinstance(url, str):
        raise ValueError("Upstream base URL must be a string")
    cleaned = url.strip().rstrip("/")
    if not re.fullmatch(r"https?://[A-Za-z0-9._-]+(?::[1-9][0-9]{0,4})?(?:/[A-Za-z0-9._~:/?#\[\]@!$&'()*+,;=-]*)?", cleaned):
        raise ValueError("Invalid upstream base URL: expected https://host/.../v1 or http://127.0.0.1:PORT/v1")
    if cleaned.startswith("http://") and not re.match(r"^http://(127\.0\.0\.1|localhost)(:[0-9]+)?(/|$)", cleaned):
        raise ValueError("Plain HTTP upstream is only allowed for localhost/127.0.0.1; use https:// for remote providers")
    return cleaned


def _log_event(log_path, event, **fields):
    record = {"ts_ms": int(time.time() * 1000), "event": event, **fields}
    line = json.dumps(record, ensure_ascii=False) + "\n"
    if log_path is not None:
        try:
            with open(log_path, "a", encoding="utf-8") as stream:
                stream.write(line)
                stream.flush()
            return
        except OSError:
            pass
    try:
        sys.stderr.write(line)
        sys.stderr.flush()
    except OSError:
        pass


class NoRedirect(HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


class Bridge:
    """Ephemeral 127.0.0.1 HTTP-to-HTTPS streaming bridge for one Sky worker run."""

    def __init__(self, upstream_url: str, api_key: str, model: str, *, log_path=None, strip_reasoning_effort: bool = False, session_id: str | None = None):
        self.upstream_url = validate_upstream_url(upstream_url)
        self.api_key = api_key
        self.model = model
        self.log_path = log_path
        self.strip_reasoning_effort = strip_reasoning_effort
        # OpenCode Go routes and prompt-caches per conversation and rejects a
        # request without a stable conversation id ("MissingSessionID").
        # One bridge serves one conversation, so a per-bridge id is stable.
        self.session_id = session_id
        self.token = secrets.token_urlsafe(32)
        self.failure = None
        self.requests = 0
        self.lock = threading.Lock()
        self._upstream = build_opener(NoRedirect(), HTTPSHandler(context=ssl.create_default_context()))

    @contextmanager
    def listen(self):
        bridge = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *args):
                pass

            def setup(self):
                super().setup()
                self.connection.settimeout(10)

            def do_POST(self):
                supplied = self.headers.get("Authorization", "")
                if self.path != "/v1/chat/completions" or not hmac.compare_digest(
                    supplied.encode("latin1"), ("Bearer " + bridge.token).encode("ascii")
                ):
                    self._respond_error(403, b"")
                    return

                with bridge.lock:
                    bridge.requests += 1
                    turn_num = bridge.requests
                    if turn_num > 32:
                        self._respond_error(429, b"")
                        return

                    started = time.monotonic()
                    try:
                        size = self.headers.get("Content-Length", "")
                        if not re.fullmatch(r"[0-9]{1,6}", size) or not 0 < int(size) <= MAX_REQUEST:
                            raise ValueError("Invalid Sky model request size")
                        payload = json.loads(self.rfile.read(int(size)))
                        if not isinstance(payload, dict):
                            raise ValueError("Expected a model request object")
                        if payload.get("model") != bridge.model:
                            raise ValueError("Worker requested an unexpected model")
                        if bridge.strip_reasoning_effort or payload.get("reasoning_effort") == "none":
                            payload.pop("reasoning_effort", None)
                        body = json.dumps(payload, ensure_ascii=False).encode("utf-8")
                    except (ValueError, KeyError, TypeError) as exc:
                        bridge.failure = ProviderError(400, str(exc))
                        self._respond_error(400, b"")
                        return

                    _log_event(
                        bridge.log_path,
                        "provider_request",
                        turn=turn_num,
                        model=bridge.model,
                        upstream=bridge.upstream_url,
                        payload_bytes=len(body),
                    )
                    endpoint = bridge.upstream_url + "/chat/completions"
                    request_headers = {
                        "Authorization": "Bearer " + bridge.api_key,
                        "Content-Type": "application/json",
                        "Accept": "text/event-stream",
                        "User-Agent": "sky-native/0.1.0-beta.4",
                    }
                    if bridge.session_id:
                        request_headers["x-opencode-session"] = bridge.session_id
                    req = Request(
                        endpoint,
                        data=body,
                        method="POST",
                        headers=request_headers,
                    )
                    self.response_started = False
                    try:
                        with bridge._upstream.open(req, timeout=SOCKET_TIMEOUT_SECONDS) as resp:
                            status = resp.status
                            if status != 200:
                                raise OSError(f"Unexpected upstream response: HTTP {status}")
                            self.send_response(200)
                            self.send_header("Content-Type", "text/event-stream")
                            self.send_header("Transfer-Encoding", "chunked")
                            self.send_header("Connection", "close")
                            self.end_headers()
                            self.response_started = True
                            size = 0
                            deadline = started + TURN_DEADLINE_SECONDS
                            while True:
                                if time.monotonic() >= deadline:
                                    raise TimeoutError(f"Upstream turn exceeded {TURN_DEADLINE_SECONDS}s deadline")
                                chunk = resp.read1(16384)
                                if not chunk:
                                    break
                                size += len(chunk)
                                if size > MAX_RESPONSE:
                                    raise OSError("Provider response exceeds size limit")
                                self.wfile.write(f"{len(chunk):x}\r\n".encode("ascii"))
                                self.wfile.write(chunk)
                                self.wfile.write(b"\r\n")
                            self.wfile.write(b"0\r\n\r\n")
                            elapsed_ms = int((time.monotonic() - started) * 1000)
                            _log_event(
                                bridge.log_path,
                                "provider_response",
                                turn=turn_num,
                                status=status,
                                elapsed_ms=elapsed_ms,
                                bytes=size,
                            )
                            bridge.failure = None
                    except HTTPError as exc:
                        err_body = ""
                        try:
                            err_body = exc.read(400).decode("utf-8", "replace").strip()
                        except Exception:
                            pass
                        elapsed_ms = int((time.monotonic() - started) * 1000)
                        _log_event(
                            bridge.log_path,
                            "provider_http_error",
                            turn=turn_num,
                            status=exc.code,
                            elapsed_ms=elapsed_ms,
                            body=err_body[:300],
                        )
                        bridge.failure = ProviderError(exc.code, f"Provider HTTP {exc.code}: {exc.reason}")
                        self._respond_error(exc.code if exc.code in (400, 401, 403, 429) else 502, b"")
                    except TimeoutError as exc:
                        elapsed_ms = int((time.monotonic() - started) * 1000)
                        _log_event(bridge.log_path, "provider_timeout", turn=turn_num, elapsed_ms=elapsed_ms)
                        bridge.failure = ProviderError(504, str(exc))
                        self._respond_error(504, b"")
                    except (HTTPException, URLError, OSError) as exc:
                        elapsed_ms = int((time.monotonic() - started) * 1000)
                        _log_event(
                            bridge.log_path,
                            "provider_conn_error",
                            turn=turn_num,
                            elapsed_ms=elapsed_ms,
                            error=str(exc)[:300],
                        )
                        bridge.failure = ProviderError(503, f"Provider connection error: {exc}")
                        self._respond_error(503, b"")

            def _respond_error(self, status, content):
                if getattr(self, "response_started", False):
                    # A missing terminal chunk marks an interrupted stream.
                    self.close_connection = True
                    return
                self.send_response(status)
                self.send_header("Content-Type", "text/plain")
                self.send_header("Content-Length", str(len(content)))
                self.send_header("Connection", "close")
                self.end_headers()
                try:
                    self.wfile.write(content)
                except OSError:
                    pass

        with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
            thread = threading.Thread(target=server.serve_forever, kwargs={"poll_interval": 0.05}, daemon=True)
            thread.start()
            try:
                yield f"http://127.0.0.1:{server.server_port}/v1"
            finally:
                server.shutdown()
                thread.join()
