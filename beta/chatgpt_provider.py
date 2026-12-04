"""Per-run adapter between Sky's tool loop and the public OpenAI Responses API."""
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import hmac
import json
import re
import secrets
import threading
import time
from urllib.error import HTTPError

from chatgpt_auth import API, OpenAIConnectionError, open_request

MAX_REQUEST = 256_000
MAX_RESPONSE = 4 * 1024 * 1024
DEFAULT_TURN_SECONDS = 300
MAX_TURN_SECONDS = 900
NAMESPACE = "sky"
ERROR_CODES = {
    "subscription_sharing_usage_limit_exceeded": (
        429, "ChatGPT plan usage limit reached. Check chatgpt.com/settings/usage for the reset."),
    "subscription_sharing_usage_unavailable": (403, "ChatGPT plan usage is unavailable for Sky."),
}
HTTP_ERRORS = {
    400: "ChatGPT rejected the model request. Check the selected model and reasoning setting.",
    401: "ChatGPT session is no longer valid. Run chatgpt-login again.",
    403: "This ChatGPT plan does not allow the selected operation.",
    429: "ChatGPT plan usage limit reached. See chatgpt.com/settings/usage.",
}

FAILURE_CODES = {
    400: "PROVIDER_REQUEST_REJECTED",
    401: "PROVIDER_AUTH_REQUIRED",
    403: "PROVIDER_ACCESS_DENIED",
    429: "PROVIDER_RATE_LIMIT",
    503: "PROVIDER_UNAVAILABLE",
    504: "PROVIDER_TIMEOUT",
}


class ProviderError(ValueError):
    def __init__(self, status, message, code=None):
        super().__init__(message)
        self.status = status
        self.code = code or FAILURE_CODES.get(status, "PROVIDER_REQUEST_FAILED")


def validate_turn_seconds(turn_seconds):
    if type(turn_seconds) is not int or not 30 <= turn_seconds <= MAX_TURN_SECONDS:
        raise ValueError(f"Model turn budget must be an integer between 30 and {MAX_TURN_SECONDS} seconds.")


def make_request(payload, model, reasoning):
    if payload["model"] != model:
        raise ValueError("Worker requested an unexpected model.")
    inputs = []
    for message in payload["messages"]:
        role = message["role"]
        content = message.get("content")
        if role == "tool":
            inputs.append({"type": "function_call_output", "call_id": message["tool_call_id"], "output": content})
            continue
        if role not in ("system", "developer", "assistant", "user"):
            raise ValueError("Worker requested an unsupported message role.")
        calls = message.get("tool_calls") or []
        if calls and calls[0]["id"] in reasoning:
            inputs.extend(reasoning[calls[0]["id"]])
        if content:
            inputs.append({"role": "developer" if role == "system" else role, "content": content})
        for call in calls:
            inputs.append({"type": "function_call", "call_id": call["id"], "namespace": NAMESPACE,
                           "name": call["function"]["name"], "arguments": call["function"]["arguments"]})

    tools = []
    for tool in payload.get("tools", []):
        if tool["type"] != "function":
            raise ValueError("Unsupported Sky tool type.")
        tools.append({"type": "function", **tool["function"], "strict": False})
    body = {"model": model, "input": inputs, "stream": True, "store": False,
            "include": ["reasoning.encrypted_content"]}
    if "max_tokens" in payload:
        body["max_output_tokens"] = payload["max_tokens"]
    if tools:
        body["tools"] = [{"type": "namespace", "name": NAMESPACE,
                          "description": "Tools governed by the Sky task contract.", "tools": tools}]
    if payload.get("reasoning_effort"):
        body["reasoning"] = {"effort": payload["reasoning_effort"]}
    return body


def _log_event(log_path, event, **fields):
    record = {"ts": round(time.time(), 3), "event": event, **fields}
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
        import sys
        sys.stderr.write(line)
        sys.stderr.flush()
    except OSError:
        pass


