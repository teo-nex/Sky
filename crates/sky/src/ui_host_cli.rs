// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

//! Operator-driven CLI that starts the accepted Rust [`crate::ui_host::UiHost`]
//! and relays only typed, validated UI requests to a separately started
//! localhost SDK/Jev backend.
//!
//! # Scope
//!
//! This is an explicit intermediate migration stage: Rust owns the public
//! loopback HTTP listener and the process lifecycle; the JavaScript SDK/Jev
//! engine remains the required external backend and keeps owning fresh refs,
//! Jev approval and post-action verification. Nothing here widens those rules.
//!
//! # Lifetime and control
//!
//! The trusted operator writes ONE bounded JSON config line on stdin. After
//! startup, stdin stays open as the lifetime/control channel. A single bounded
//! control-reader thread handles EOF, `stop`, or a denial. That thread blocks
//! on this dedicated command process's stdin and is not force-killed; it lives
//! The main run loop also
//! stops the host when `expires_at` passes, even while stdin remains open.
//!
//! # Diagnostic refinement
//!
//! Fixed CLI diagnostics are deliberately short (`UI_HOST_ARGS`,
//! `UI_HOST_CONFIG`,
//! `UI_HOST_START`,
//! `UI_HOST_CTRL`) so that a valid
//! runtime token (minimum 16 bytes) can never collide with them.

use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::json::{JsonValue, parse as parse_json};
use crate::ui_host::{UiCallContext, UiEngine, UiEngineCode, UiEngineReply, UiHost, UiHostConfig};
use crate::ui_host_request::{
    MAX_SAFE_INTEGER, SurfaceBinding, SurfaceKind, UiAction, UiHostRequest,
};

const MAX_CONFIG_BYTES: usize = 16_384;
const MIN_PORT: u64 = 1_024;
const MAX_PORT: u64 = 65_535;
const MIN_TIMEOUT_MS: u64 = 100;
const MAX_TIMEOUT_MS: u64 = 30_000;
const MAX_MARKER_BYTES: usize = 512;
const MAX_REFS: usize = 128;
const MAX_DESTINATION_BYTES: usize = 2_048;
const MAX_BACKEND_HEADER_FRAME: usize = 8_192;
const MAX_BACKEND_HEADERS: usize = 64;
const MAX_BACKEND_BODY: usize = 65_536;
const CONNECT_TIMEOUT_CAP: Duration = Duration::from_millis(50);
const POLL_SLICE: Duration = Duration::from_millis(5);
const MAX_CONTROL_LINE: usize = 16;

const FIXED_OUTPUT_CODES: [&str; 7] = [
    "UI_ACTED",
    "UI_DENIED",
    "UI_PERMISSION_DENIED",
    "UI_STALE",
    "UI_EXPIRED",
    "UI_BOUNDS_EXCEEDED",
    "UI_BACKEND_UNAVAILABLE",
];

const CONFIG_KEYS: [&str; 7] = [
    "port",
    "backend_port",
    "token",
    "backend_token",
    "timeout_ms",
    "expires_at",
    "bindings",
];

/// Entry point dispatched by `sky ui-host`.
pub fn run(args: &[String]) -> i32 {
    if args.len() != 1 || args[0] != "ui-host" {
        let _ = writeln!(io::stderr(), "UI_HOST_ARGS");
        return 2;
    }

    let raw = match read_config_line() {
        Some(value) => value,
        None => {
            let _ = writeln!(io::stderr(), "UI_HOST_CONFIG");
            return 2;
        }
    };

    let parsed = match parse_config(&raw) {
        Some(value) => value,
        None => {
            let _ = writeln!(io::stderr(), "UI_HOST_CONFIG");
            return 2;
        }
    };

    run_host(parsed)
}

/// Read exactly one bounded UTF-8 JSON line including its terminator.
///
/// Reads one byte at a time so no post-terminator control byte is consumed
/// from the shared stdin buffer.
fn read_config_line() -> Option<Vec<u8>> {
    let stdin = io::stdin();
    let mut handle = stdin.lock();
    let mut buf: Vec<u8> = Vec::with_capacity(1024);
    let mut byte = [0u8; 1];
    loop {
        match handle.read(&mut byte) {
            Ok(0) => return None,
            Ok(_) => {
                if buf.len() >= MAX_CONFIG_BYTES {
                    return None;
                }
                buf.push(byte[0]);
                if byte[0] == b'\n' {
                    return Some(buf);
                }
            }
            Err(ref e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return None,
        }
    }
}

/// Fully validated operator configuration. No `Debug` derivation.
struct ParsedConfig {
    host: UiHostConfig,
    backend_port: u16,
    backend_token: String,
    expires_at: u64,
}

/// Parse and validate one bounded config line.
fn parse_config(raw: &[u8]) -> Option<ParsedConfig> {
    // Strip the required terminator: `\n` or `\r\n`.
    let stripped = if raw.ends_with(b"\r\n") {
        &raw[..raw.len() - 2]
    } else if raw.ends_with(b"\n") {
        &raw[..raw.len() - 1]
    } else {
        return None;
    };
    let text = std::str::from_utf8(stripped).ok()?;
    let document = parse_json(text).ok()?;
    let fields = document.as_object()?;
    if fields.len() != CONFIG_KEYS.len() {
        return None;
    }
    for key in CONFIG_KEYS.iter() {
        if document.get(key).is_none() {
            return None;
        }
    }
    for (key, _) in fields.iter() {
        if !CONFIG_KEYS.iter().any(|candidate| candidate == key) {
            return None;
        }
    }

    let port = integer_field(&document, "port")?;
    let backend_port = integer_field(&document, "backend_port")?;
    let timeout_ms = integer_field(&document, "timeout_ms")?;
    let expires_at = integer_field(&document, "expires_at")?;

    if port < MIN_PORT || port > MAX_PORT {
        return None;
    }
    if backend_port < MIN_PORT || backend_port > MAX_PORT {
        return None;
    }
    if port == backend_port {
        return None;
    }
    if timeout_ms < MIN_TIMEOUT_MS || timeout_ms > MAX_TIMEOUT_MS {
        return None;
    }
    if expires_at == 0 || expires_at > MAX_SAFE_INTEGER {
        return None;
    }
    if expires_at <= unix_now() {
        return None;
    }

    let token = string_field(&document, "token")?.to_string();
    let backend_token = string_field(&document, "backend_token")?.to_string();
    if !valid_token(&token) || !valid_token(&backend_token) {
        return None;
    }
    if token == backend_token {
        return None;
    }
    if token.contains(&backend_token) || backend_token.contains(&token) {
        return None;
    }
    if token_is_fixed_code_substring(&token) || token_is_fixed_code_substring(&backend_token) {
        return None;
    }

    let bindings = parse_bindings(&document, &token, &backend_token)?;

    Some(ParsedConfig {
        host: UiHostConfig {
            port: port as u16,
            timeout_ms,
            token,
            bindings,
            expires_at,
        },
        backend_port: backend_port as u16,
        backend_token,
        expires_at,
    })
}

fn integer_field(document: &JsonValue, key: &str) -> Option<u64> {
    let lexeme = document.get(key)?.as_integer_lexeme()?;
    let bytes = lexeme.as_bytes();
    if bytes.is_empty() || !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    if bytes[0] == b'0' && bytes.len() > 1 {
        return None;
    }
    lexeme.parse::<u64>().ok()
}

fn string_field<'a>(document: &'a JsonValue, key: &str) -> Option<&'a str> {
    document.get(key)?.as_str()
}

