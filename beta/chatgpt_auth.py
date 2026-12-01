"""Native-app Sign in with ChatGPT. No Codex credential or gateway is consulted."""
from __future__ import annotations

import base64
import errno
import hashlib
import hmac
import json
import os
import re
import secrets
import socket
import sys
import time
import uuid
import webbrowser
from http.client import HTTPSConnection
from http.server import BaseHTTPRequestHandler, HTTPServer
from urllib.error import HTTPError, URLError
from urllib.parse import parse_qs, urlencode, urlsplit
from urllib.request import HTTPSHandler, HTTPRedirectHandler, Request, build_opener

from file_updates import exclusive_lock, mkdir_private, stage, write_new
from general_project import canonical

ISSUER = "https://auth.openai.com"
API = "https://api.openai.com/v1"
TOKEN = ISSUER + "/api/accounts/oauth/token"
CALLBACK = "/auth/callback"
SCOPES = "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct"
PLAN_SCOPES = {"resource.invoke", "chatgpt.tokens.use.direct"}
PREFERRED_MODELS = ("gpt-6-luna", "gpt-6.1-terra")


class NoRedirect(HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        return None


class OpenAIConnectionError(ValueError):
    pass


class ShortConnect(HTTPSConnection):
    def __init__(self, *args, **kwargs):
        super().__init__(*args, **kwargs)
        self._create_connection = self.connect_socket

    @staticmethod
    def connect_socket(address, timeout, source_address):
        connection = socket.create_connection(address, min(timeout, 5), source_address)
        connection.settimeout(timeout)
        return connection


class OpenAIHTTPS(HTTPSHandler):
    def https_open(self, request):
        return self.do_open(ShortConnect, request, context=self._context)


def open_request(url, *, body=None, token=None, content_type=None, timeout=25):
    headers = {"User-Agent": "Sky"}
    if token:
        headers["Authorization"] = "Bearer " + token
    if content_type:
        headers["Content-Type"] = content_type
    try:
        return build_opener(NoRedirect(), OpenAIHTTPS()).open(
            Request(url, data=body, headers=headers), timeout=timeout)
    except HTTPError:
        raise
    except URLError as exc:
        raise OpenAIConnectionError(
            f"Cannot connect to {urlsplit(url).hostname}. Check network access to OpenAI.") from exc


def read_json(url, *, token=None):
    with open_request(url, token=token) as result:
        data = result.read(2_000_001)
    if len(data) > 2_000_000:
        raise ValueError("OpenAI returned an oversized authentication response.")
    return json.loads(data)


def form(url, fields):
    with open_request(url, body=urlencode(fields).encode("ascii"),
                      content_type="application/x-www-form-urlencoded") as result:
        body = result.read(1_000_001)
    if len(body) > 1_000_000:
        raise ValueError("OpenAI returned an oversized token response.")
    return json.loads(body) if body else {}


def base64url(data):
    return base64.urlsafe_b64encode(data).rstrip(b"=").decode("ascii")


def decode_segment(data):
    if not re.fullmatch(r"[A-Za-z0-9_-]+", data):
        raise ValueError("Invalid OpenAI ID token segment.")
    return base64.urlsafe_b64decode(data + "=" * (-len(data) % 4))


def validate_identity(token, client_id, nonce, keys, now):
    head, payload, signature = token.split(".")
    header = json.loads(decode_segment(head))
    key, = [key for key in keys if key.get("kid") == header.get("kid")
            and key.get("kty") == "RSA" and key.get("use", "sig") == "sig"]
    if header.get("alg") != "RS256" or key.get("alg", "RS256") != "RS256":
        raise ValueError("Unsupported OpenAI ID token algorithm.")
    # RFC 8017 RSASSA-PKCS1-v1_5 verification with public JWKS parameters.
    modulus = int.from_bytes(decode_segment(key["n"]), "big")
    exponent = int.from_bytes(decode_segment(key["e"]), "big")
    raw = decode_segment(signature)
    size = (modulus.bit_length() + 7) // 8
    if not 256 <= size <= 1024 or len(raw) != size or not 3 <= exponent <= 2**32:
        raise ValueError("Invalid OpenAI ID token signature parameters.")
    sig = int.from_bytes(raw, "big")
    encoded_hash = bytes.fromhex("3031300d060960864801650304020105000420")
    encoded_hash += hashlib.sha256((head + "." + payload).encode("ascii")).digest()
    expected = b"\x00\x01" + b"\xff" * (size - len(encoded_hash) - 3) + b"\x00" + encoded_hash
    if sig >= modulus or not hmac.compare_digest(pow(sig, exponent, modulus).to_bytes(size, "big"), expected):
        raise ValueError("Invalid OpenAI ID token signature.")
    claims = json.loads(decode_segment(payload))
    aud = claims.get("aud")
    valid_aud = aud == client_id or (isinstance(aud, list) and client_id in aud
                                     and (len(aud) == 1 or claims.get("azp") == client_id))
    exp = claims.get("exp")
    if (claims.get("iss") != ISSUER or not valid_aud or type(exp) is not int or exp <= now
            or claims.get("nonce") != nonce or not isinstance(claims.get("sub"), str) or not claims["sub"]):
        raise ValueError("OpenAI ID token claims do not match this sign-in.")
    return claims["sub"]


def callback(state, visit, seconds=180):
    result = {}

    class Receiver(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def setup(self):
            super().setup()
            self.connection.settimeout(3)

        def do_GET(self):
            try:
                target = urlsplit(self.path)
                query = parse_qs(target.query, max_num_fields=20)
            except ValueError:
                self.send_error(400)
                return
            states = query.get("state", [])
            valid = (self.headers.get("Host") == f"127.0.0.1:{self.server.server_port}"
                     and not target.netloc and target.path == CALLBACK and len(states) == 1
                     and hmac.compare_digest(states[0].encode("utf-8"), state.encode("ascii")))
            received = valid and ("code" in query or "error" in query)
            if received:
                result.update(query)
            self.send_response(200 if received else 400)
            self.send_header("Content-Type", "text/plain; charset=utf-8")
            self.send_header("Cache-Control", "no-store")
            self.send_header("Referrer-Policy", "no-referrer")
            self.end_headers()
            try:
                self.wfile.write(b"Return to Sky to finish." if received else b"Invalid Sky sign-in callback.")
            except OSError:
                pass

    with HTTPServer(("127.0.0.1", 0), Receiver) as server:
        server.timeout = 0.5
        redirect = "http://127.0.0.1:" + str(server.server_port) + CALLBACK
        visit(redirect)
        deadline = time.monotonic() + seconds
        while not result and time.monotonic() < deadline:
            server.handle_request()
    if "error" in result:
        raise ValueError("ChatGPT sign-in was declined or the plan did not grant Sky access.")
    if len(result.get("code", [])) != 1 or len(result.get("client_id", [])) > 1:
        raise ValueError("ChatGPT sign-in did not finish. Run chatgpt-login again.")
    return redirect, result["code"][0], result.get("client_id", [None])[0]


def checked_tokens(data, *, initial=False):
    scopes = set(data.get("scope", "").split())
    expiry = data.get("expires_in")
    access, refresh = data.get("access_token"), data.get("refresh_token")
    if (data.get("token_type", "").lower() != "bearer" or type(expiry) is not int or expiry <= 0
            or not all(isinstance(x, str) and re.fullmatch(r"[!-~]+", x) for x in (access, refresh))):
        raise ValueError("OpenAI did not return a renewable ChatGPT session.")
    if (initial or "scope" in data) and not PLAN_SCOPES.issubset(scopes):
        raise ValueError("This ChatGPT account did not grant plan usage to Sky.")
    return {"access_token": access, "refresh_token": refresh, "expires_at": int(time.time()) + expiry,
            **({"scopes": sorted(scopes)} if "scope" in data else {})}


class Session:
    def __init__(self, base):
        self.root = base / "auth"
        self.path = self.root / "chatgpt.json"

    def ensure_root(self):
        canonical(self.root, existing=False)
        if not self.root.is_dir():
            try:
                mkdir_private(self.root)
            except FileExistsError:
                pass
        info = self.root.stat()
        if os.name != "nt" and (info.st_uid != os.getuid() or info.st_mode & 0o077):
            raise ValueError("Sky credentials require an owner-only auth directory.")

    def lock(self, timeout=30):
        remaining = time.monotonic() + timeout
        while True:
            try:
                return exclusive_lock(self.root / "session.lock")
            except OSError as exc:
                if exc.errno not in (errno.EAGAIN, errno.EWOULDBLOCK) and not (
                        os.name == "nt" and exc.errno == errno.EACCES):
                    raise
                if time.monotonic() >= remaining:
                    raise ValueError("Another Sky process is updating the ChatGPT session.") from None
                time.sleep(0.1)

    def read(self):
        canonical(self.path, existing=False)
        if not self.path.exists():
            return {}
        info = self.path.stat()
        if not self.path.is_file() or info.st_nlink != 1 or (os.name != "nt" and
                (info.st_uid != os.getuid() or info.st_mode & 0o077)):
            raise ValueError("Sky ChatGPT credentials must be an owner-only file.")
        return json.loads(self.path.read_text(encoding="utf-8"))

    def save(self, value):
        temporary = stage(self.path, json.dumps(value).encode("utf-8"))
        try:
            os.replace(temporary, self.path)
        finally:
            temporary.unlink(missing_ok=True)

    def sign_in(self, *, change_account=False):
        self.ensure_root()
        with self.lock():
            current = self.read()
            if change_account:
                if current.get("refresh_token"):
                    raise ValueError("Run chatgpt-logout before signing in to another account.")
                current = {}
            host_path = self.root / "host-id"
            canonical(host_path, existing=False)
            if not host_path.exists():
                write_new(host_path, uuid.uuid4().urn.encode("ascii"))
            host_id = uuid.UUID(host_path.read_text(encoding="ascii")).urn
            state, nonce, verifier = (secrets.token_urlsafe(48) for _ in range(3))
            client_id = current.get("client_id")

            def visit(redirect):
                args = {"client_id": client_id or "dynamic_agent_client", "response_type": "code",
                        "redirect_uri": redirect, "scope": SCOPES, "resource": API,
                        "state": state, "nonce": nonce, "ext_agent_host_id": host_id,
                        "code_challenge_method": "S256",
                        "code_challenge": base64url(hashlib.sha256(verifier.encode("ascii")).digest())}
                if not client_id:
                    args["agent_name_hint"] = "Sky"
                elif current.get("id_token"):
                    args["id_token_hint"] = current["id_token"]
                url = ISSUER + "/api/accounts/authorize?" + urlencode(args)
                print("Continue with ChatGPT in your browser.", file=sys.stderr, flush=True)
                if not webbrowser.open(url):
                    raise ValueError("Could not open the browser. Run chatgpt-login in a desktop session.")

            redirect, code, issued = callback(state, visit)
            selected = issued or client_id
            if (not isinstance(selected, str) or not re.fullmatch(r"oaiapp_[A-Za-z0-9_-]+", selected)
                    or (client_id and selected != client_id)):
                raise ValueError("ChatGPT did not return the expected Sky OAuth registration.")
            try:
                data = form(TOKEN, {"grant_type": "authorization_code", "client_id": selected, "code": code,
                                    "code_verifier": verifier, "redirect_uri": redirect, "resource": API})
                keys = read_json(ISSUER + "/.well-known/jwks.json")["keys"]
                subject = validate_identity(data["id_token"], selected, nonce, keys, time.time())
                credentials = checked_tokens(data, initial=True)
            except HTTPError as exc:
                raise ValueError(f"OpenAI refused Sky authentication (HTTP {exc.code}).") from None
            except (KeyError, TypeError):
                raise ValueError("OpenAI authentication response was incomplete.") from None
            if current.get("subject", subject) != subject:
                raise ValueError("Choose the original ChatGPT account or run chatgpt-login --new-account.")
            self.save(credentials | {"client_id": selected, "subject": subject, "id_token": data["id_token"]})

    def access_token(self):
        self.ensure_root()
        with self.lock():
            value = self.read()
            if not value.get("refresh_token"):
                raise ValueError("Connect ChatGPT first: run sky.py chatgpt-login.")
            if value["expires_at"] > time.time() + 90:
                return value["access_token"]
            try:
                data = form(TOKEN, {"grant_type": "refresh_token", "client_id": value["client_id"],
                                    "refresh_token": value["refresh_token"], "resource": API})
                update = checked_tokens(data)
            except HTTPError as exc:
                if exc.code in (400, 401, 403):
                    raise ValueError("ChatGPT session expired or lost consent. Run chatgpt-login again.") from None
                raise ValueError(f"Cannot renew the ChatGPT session (HTTP {exc.code}).") from None
            self.save(value | update)
            return update["access_token"]

    def sign_out(self):
        self.ensure_root()
        with self.lock():
            value = self.read()
            if not value.get("refresh_token"):
                return True
            confirmed = False
            try:
                endpoint = read_json(ISSUER + "/.well-known/openid-configuration")["revocation_endpoint"]
                target = urlsplit(endpoint)
                if (target.scheme, target.netloc) == ("https", "auth.openai.com"):
                    form(endpoint, {"token": value["refresh_token"], "token_type_hint": "refresh_token",
                                    "client_id": value["client_id"]})
                    confirmed = True
            except (KeyError, OSError, ValueError):
                pass
            self.save({key: value[key] for key in ("client_id", "subject")})
            return confirmed

    def models(self):
        try:
            payload = read_json(API + "/models", token=self.access_token())
        except HTTPError as exc:
            raise ValueError(f"Cannot list ChatGPT plan models (HTTP {exc.code}).") from None
        choices = payload.get("models")
        if not isinstance(choices, list):
            raise ValueError("OpenAI did not return the ChatGPT plan model catalog.")
        return [item["slug"] for item in choices if item.get("visibility") == "list"
                and isinstance(item.get("slug"), str)]


def select_model(session, selected):
    options = session.models()
    model = selected if selected is not None else next((candidate for candidate in PREFERRED_MODELS if candidate in options), None)
    if model in options:
        return model
    if not options:
        raise ValueError("This ChatGPT plan did not offer any Sky models.")
    available = options[:30]
    if selected is None and sys.stdin.isatty():
        print("Choose a worker model available on your ChatGPT plan.")
        for index, option in enumerate(available, start=1):
            print(f"[{index}] {option}")
        try:
            index = int(input("Worker model number: "))
            if 1 <= index <= len(available):
                return available[index - 1]
        except (EOFError, KeyboardInterrupt, ValueError):
            pass
    raise ValueError("Rerun the installer with --model from " + ", ".join(available))
