import io
import json
from contextlib import redirect_stdout
import tempfile
import threading
import time
import unittest
from pathlib import Path
from unittest.mock import patch
from urllib.error import HTTPError
from urllib.parse import parse_qs, urlencode, urlsplit
from urllib.request import Request, urlopen

import sky
import chatgpt_auth as auth
import chatgpt_provider as provider


def sse(response, kind="response.completed"):
    return b"event: " + kind.encode() + b"\ndata: " + json.dumps({
        "type": kind, "response": response,
    }).encode() + b"\n\n"


class ChatGPTTests(unittest.TestCase):
    def test_catalog_prefers_luna_then_terra_and_requires_explicit_sol(self):
        models = ['gpt-6.2-sol', 'gpt-6.1-sol', 'gpt-6.1-terra', 'gpt-6-luna']
        session = type('FixtureSession', (), {'models': lambda _: models})()
        with patch.object(auth.sys.stdin, 'isatty', return_value=False):
            self.assertEqual(auth.select_model(session, None), 'gpt-6-luna')
            with self.assertRaisesRegex(ValueError, '--model'):
                auth.select_model(session, '')
            models.remove('gpt-6-luna')
            self.assertEqual(auth.select_model(session, None), 'gpt-6.1-terra')
            models.remove('gpt-6.1-terra')
            with self.assertRaisesRegex(ValueError, '--model'):
                auth.select_model(session, None)
            self.assertEqual(auth.select_model(session, 'gpt-6.2-sol'), 'gpt-6.2-sol')

    def test_non_default_catalog_prompts_for_a_worker_model(self):
        session = type('FixtureSession', (), {'models': lambda _: ['model-a', 'model-b']})()
        with patch.object(auth.sys.stdin, 'isatty', return_value=True), patch('builtins.input', return_value='2'):
            with redirect_stdout(io.StringIO()):
                self.assertEqual(auth.select_model(session, None), 'model-b')
        with patch.object(auth.sys.stdin, 'isatty', return_value=False):
            with self.assertRaisesRegex(ValueError, '--model'):
                auth.select_model(session, None)
        self.assertEqual(auth.select_model(session, 'model-a'), 'model-a')

    def test_sign_in_binds_registration_state_nonce_pkce_and_redirect(self):
        with tempfile.TemporaryDirectory() as root:
            session = auth.Session(Path(root).resolve())
            oauth = {}

            def browser(url):
                self.assertEqual(urlsplit(url).netloc, "auth.openai.com")
                oauth.update({k: v[0] for k, v in parse_qs(urlsplit(url).query).items()})
                return True

            def callback(state, visit):
                redirect = "http://127.0.0.1:12458/auth/callback"
                visit(redirect)
                self.assertEqual(oauth["state"], state)
                self.assertEqual(oauth["client_id"], "dynamic_agent_client")
                self.assertEqual(oauth["resource"], auth.API)
                self.assertEqual(oauth["code_challenge_method"], "S256")
                self.assertTrue(oauth["ext_agent_host_id"].startswith("urn:uuid:"))
                return redirect, "test-code", "oaiapp_test"

            def exchange(endpoint, fields):
                self.assertEqual(endpoint, auth.TOKEN)
                self.assertEqual(fields["client_id"], "oaiapp_test")
                self.assertEqual(fields["redirect_uri"], oauth["redirect_uri"])
                self.assertEqual(fields["resource"], auth.API)
                transformed = auth.base64url(auth.hashlib.sha256(fields["code_verifier"].encode()).digest())
                self.assertEqual(transformed, oauth["code_challenge"])
                return {"id_token": "fixture", "access_token": "test-access", "refresh_token": "test-refresh",
                        "token_type": "Bearer", "expires_in": 3600, "scope": auth.SCOPES}

            def identity(token, client_id, nonce, _keys, _now):
                self.assertEqual((token, client_id, nonce), ("fixture", "oaiapp_test", oauth["nonce"]))
                return "test-subject"

            with (patch.object(auth, "callback", callback), patch.object(auth.webbrowser, "open", browser),
                  patch.object(auth, "form", exchange), patch.object(auth, "read_json", return_value={"keys": []}),
                  patch.object(auth, "validate_identity", identity)):
                session.sign_in()
            self.assertEqual(session.read()["subject"], "test-subject")
            self.assertEqual(session.access_token(), "test-access")
            with self.assertRaisesRegex(ValueError, "logout"):
                session.sign_in(change_account=True)

    def test_callback_rejects_wrong_state(self):
        results = []
        request_thread = None

        def launch(redirect):
            def run():
                for state in ("wrong", "expected"):
                    try:
                        with urlopen(redirect + "?" + urlencode({
                            "state": state, "code": "test", "client_id": "oaiapp_test",
                        }), timeout=2) as response:
                            results.append(response.status)
                    except HTTPError as error:
                        results.append(error.code)
                        error.close()
            nonlocal request_thread
            request_thread = threading.Thread(target=run)
            request_thread.start()

        self.assertEqual(auth.callback("expected", launch, seconds=3)[1:], ("test", "oaiapp_test"))
        request_thread.join()
        self.assertEqual(results, [400, 200])

    def test_refresh_rotates_credentials_and_keeps_registration(self):
        with tempfile.TemporaryDirectory() as root:
            session = auth.Session(Path(root).resolve())
            session.ensure_root()
            session.save({"client_id": "oaiapp_test", "subject": "fixture", "access_token": "old",
                          "refresh_token": "old-refresh", "expires_at": 0})
            newer = {"access_token": "new", "refresh_token": "new-refresh",
                     "token_type": "Bearer", "expires_in": 3600}
            with patch.object(auth, "form", return_value=newer) as exchange:
                self.assertEqual(session.access_token(), "new")
                self.assertEqual(exchange.call_args[0][1]["refresh_token"], "old-refresh")
            self.assertEqual((session.read()["subject"], session.read()["refresh_token"]),
                             ("fixture", "new-refresh"))
            with self.assertRaisesRegex(ValueError, "grant plan usage"):
                auth.checked_tokens(newer | {"scope": "openid"}, initial=True)

    def test_responses_usage_and_tool_history(self):
        usage = {"input_tokens": 80, "output_tokens": 20, "input_tokens_details": {"cached_tokens": 10}}
        encrypted = {"type": "reasoning", "id": "rs_test", "summary": [], "encrypted_content": "test"}
        call = {"type": "function_call", "namespace": "sky", "name": "read",
                "arguments": '{"path":"test.py"}', "call_id": "call_test"}
        wire = sse({"status": "completed", "output": [encrypted, call], "usage": usage})
        remembered = {}
        payload = {"model": "test", "messages": [{"role": "system", "content": "Scope"}],
                   "tools": [{"type": "function", "function": {"name": "read", "parameters": {}}}],
                   "max_tokens": 12000, "reasoning_effort": "high"}
        with patch.object(provider, "open_request", return_value=io.BytesIO(wire)) as request:
            returns = provider.request_turn(payload, "test", "fixture", remembered)
        self.assertEqual(request.call_args[0][0], auth.API + "/responses")
        self.assertEqual(request.call_args.kwargs["timeout"], provider.DEFAULT_TURN_SECONDS - 10)
        outgoing = json.loads(request.call_args.kwargs["body"])
        self.assertEqual(outgoing["max_output_tokens"], 12000)
        self.assertEqual(provider.make_request(payload | {"max_tokens": 100}, "test", {})["max_output_tokens"], 100)
        self.assertEqual(outgoing["input"], [{"role": "developer", "content": "Scope"}])
        self.assertEqual(outgoing["tools"][0]["name"], "sky")
        frames = [json.loads(line[6:]) for line in returns.splitlines() if line.startswith(b"data: {")]
        delta = frames[0]["choices"][0]["delta"]
        self.assertEqual(frames[1]["usage"], usage)
        payload["messages"] += [delta, {"role": "tool", "tool_call_id": "call_test", "content": "test"}]
        outgoing = provider.make_request(payload, "test", remembered)
        self.assertEqual(outgoing["input"][1:], [encrypted, call, {
            "type": "function_call_output", "call_id": "call_test", "output": "test",
        }])

    def test_failed_and_interrupted_streams(self):
        status = {"status": "failed", "error": {"code": "subscription_sharing_usage_limit_exceeded"}}
        with self.assertRaisesRegex(provider.ProviderError, "plan usage limit"):
            provider.terminal_response(io.BytesIO(sse(status, "response.failed")), time.monotonic() + 2)
        nested = b'data: {"type":"error","error":{"code":"subscription_sharing_usage_limit_exceeded"}}\n\n'
        with self.assertRaisesRegex(provider.ProviderError, "plan usage limit") as limited:
            provider.terminal_response(io.BytesIO(nested), time.monotonic() + 2)
        self.assertEqual(limited.exception.status, 429)
        self.assertEqual(limited.exception.code, "PROVIDER_RATE_LIMIT")
        with self.assertRaisesRegex(provider.ProviderError, "before a final response") as interrupted:
            provider.terminal_response(io.BytesIO(b'data: {"type":"response.output_text.delta"}\n\n'),
                                       time.monotonic() + 2)
        self.assertEqual(interrupted.exception.code, "PROVIDER_STREAM_INCOMPLETE")
        with self.assertRaises(provider.ProviderError) as timed_out:
            provider.terminal_response(io.BytesIO(), time.monotonic() - 1)
        self.assertEqual(timed_out.exception.code, "PROVIDER_TIMEOUT")
        with self.assertRaisesRegex(provider.ProviderError, "did not finish.*30 seconds") as timed:
            provider.terminal_response(io.BytesIO(b""), time.monotonic() - 1, 30)
        self.assertEqual(timed.exception.status, 504)

    def test_turn_budget_is_validated_and_applied(self):
        with self.assertRaisesRegex(ValueError, "between 30 and 900"):
            provider.request_turn({}, "test", "fixture", {}, turn_seconds=29)
        with self.assertRaisesRegex(ValueError, "between 30 and 900"):
            provider.Bridge(None, "test", 901)
        wire = sse({"status": "completed", "output": [], "usage": {}})
        with patch.object(provider, "open_request", return_value=io.BytesIO(wire)) as request:
            provider.request_turn({"model": "test", "messages": []}, "test", "fixture", {}, turn_seconds=45)
        self.assertEqual(request.call_args.kwargs["timeout"], 35)

    def test_bridge_requires_ephemeral_token(self):
        bridge = provider.Bridge(None, "test")
        with bridge.listen() as address, self.assertRaises(HTTPError) as denied:
            urlopen(Request(address + "/chat/completions", data=b"{}",
                            headers={"Authorization": "Bearer wrong"}), timeout=2)
        self.assertEqual(denied.exception.code, 403)
        denied.exception.close()
        self.assertEqual(bridge.requests, 0)

    def test_tcp_connect_budget_is_separate_from_stream_timeout(self):
        endpoint = ("api.openai.com", 443)
        with patch.object(auth.socket, "create_connection") as connect:
            self.assertIs(auth.ShortConnect.connect_socket(endpoint, 85, None), connect.return_value)
            connect.assert_called_once_with(endpoint, 5, None)
            connect.return_value.settimeout.assert_called_once_with(85)