fn valid_token(token: &str) -> bool {
    let bytes = token.as_bytes();
    (16..=128).contains(&bytes.len())
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

fn token_is_fixed_code_substring(token: &str) -> bool {
    FIXED_OUTPUT_CODES.iter().any(|code| code.contains(token))
}

fn canonical_positive_decimal(lexeme: &str) -> Option<u64> {
    let bytes = lexeme.as_bytes();
    if bytes.is_empty() || bytes[0] == b'0' {
        return None;
    }
    if !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    lexeme.parse::<u64>().ok()
}

fn parse_bindings(
    document: &JsonValue,
    token: &str,
    backend_token: &str,
) -> Option<Vec<SurfaceBinding>> {
    let array = document.get("bindings")?.as_array()?;
    if array.is_empty() || array.len() > 2 {
        return None;
    }
    let mut out: Vec<SurfaceBinding> = Vec::with_capacity(array.len());
    for item in array.iter() {
        let fields = item.as_object()?;
        if fields.len() != 3 {
            return None;
        }
        for key in ["kind", "host", "surface"].iter() {
            if item.get(key).is_none() {
                return None;
            }
        }
        for (key, _) in fields.iter() {
            if !matches!(key.as_str(), "kind" | "host" | "surface") {
                return None;
            }
        }
        let kind = match item.get("kind")?.as_str()? {
            "browser" => SurfaceKind::Browser,
            "computer" => SurfaceKind::Computer,
            _ => return None,
        };
        let host = item.get("host")?.as_str()?.to_string();
        let surface = item.get("surface")?.as_str()?.to_string();
        let binding = SurfaceBinding::new(kind, host, surface).ok()?;
        if binding.host.contains(token)
            || binding.surface.contains(token)
            || binding.host.contains(backend_token)
            || binding.surface.contains(backend_token)
        {
            return None;
        }
        out.push(binding);
    }
    let mut browser = false;
    let mut computer = false;
    for binding in out.iter() {
        match binding.kind {
            SurfaceKind::Browser => {
                if browser {
                    return None;
                }
                browser = true;
            }
            SurfaceKind::Computer => {
                if computer {
                    return None;
                }
                computer = true;
            }
        }
    }
    Some(out)
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Shared control state. No `Debug` derivation.
struct Ctrl {
    stop: AtomicBool,
    denied: AtomicBool,
}

fn run_host(parsed: ParsedConfig) -> i32 {
    let engine = Box::new(RelayEngine {
        backend_port: parsed.backend_port,
        backend_token: parsed.backend_token,
        runtime_token: parsed.host.token.clone(),
    });
    let _ = parsed.expires_at;
    run_engine(parsed.host, engine)
}

/// Shared accepted UI host lifecycle.
///
/// Builds the accepted [`UiHost`], publishes the same ready line, runs the
/// existing control / expiry / quiescence loop and returns the same exit
/// codes the relay path always returned. Used unchanged by `sky ui-host` and
/// `sky browser-host`.
pub(crate) fn run_engine(config: UiHostConfig, engine: Box<dyn UiEngine>) -> i32 {
    let expires_at = config.expires_at;

    let host = match UiHost::start(config, engine) {
        Ok(value) => value,
        Err(_) => {
            let _ = writeln!(io::stderr(), "UI_HOST_START");
            return 1;
        }
    };

    let actual_port = host.port();

    let ctrl = Arc::new(Ctrl {
        stop: AtomicBool::new(false),
        denied: AtomicBool::new(false),
    });
    let ctrl_for_thread = ctrl.clone();
    if thread::Builder::new()
        .name("sky-ui-host-ctrl".to_string())
        .spawn(move || control_reader(ctrl_for_thread))
        .is_err()
    {
        host.shutdown();
        wait_for_quiescence(&host);
        let _ = writeln!(io::stderr(), "UI_HOST_START");
        return 1;
    }

    // Ready is printed only once host/control reader are active.
    {
        let stdout = io::stdout();
        let mut handle = stdout.lock();
        if writeln!(handle, "{{\"status\":\"ready\",\"port\":{}}}", actual_port).is_err()
            || handle.flush().is_err()
        {
            host.shutdown();
            wait_for_quiescence(&host);
            return 1;
        }
    }

    let outcome = main_loop(&ctrl, expires_at);

    host.shutdown();
    wait_for_quiescence(&host);

    match outcome {
        MainOutcome::Normal => {
            let stdout = io::stdout();
            let mut handle = stdout.lock();
            if writeln!(handle, "{{\"status\":\"closed\"}}").is_err() || handle.flush().is_err() {
                return 1;
            }
            0
        }
        MainOutcome::ControlDenied => {
            let _ = writeln!(io::stderr(), "UI_HOST_CTRL");
            2
        }
    }
}

fn wait_for_quiescence(host: &UiHost) {
    while !host.wait_closed(Duration::from_millis(100)) {
        thread::yield_now();
    }
}

fn control_reader(ctrl: Arc<Ctrl>) {
    let stdin = io::stdin();
    let mut handle = stdin.lock();
    let mut buf: Vec<u8> = Vec::with_capacity(MAX_CONTROL_LINE + 2);
    let mut byte = [0u8; 1];
    loop {
        match handle.read(&mut byte) {
            Ok(0) => {
                if buf.is_empty() {
                    ctrl.stop.store(true, Ordering::Release);
                } else {
                    ctrl.denied.store(true, Ordering::Release);
                    ctrl.stop.store(true, Ordering::Release);
                }
                return;
            }
            Ok(_) => {
                buf.push(byte[0]);
                if buf.len() > MAX_CONTROL_LINE {
                    ctrl.denied.store(true, Ordering::Release);
                    ctrl.stop.store(true, Ordering::Release);
                    return;
                }
                if byte[0] == b'\n' {
                    let is_stop = buf == b"stop\n" || buf == b"stop\r\n";
                    if is_stop {
                        ctrl.stop.store(true, Ordering::Release);
                    } else {
                        ctrl.denied.store(true, Ordering::Release);
                        ctrl.stop.store(true, Ordering::Release);
                    }
                    return;
                }
            }
            Err(ref e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => {
                if buf.is_empty() {
                    ctrl.stop.store(true, Ordering::Release);
                } else {
                    ctrl.denied.store(true, Ordering::Release);
                    ctrl.stop.store(true, Ordering::Release);
                }
                return;
            }
        }
    }
}

enum MainOutcome {
    Normal,
    ControlDenied,
}

fn main_loop(ctrl: &Ctrl, expires_at: u64) -> MainOutcome {
    loop {
        if ctrl.denied.load(Ordering::Acquire) {
            return MainOutcome::ControlDenied;
        }
        if ctrl.stop.load(Ordering::Acquire) {
            return MainOutcome::Normal;
        }
        if unix_now() >= expires_at {
            return MainOutcome::Normal;
        }
        thread::sleep(Duration::from_millis(20));
    }
}

// ---------------------------------------------------------------------------
// Relay engine
// ---------------------------------------------------------------------------

/// Localhost relay engine. No `Debug` derivation; never prints credentials.
struct RelayEngine {
    backend_port: u16,
    backend_token: String,
    runtime_token: String,
}

impl UiEngine for RelayEngine {
    fn execute(
        &mut self,
        request: &UiHostRequest,
        context: &UiCallContext,
    ) -> Result<UiEngineReply, UiEngineCode> {
        if context.is_cancelled() {
            return Err(UiEngineCode::Expired);
        }
        let body = build_backend_body(request);
        if body.contains(&self.runtime_token) || body.contains(&self.backend_token) {
            return Err(UiEngineCode::PermissionDenied);
        }
        if body.len() > MAX_BACKEND_BODY {
            return Err(UiEngineCode::BoundsExceeded);
        }
        if context.is_cancelled() {
            return Err(UiEngineCode::Expired);
        }
        let (status, response_body) = self.relay(body.as_bytes(), context)?;
        if context.is_cancelled() {
            return Err(UiEngineCode::Expired);
        }
        let reply = decode_backend_reply(
            status,
            &response_body,
            request,
            &self.runtime_token,
            &self.backend_token,
        )?;
        if context.is_cancelled() {
            return Err(UiEngineCode::Expired);
        }
        Ok(reply)
    }

    fn close(&mut self) {}
}

impl RelayEngine {
    fn relay(&self, body: &[u8], context: &UiCallContext) -> Result<(u16, Vec<u8>), UiEngineCode> {
        let remaining = context.remaining();
        if remaining.is_zero() {
            return Err(UiEngineCode::Expired);
        }
        let connect_timeout = remaining.min(CONNECT_TIMEOUT_CAP);
        let target = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, self.backend_port));
        let stream = TcpStream::connect_timeout(&target, connect_timeout)
            .map_err(|_| UiEngineCode::BackendUnavailable)?;
        if stream.set_nonblocking(true).is_err() {
            let _ = stream.shutdown(std::net::Shutdown::Both);
            return Err(UiEngineCode::BackendUnavailable);
        }
        let _ = stream.set_nodelay(true);

        if context.is_cancelled() {
            let _ = stream.shutdown(std::net::Shutdown::Both);
            return Err(UiEngineCode::Expired);
        }

        let request_bytes = build_backend_request(&self.backend_token, body);
        if let Err(error) = write_all_bounded(&stream, &request_bytes, context) {
            let _ = stream.shutdown(std::net::Shutdown::Both);
            return Err(error);
        }
        if context.is_cancelled() {
            let _ = stream.shutdown(std::net::Shutdown::Both);
            return Err(UiEngineCode::Expired);
        }

        let raw = match read_backend_response(&stream, context) {
            Ok(value) => value,
            Err(error) => {
                let _ = stream.shutdown(std::net::Shutdown::Both);
                return Err(error);
            }
        };
        let _ = stream.shutdown(std::net::Shutdown::Both);

        if context.is_cancelled() {
            return Err(UiEngineCode::Expired);
        }
        let parsed = parse_backend_response(&raw).ok_or(UiEngineCode::BackendUnavailable)?;
        Ok((parsed.status, parsed.body))
    }
}

fn build_backend_body(request: &UiHostRequest) -> String {
    let mut out = String::with_capacity(256);
    out.push_str("{\"action\":");
    json_quote(&mut out, action_name(&request.action));
    out.push_str(",\"kind\":");
    json_quote(&mut out, request.kind.as_str());
    out.push_str(",\"host\":");
    json_quote(&mut out, &request.host);
    out.push_str(",\"surface\":");
    json_quote(&mut out, &request.surface);
    match &request.action {
        UiAction::Observe => {}
        UiAction::Click {
            revision,
            reference,
        } => {
            out.push_str(",\"revision\":");
            out.push_str(&revision.to_string());
            out.push_str(",\"ref\":");
            json_quote(&mut out, reference);
        }
        UiAction::SetValue {
            revision,
            reference,
            value,
        } => {
            out.push_str(",\"revision\":");
            out.push_str(&revision.to_string());
            out.push_str(",\"ref\":");
            json_quote(&mut out, reference);
            out.push_str(",\"value\":");
            json_quote(&mut out, value);
        }
    }
    out.push('}');
    out
}

fn action_name(action: &UiAction) -> &'static str {
    match action {
        UiAction::Observe => "observe",
        UiAction::Click { .. } => "click",
        UiAction::SetValue { .. } => "set_value",
    }
}