def terminal_response(stream, deadline, turn_seconds=None):
    total = 0
    pending = []
    timed_out = False
    while True:
        if time.monotonic() >= deadline:
            timed_out = True
            break
        line = stream.readline(MAX_RESPONSE + 1)
        if not line or time.monotonic() >= deadline:
            break
        total += len(line)
        if total > MAX_RESPONSE:
            raise ProviderError(502, "ChatGPT response exceeded Sky's transport limit.")
        if line.startswith(b"data:"):
            pending.append(line[5:].strip())
        if line.strip() or not pending:
            continue
        event = json.loads(b"\n".join(pending))
        pending.clear()
        kind = event.get("type")
        response = event.get("response") or {}
        if kind == "response.completed" and response.get("status") == "completed":
            return response, False
        if kind == "response.incomplete" and (response.get("incomplete_details") or {}).get("reason") == "max_output_tokens":
            return response, True
        if kind in ("error", "response.failed", "response.incomplete", "response.cancelled"):
            error = response.get("error") or event.get("error") or event
            code = error.get("code")
            detail = error.get("message") or ""
            status, message = ERROR_CODES.get(code, (502, f"ChatGPT did not complete the model turn ({kind}: {code or detail[:200]})."))
            raise ProviderError(status, message)
    if time.monotonic() >= deadline:
        if turn_seconds is None:
            raise ProviderError(504, "ChatGPT stream timed out before the final response.")
        raise ProviderError(504, f"ChatGPT did not finish the model turn within {turn_seconds} seconds.")
    raise ProviderError(502, "ChatGPT stream ended before a final response.", "PROVIDER_STREAM_INCOMPLETE")


def completion_wire(response, length, reasoning):
    # The core consumes Chat Completions SSE. Only the provider's completed items
    # can become actionable tool calls. Preserve usage as reported by OpenAI.
    text = []
    tool_calls = []
    items = []
    for item in response["output"] if not length else []:
        if item["type"] == "reasoning" and item.get("encrypted_content"):
            items.append(item)
        elif item["type"] == "message":
            for part in item.get("content", []):
                if part["type"] == "refusal":
                    raise ProviderError(422, "ChatGPT declined the model turn.")
                if part["type"] == "output_text":
                    text.append(part["text"])
        elif item["type"] == "function_call":
            if item.get("namespace") not in (None, NAMESPACE):
                raise ProviderError(502, "ChatGPT returned an unexpected tool namespace.")
            tool_calls.append({"index": len(tool_calls), "id": item["call_id"], "type": "function",
                               "function": {"name": item["name"], "arguments": item["arguments"]}})
        elif item["type"] != "reasoning":
            raise ProviderError(502, "ChatGPT returned an unsupported output item.")
    if items and tool_calls:
        reasoning[tool_calls[0]["id"]] = items
    delta = {"role": "assistant", "content": "".join(text)}
    if tool_calls:
        delta["tool_calls"] = tool_calls
    finish = "length" if length else "tool_calls" if tool_calls else "stop"
    frames = [{"choices": [{"index": 0, "delta": delta, "finish_reason": finish}]}]
    if isinstance(response.get("usage"), dict):
        frames.append({"choices": [], "usage": response["usage"]})
    output = b"".join(b"data: " + json.dumps(frame, ensure_ascii=False).encode("utf-8") + b"\n\n"
                      for frame in frames) + b"data: [DONE]\n\n"
    if len(output) > MAX_REQUEST:
        raise ProviderError(502, "ChatGPT output exceeded Sky's model-turn limit.")
    return output