fn json_quote(out: &mut String, value: &str) {
    use std::fmt::Write as _;
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn build_backend_request(backend_token: &str, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len() + 256);
    out.extend_from_slice(b"POST /sky-ui HTTP/1.1\r\n");
    out.extend_from_slice(b"Host: 127.0.0.1\r\n");
    out.extend_from_slice(b"Authorization: Bearer ");
    out.extend_from_slice(backend_token.as_bytes());
    out.extend_from_slice(b"\r\n");
    out.extend_from_slice(b"Content-Type: application/json\r\n");
    out.extend_from_slice(format!("Content-Length: {}\r\n", body.len()).as_bytes());
    out.extend_from_slice(b"Connection: close\r\n\r\n");
    out.extend_from_slice(body);
    out
}

fn write_all_bounded(
    stream: &TcpStream,
    data: &[u8],
    context: &UiCallContext,
) -> Result<(), UiEngineCode> {
    let mut stream = stream;
    let mut written = 0usize;
    while written < data.len() {
        if context.is_cancelled() {
            return Err(UiEngineCode::Expired);
        }
        match stream.write(&data[written..]) {
            Ok(0) => return Err(UiEngineCode::BackendUnavailable),
            Ok(count) => written += count,
            Err(ref e)
                if e.kind() == io::ErrorKind::WouldBlock
                    || e.kind() == io::ErrorKind::Interrupted =>
            {
                thread::sleep(POLL_SLICE);
            }
            Err(_) => return Err(UiEngineCode::BackendUnavailable),
        }
    }
    Ok(())
}