def request_turn(payload, model, token, reasoning, turn_seconds=DEFAULT_TURN_SECONDS,
                 log_path=None, turn_num=None):
    validate_turn_seconds(turn_seconds)
    data = json.dumps(make_request(payload, model, reasoning)).encode("utf-8")
    if len(data) > MAX_RESPONSE:
        raise ProviderError(400, "ChatGPT tool history exceeded the request limit.")
    started = time.monotonic()
    _log_event(log_path, "provider_request", turn=turn_num, model=model,
               reasoning=payload.get("reasoning_effort"), payload_bytes=len(data))
    try:
        deadline = time.monotonic() + turn_seconds
        with open_request(API + "/responses", token=token, body=data,
                          content_type="application/json", timeout=turn_seconds - 10) as stream:
            response, length = terminal_response(stream, deadline, turn_seconds)
    except HTTPError as exc:
        body = ""
        try:
            body = exc.read(400).decode("utf-8", "replace").strip()
        except Exception:
            pass
        elapsed_ms = int((time.monotonic() - started) * 1000)
        _log_event(log_path, "provider_http_error", turn=turn_num, status=exc.code,
                   elapsed_ms=elapsed_ms, body=body[:300])
        status = exc.code if exc.code in HTTP_ERRORS else 502
        msg = HTTP_ERRORS.get(status, f"ChatGPT HTTP {exc.code}: {body[:200] or 'request failed'}")
        raise ProviderError(status, msg) from None
    except TimeoutError as exc:
        elapsed_ms = int((time.monotonic() - started) * 1000)
        _log_event(log_path, "provider_timeout", turn=turn_num, elapsed_ms=elapsed_ms)
        raise ProviderError(504, f"Connection to OpenAI stalled after {elapsed_ms // 1000}s.") from exc
    except OpenAIConnectionError as exc:
        elapsed_ms = int((time.monotonic() - started) * 1000)
        _log_event(log_path, "provider_conn_error", turn=turn_num, elapsed_ms=elapsed_ms, error=str(exc))
        raise ProviderError(503, str(exc)) from exc
    except ProviderError as exc:
        elapsed_ms = int((time.monotonic() - started) * 1000)
        _log_event(log_path, "provider_error", turn=turn_num, status=exc.status,
                   elapsed_ms=elapsed_ms, error=str(exc))
        raise
    elapsed_ms = int((time.monotonic() - started) * 1000)
    usage = response.get("usage") if isinstance(response.get("usage"), dict) else {}
    _log_event(log_path, "provider_response", turn=turn_num, elapsed_ms=elapsed_ms,
               truncated=length, input_tokens=usage.get("input_tokens"),
               output_tokens=usage.get("output_tokens"))
    return completion_wire(response, length, reasoning)


class Bridge:
    """An ephemeral loopback listener for one already scoped native worker."""
    def __init__(self, session, model, turn_seconds=DEFAULT_TURN_SECONDS, log_path=None, *, max_requests=32):
        validate_turn_seconds(turn_seconds)
        if type(max_requests) is not int or not 1 <= max_requests <= 32:
            raise ValueError("ChatGPT request limit must be in 1..32")
        self.max_requests = max_requests
        self.session = session
        self.model = model
        self.turn_seconds = turn_seconds
        self.log_path = log_path
        self.token = secrets.token_urlsafe(32)
        self.failure = None
        self.reasoning = {}
        self.requests = 0
        self.lock = threading.Lock()

    @contextmanager
    def listen(self):
        bridge = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def setup(self):
                super().setup()
                self.connection.settimeout(5)

            def do_POST(self):
                supplied = self.headers.get("Authorization", "")
                if self.path != "/v1/chat/completions" or not hmac.compare_digest(
                        supplied.encode("latin1"), ("Bearer " + bridge.token).encode("ascii")):
                    self.respond(403, b"")
                    return
                with bridge.lock:
                    bridge.requests += 1
                    if bridge.requests > bridge.max_requests:
                        self.respond(429, b"")
                        return
                    try:
                        size = self.headers.get("Content-Length", "")
                        if not re.fullmatch(r"[0-9]{1,6}", size) or not 0 < int(size) <= MAX_REQUEST:
                            raise ProviderError(400, "Invalid Sky model request size.")
                        payload = json.loads(self.rfile.read(int(size)))
                        try:
                            token = bridge.session.access_token()
                        except (ValueError, OSError) as exc:
                            raise ProviderError(401, "ChatGPT session unavailable. Run chatgpt-login again.") from exc
                        reply = request_turn(payload, bridge.model, token, bridge.reasoning,
                                             bridge.turn_seconds, log_path=bridge.log_path,
                                             turn_num=bridge.requests)
                    except ProviderError as exc:
                        bridge.failure = exc
                        self.respond(exc.status, b"")
                    except (KeyError, TypeError, ValueError, OSError) as exc:
                        _log_event(bridge.log_path, "provider_exception", turn=bridge.requests,
                                   exc_type=type(exc).__name__, error=str(exc)[:300])
                        bridge.failure = ProviderError(502, "ChatGPT returned an invalid model response.")
                        self.respond(502, b"")
                    else:
                        bridge.failure = None
                        self.respond(200, reply)

            def respond(self, status, content):
                self.send_response(status)
                self.send_header("Content-Type", "text/event-stream" if status == 200 else "text/plain")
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