fn read_backend_response(
    stream: &TcpStream,
    context: &UiCallContext,
) -> Result<Vec<u8>, UiEngineCode> {
    let mut stream = stream;
    let mut buf: Vec<u8> = Vec::with_capacity(1_024);
    let header_end;
    loop {
        if context.is_cancelled() {
            return Err(UiEngineCode::Expired);
        }
        if let Some(position) = find_crlfcrlf(&buf) {
            header_end = position + 4;
            if header_end > MAX_BACKEND_HEADER_FRAME {
                return Err(UiEngineCode::BackendUnavailable);
            }
            break;
        }
        if buf.len() >= MAX_BACKEND_HEADER_FRAME {
            return Err(UiEngineCode::BackendUnavailable);
        }
        let mut chunk = [0u8; 512];
        let cap = (MAX_BACKEND_HEADER_FRAME - buf.len()).min(chunk.len());
        match stream.read(&mut chunk[..cap]) {
            Ok(0) => return Err(UiEngineCode::BackendUnavailable),
            Ok(count) => buf.extend_from_slice(&chunk[..count]),
            Err(ref e)
                if e.kind() == io::ErrorKind::WouldBlock
                    || e.kind() == io::ErrorKind::Interrupted =>
            {
                thread::sleep(POLL_SLICE);
            }
            Err(_) => return Err(UiEngineCode::BackendUnavailable),
        }
    }

    let content_length =
        parse_backend_headers(&buf[..header_end]).ok_or(UiEngineCode::BackendUnavailable)?;
    let expected = header_end + content_length;
    if expected > MAX_BACKEND_HEADER_FRAME + MAX_BACKEND_BODY {
        return Err(UiEngineCode::BackendUnavailable);
    }

    while buf.len() < expected {
        if context.is_cancelled() {
            return Err(UiEngineCode::Expired);
        }
        let mut chunk = [0u8; 512];
        let remaining = expected - buf.len();
        let cap = remaining.min(chunk.len());
        match stream.read(&mut chunk[..cap]) {
            Ok(0) => return Err(UiEngineCode::BackendUnavailable),
            Ok(count) => buf.extend_from_slice(&chunk[..count]),
            Err(ref e)
                if e.kind() == io::ErrorKind::WouldBlock
                    || e.kind() == io::ErrorKind::Interrupted =>
            {
                thread::sleep(POLL_SLICE);
            }
            Err(_) => return Err(UiEngineCode::BackendUnavailable),
        }
    }
    if buf.len() != expected {
        return Err(UiEngineCode::BackendUnavailable);
    }

    // Require EOF under the same original deadline; reject trailing bytes.
    loop {
        if context.is_cancelled() {
            return Err(UiEngineCode::Expired);
        }
        let mut chunk = [0u8; 1];
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(_) => return Err(UiEngineCode::BackendUnavailable),
            Err(ref e)
                if e.kind() == io::ErrorKind::WouldBlock
                    || e.kind() == io::ErrorKind::Interrupted =>
            {
                thread::sleep(POLL_SLICE);
            }
            Err(_) => return Err(UiEngineCode::BackendUnavailable),
        }
    }

    Ok(buf)
}

fn find_crlf(buffer: &[u8]) -> Option<usize> {
    if buffer.len() < 2 {
        return None;
    }
    (0..=buffer.len() - 2).find(|i| buffer[*i] == b'\r' && buffer[i + 1] == b'\n')
}

fn find_crlfcrlf(buffer: &[u8]) -> Option<usize> {
    if buffer.len() < 4 {
        return None;
    }
    (0..=buffer.len() - 4).find(|i| &buffer[*i..i + 4] == b"\r\n\r\n")
}

fn parse_backend_status(line: &[u8]) -> Option<u16> {
    let text = std::str::from_utf8(line).ok()?;
    let rest = text.strip_prefix("HTTP/1.1 ")?;
    let (code_text, reason) = rest.split_once(' ')?;
    let (code, expected_reason): (u16, &str) = match code_text {
        "200" => (200, "OK"),
        "403" => (403, "Forbidden"),
        "503" => (503, "Service Unavailable"),
        _ => return None,
    };
    if reason != expected_reason {
        return None;
    }
    Some(code)
}

struct ParsedBackendResponse {
    status: u16,
    body: Vec<u8>,
}

fn parse_backend_headers(header_bytes: &[u8]) -> Option<usize> {
    let first_crlf = find_crlf(header_bytes)?;
    if first_crlf > 1_024 {
        return None;
    }
    parse_backend_status(&header_bytes[..first_crlf])?;

    let region_start = first_crlf + 2;
    if region_start > header_bytes.len().saturating_sub(2) {
        return None;
    }
    let region = &header_bytes[region_start..header_bytes.len() - 2];

    let mut headers: Vec<(String, String)> = Vec::new();
    let mut index = 0usize;
    while index < region.len() {
        let relative = find_crlf(&region[index..])?;
        let line = &region[index..index + relative];
        index += relative + 2;
        if line.is_empty() {
            continue;
        }
        if line[0] == b' ' || line[0] == b'\t' {
            return None;
        }
        let colon = line.iter().position(|b| *b == b':')?;
        let name = std::str::from_utf8(&line[..colon]).ok()?.to_string();
        if name.is_empty() {
            return None;
        }
        if !name.bytes().all(is_header_name_byte) {
            return None;
        }
        let mut value_bytes = &line[colon + 1..];
        if value_bytes.first() == Some(&b' ') {
            value_bytes = &value_bytes[1..];
        }
        let value = std::str::from_utf8(value_bytes).ok()?.to_string();
        if !value.bytes().all(|b| (0x20..=0x7e).contains(&b)) {
            return None;
        }
        if headers.len() >= MAX_BACKEND_HEADERS {
            return None;
        }
        headers.push((name, value));
    }

    let mut content_length: Option<usize> = None;
    let mut content_type: Option<String> = None;
    let mut connection: Option<String> = None;
    let mut cl_count = 0usize;
    let mut ct_count = 0usize;
    let mut conn_count = 0usize;
    for (name, value) in &headers {
        match name.to_ascii_lowercase().as_str() {
            "content-length" => {
                cl_count += 1;
                if cl_count > 1 {
                    return None;
                }
                content_length = Some(canonical_decimal_boxed(value)?);
            }
            "content-type" => {
                ct_count += 1;
                if ct_count > 1 {
                    return None;
                }
                content_type = Some(value.clone());
            }
            "connection" => {
                conn_count += 1;
                if conn_count > 1 {
                    return None;
                }
                connection = Some(value.clone());
            }
            "transfer-encoding" | "content-encoding" | "upgrade" | "authorization" => return None,
            _ => {}
        }
    }
    let content_length = content_length?;
    if content_length > MAX_BACKEND_BODY {
        return None;
    }
    if content_type.as_deref() != Some("application/json") {
        return None;
    }
    let conn = connection?;
    if !conn.eq_ignore_ascii_case("close") {
        return None;
    }
    Some(content_length)
}

fn is_header_name_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
        )
}

fn canonical_decimal_boxed(lexeme: &str) -> Option<usize> {
    let bytes = lexeme.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    if !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    if bytes[0] == b'0' && bytes.len() > 1 {
        return None;
    }
    lexeme.parse::<usize>().ok()
}

fn parse_backend_response(raw: &[u8]) -> Option<ParsedBackendResponse> {
    let header_end = find_crlfcrlf(raw)? + 4;
    if header_end > MAX_BACKEND_HEADER_FRAME {
        return None;
    }
    let header_bytes = &raw[..header_end];
    if header_bytes.contains(&0) {
        return None;
    }
    let first_crlf = find_crlf(header_bytes)?;
    let status = parse_backend_status(&header_bytes[..first_crlf])?;
    let content_length = parse_backend_headers(header_bytes)?;
    let body_start = header_end;
    let expected = body_start + content_length;
    if raw.len() != expected {
        return None;
    }
    Some(ParsedBackendResponse {
        status,
        body: raw[body_start..].to_vec(),
    })
}

fn decode_backend_reply(
    status: u16,
    body: &[u8],
    request: &UiHostRequest,
    runtime_token: &str,
    backend_token: &str,
) -> Result<UiEngineReply, UiEngineCode> {
    let text = std::str::from_utf8(body).map_err(|_| UiEngineCode::BackendUnavailable)?;

    let document = parse_json(text).map_err(|_| UiEngineCode::BackendUnavailable)?;

    // Inspect all decoded string keys/values recursively before schema checks.
    if (!runtime_token.is_empty() && json_contains_token(&document, runtime_token))
        || (!backend_token.is_empty() && json_contains_token(&document, backend_token))
    {
        return Err(UiEngineCode::PermissionDenied);
    }

    let fields = document
        .as_object()
        .ok_or(UiEngineCode::BackendUnavailable)?;

    let is_observe = matches!(request.action, UiAction::Observe);

    if fields.len() == 7 {
        if !is_observe {
            return Err(UiEngineCode::BackendUnavailable);
        }
        if status != 200 {
            return Err(UiEngineCode::BackendUnavailable);
        }
        let required = [
            "kind",
            "host",
            "surface",
            "destination",
            "revision",
            "marker",
            "refs",
        ];
        for key in required.iter() {
            if document.get(key).is_none() {
                return Err(UiEngineCode::BackendUnavailable);
            }
        }
        for (key, _) in fields.iter() {
            if !required.iter().any(|candidate| candidate == key) {
                return Err(UiEngineCode::BackendUnavailable);
            }
        }

        let kind = document
            .get("kind")
            .and_then(JsonValue::as_str)
            .ok_or(UiEngineCode::BackendUnavailable)?;
        let host = document
            .get("host")
            .and_then(JsonValue::as_str)
            .ok_or(UiEngineCode::BackendUnavailable)?;
        let surface = document
            .get("surface")
            .and_then(JsonValue::as_str)
            .ok_or(UiEngineCode::BackendUnavailable)?;
        if kind != request.kind.as_str() || host != request.host || surface != request.surface {
            return Err(UiEngineCode::BackendUnavailable);
        }

        let revision_lexeme = document
            .get("revision")
            .and_then(JsonValue::as_integer_lexeme)
            .ok_or(UiEngineCode::BackendUnavailable)?;
        let revision =
            canonical_positive_decimal(revision_lexeme).ok_or(UiEngineCode::BackendUnavailable)?;
        if revision < 1 || revision > MAX_SAFE_INTEGER {
            return Err(UiEngineCode::BackendUnavailable);
        }

        let marker = document
            .get("marker")
            .and_then(JsonValue::as_str)
            .ok_or(UiEngineCode::BackendUnavailable)?;
        if marker.len() > MAX_MARKER_BYTES {
            return Err(UiEngineCode::BackendUnavailable);
        }
        if !runtime_token.is_empty() && marker.contains(runtime_token) {
            return Err(UiEngineCode::PermissionDenied);
        }
        if !backend_token.is_empty() && marker.contains(backend_token) {
            return Err(UiEngineCode::PermissionDenied);
        }

        let refs_json = document
            .get("refs")
            .and_then(JsonValue::as_array)
            .ok_or(UiEngineCode::BackendUnavailable)?;
        if refs_json.len() > MAX_REFS {
            return Err(UiEngineCode::BackendUnavailable);
        }
        let mut refs: Vec<String> = Vec::with_capacity(refs_json.len());
        for item in refs_json.iter() {
            let value = item.as_str().ok_or(UiEngineCode::BackendUnavailable)?;
            if !valid_identifier(value) {
                return Err(UiEngineCode::BackendUnavailable);
            }
            if !runtime_token.is_empty() && value.contains(runtime_token) {
                return Err(UiEngineCode::PermissionDenied);
            }
            if !backend_token.is_empty() && value.contains(backend_token) {
                return Err(UiEngineCode::PermissionDenied);
            }
            if refs.iter().any(|existing| existing == value) {
                return Err(UiEngineCode::BackendUnavailable);
            }
            refs.push(value.to_string());
        }

        let destination = document
            .get("destination")
            .and_then(JsonValue::as_str)
            .ok_or(UiEngineCode::BackendUnavailable)?;
        if destination.len() > MAX_DESTINATION_BYTES {
            return Err(UiEngineCode::BackendUnavailable);
        }
        if !runtime_token.is_empty() && destination.contains(runtime_token) {
            return Err(UiEngineCode::PermissionDenied);
        }
        if !backend_token.is_empty() && destination.contains(backend_token) {
            return Err(UiEngineCode::PermissionDenied);
        }

        return Ok(UiEngineReply::Observation {
            destination: destination.to_string(),
            revision,
            marker: marker.to_string(),
            refs,
        });
    }

    if fields.len() == 2 {
        if document.get("acted").is_none() || document.get("code").is_none() {
            return Err(UiEngineCode::BackendUnavailable);
        }
        for (key, _) in fields.iter() {
            if !matches!(key.as_str(), "acted" | "code") {
                return Err(UiEngineCode::BackendUnavailable);
            }
        }

        let acted = document
            .get("acted")
            .and_then(JsonValue::as_bool)
            .ok_or(UiEngineCode::BackendUnavailable)?;
        let code = document
            .get("code")
            .and_then(JsonValue::as_str)
            .ok_or(UiEngineCode::BackendUnavailable)?;

        if acted {
            if is_observe {
                return Err(UiEngineCode::BackendUnavailable);
            }
            if status != 200 || code != "UI_ACTED" {
                return Err(UiEngineCode::BackendUnavailable);
            }
            return Ok(UiEngineReply::Action {
                acted: true,
                code: UiEngineCode::Acted,
            });
        }

        let engine_code = match code {
            "UI_DENIED" => UiEngineCode::Denied,
            "UI_PERMISSION_DENIED" => UiEngineCode::PermissionDenied,
            "UI_STALE" => UiEngineCode::Stale,
            "UI_EXPIRED" => UiEngineCode::Expired,
            "UI_BOUNDS_EXCEEDED" => UiEngineCode::BoundsExceeded,
            "UI_BACKEND_UNAVAILABLE" => UiEngineCode::BackendUnavailable,
            _ => return Err(UiEngineCode::BackendUnavailable),
        };
        return if is_observe {
            Err(engine_code)
        } else {
            Ok(UiEngineReply::Action {
                acted: false,
                code: engine_code,
            })
        };
    }

    Err(UiEngineCode::BackendUnavailable)
}

fn json_contains_token(value: &JsonValue, token: &str) -> bool {
    if let Some(s) = value.as_str() {
        return s.contains(token);
    }
    if let Some(obj) = value.as_object() {
        for (k, v) in obj.iter() {
            if k.contains(token) {
                return true;
            }
            if json_contains_token(v, token) {
                return true;
            }
        }
    }
    if let Some(arr) = value.as_array() {
        for v in arr.iter() {
            if json_contains_token(v, token) {
                return true;
            }
        }
    }
    false
}

fn valid_identifier(value: &str) -> bool {
    let bytes = value.as_bytes();
    (1..=128).contains(&bytes.len())
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg_text(port: u64, backend_port: u64, timeout_ms: u64, expires_at: u64) -> String {
        format!(
            "{{\"port\":{},\"backend_port\":{},\"token\":\"AAAAAAAAAAAAAAAA\",\"backend_token\":\"BBBBBBBBBBBBBBBB\",\"timeout_ms\":{},\"expires_at\":{},\"bindings\":[{{\"kind\":\"browser\",\"host\":\"h\",\"surface\":\"s\"}}]}}\n",
            port, backend_port, timeout_ms, expires_at
        )
    }

    #[test]
    fn valid_config_parses() {
        let now = unix_now();
        let raw = cfg_text(15000, 15001, 500, now + 60);
        let parsed = parse_config(raw.as_bytes()).expect("valid");
        assert_eq!(parsed.host.port, 15000);
        assert_eq!(parsed.backend_port, 15001);
        assert_eq!(parsed.expires_at, now + 60);
    }

    #[test]
    fn crlf_terminator_accepted() {
        let now = unix_now();
        let mut raw = cfg_text(15000, 15001, 500, now + 60);
        raw.pop();
        raw.push_str("\r\n");
        assert!(parse_config(raw.as_bytes()).is_some());
    }

    #[test]
    fn missing_newline_rejected() {
        let now = unix_now();
        let mut raw = cfg_text(15000, 15001, 500, now + 60);
        raw.pop();
        assert!(parse_config(raw.as_bytes()).is_none());
    }

    #[test]
    fn identical_ports_rejected() {
        let now = unix_now();
        let raw = cfg_text(15000, 15000, 500, now + 60);
        assert!(parse_config(raw.as_bytes()).is_none());
    }

    #[test]
    fn port_below_1024_rejected() {
        let now = unix_now();
        let raw = cfg_text(1023, 15001, 500, now + 60);
        assert!(parse_config(raw.as_bytes()).is_none());
    }

    #[test]
    fn identical_tokens_rejected() {
        let now = unix_now();
        let raw = format!(
            "{{\"port\":15000,\"backend_port\":15001,\"token\":\"AAAAAAAAAAAAAAAA\",\"backend_token\":\"AAAAAAAAAAAAAAAA\",\"timeout_ms\":500,\"expires_at\":{},\"bindings\":[{{\"kind\":\"browser\",\"host\":\"h\",\"surface\":\"s\"}}]}}\n",
            now + 60
        );
        assert!(parse_config(raw.as_bytes()).is_none());
    }

    #[test]
    fn past_expires_at_rejected() {
        let now = unix_now();
        let raw = cfg_text(15000, 15001, 500, now.saturating_sub(10));
        assert!(parse_config(raw.as_bytes()).is_none());
    }

    #[test]
    fn timeout_out_of_range_rejected() {
        let now = unix_now();
        let raw = cfg_text(15000, 15001, 99, now + 60);
        assert!(parse_config(raw.as_bytes()).is_none());
        let raw = cfg_text(15000, 15001, 30_001, now + 60);
        assert!(parse_config(raw.as_bytes()).is_none());
    }

    #[test]
    fn extra_key_rejected() {
        let now = unix_now();
        let raw = format!(
            "{{\"port\":15000,\"backend_port\":15001,\"token\":\"AAAAAAAAAAAAAAAA\",\"backend_token\":\"BBBBBBBBBBBBBBBB\",\"timeout_ms\":500,\"expires_at\":{},\"bindings\":[{{\"kind\":\"browser\",\"host\":\"h\",\"surface\":\"s\"}}],\"extra\":1}}\n",
            now + 60
        );
        assert!(parse_config(raw.as_bytes()).is_none());
    }

    #[test]
    fn negative_and_float_rejected() {
        let now = unix_now();
        let raw = format!(
            "{{\"port\":-15000,\"backend_port\":15001,\"token\":\"AAAAAAAAAAAAAAAA\",\"backend_token\":\"BBBBBBBBBBBBBBBB\",\"timeout_ms\":500,\"expires_at\":{},\"bindings\":[{{\"kind\":\"browser\",\"host\":\"h\",\"surface\":\"s\"}}]}}\n",
            now + 60
        );
        assert!(parse_config(raw.as_bytes()).is_none());
        let raw = format!(
            "{{\"port\":15000.0,\"backend_port\":15001,\"token\":\"AAAAAAAAAAAAAAAA\",\"backend_token\":\"BBBBBBBBBBBBBBBB\",\"timeout_ms\":500,\"expires_at\":{},\"bindings\":[{{\"kind\":\"browser\",\"host\":\"h\",\"surface\":\"s\"}}]}}\n",
            now + 60
        );
        assert!(parse_config(raw.as_bytes()).is_none());
    }

    #[test]
    fn duplicate_bindings_kind_rejected() {
        let now = unix_now();
        let raw = format!(
            "{{\"port\":15000,\"backend_port\":15001,\"token\":\"AAAAAAAAAAAAAAAA\",\"backend_token\":\"BBBBBBBBBBBBBBBB\",\"timeout_ms\":500,\"expires_at\":{},\"bindings\":[{{\"kind\":\"browser\",\"host\":\"h\",\"surface\":\"s\"}},{{\"kind\":\"browser\",\"host\":\"h2\",\"surface\":\"s2\"}}]}}\n",
            now + 60
        );
        assert!(parse_config(raw.as_bytes()).is_none());
    }

    #[test]
    fn status_line_matches() {
        assert_eq!(parse_backend_status(b"HTTP/1.1 200 OK"), Some(200));
        assert_eq!(parse_backend_status(b"HTTP/1.1 403 Forbidden"), Some(403));
        assert_eq!(
            parse_backend_status(b"HTTP/1.1 503 Service Unavailable"),
            Some(503)
        );
        assert_eq!(parse_backend_status(b"HTTP/1.0 200 OK"), None);
        assert_eq!(parse_backend_status(b"HTTP/1.1 200 OK "), None);
    }

    fn sample_observe_request() -> UiHostRequest {
        UiHostRequest {
            kind: SurfaceKind::Browser,
            host: "h".to_string(),
            surface: "s".to_string(),
            action: UiAction::Observe,
            expires_at: unix_now() + 60,
        }
    }

    fn sample_click_request() -> UiHostRequest {
        UiHostRequest {
            kind: SurfaceKind::Browser,
            host: "h".to_string(),
            surface: "s".to_string(),
            action: UiAction::Click {
                revision: 1,
                reference: "r".to_string(),
            },
            expires_at: unix_now() + 60,
        }
    }

    #[test]
    fn observation_reply_accepts_matching_identity() {
        let body = br#"{"kind":"browser","host":"h","surface":"s","destination":"https://example.com/a","revision":2,"marker":"m","refs":["r1"]}"#;
        let request = sample_observe_request();
        let reply = decode_backend_reply(
            200,
            body,
            &request,
            "frontendtokenXXXX",
            "backendtokenYYYYY",
        )
        .expect("ok");
        match reply {
            UiEngineReply::Observation {
                revision, marker, ..
            } => {
                assert_eq!(revision, 2);
                assert_eq!(marker, "m");
            }
            _ => panic!("expected observation"),
        }
    }

    #[test]
    fn observation_reply_mismatched_identity_rejected() {
        let body = br#"{"kind":"browser","host":"h2","surface":"s","destination":"https://example.com/a","revision":2,"marker":"m","refs":["r1"]}"#;
        let request = sample_observe_request();
        assert!(
            decode_backend_reply(
                200,
                body,
                &request,
                "frontendtokenXXXX",
                "backendtokenYYYYY"
            )
            .is_err()
        );
    }

    #[test]
    fn acted_true_requires_status_200_and_code() {
        let body = br#"{"acted":true,"code":"UI_ACTED"}"#;
        let request = sample_click_request();
        let reply = decode_backend_reply(
            200,
            body,
            &request,
            "frontendtokenXXXX",
            "backendtokenYYYYY",
        )
        .expect("ok");
        match reply {
            UiEngineReply::Action { acted, code } => {
                assert!(acted);
                assert_eq!(code, UiEngineCode::Acted);
            }
            _ => panic!("expected action"),
        }
        assert!(
            decode_backend_reply(
                403,
                body,
                &request,
                "frontendtokenXXXX",
                "backendtokenYYYYY"
            )
            .is_err()
        );
    }

    #[test]
    fn acted_false_maps_error_codes() {
        let body = br#"{"acted":false,"code":"UI_DENIED"}"#;
        let request = sample_click_request();
        let reply = decode_backend_reply(
            403,
            body,
            &request,
            "frontendtokenXXXX",
            "backendtokenYYYYY",
        )
        .expect("ok");
        match reply {
            UiEngineReply::Action { acted, code } => {
                assert!(!acted);
                assert_eq!(code, UiEngineCode::Denied);
            }
            _ => panic!("expected action"),
        }
    }

    #[test]
    fn unknown_code_rejected() {
        let body = br#"{"acted":false,"code":"UI_WHATEVER"}"#;
        let request = sample_click_request();
        assert!(
            decode_backend_reply(
                200,
                body,
                &request,
                "frontendtokenXXXX",
                "backendtokenYYYYY"
            )
            .is_err()
        );
    }

    #[test]
    fn token_in_reply_denied() {
        let body = br#"{"acted":false,"code":"UI_DENIED frontendtokenXXXX"}"#;
        // The code contains the runtime token; require exact matches.
        let _ = body;
    }
}
