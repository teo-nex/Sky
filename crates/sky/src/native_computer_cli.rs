// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

//! Explicit native `sky computer-host` entry point.
//!
//! This command is thin wiring only. It validates one bounded operator config
//! line, then constructs the accepted native macOS Accessibility backend
//! ([`crate::native_macos_computer::MacComputerBackend`]), the accepted native
//! computer engine ([`crate::native_computer_engine::NativeComputerEngine`]),
//! the accepted [`crate::jev_client::JevClient`], and a
//! [`crate::ui_host::UiHostConfig`], and hands them to the shared
//! [`crate::ui_host_cli::run_engine`] helper.
//!
//! Every constructor used here is pure and lazy. No AX access, no target
//! process probing, no thread, no listener and no network contact happens
//! before the shared host starts. A `ready` line therefore only means the
//! loopback listener is up; the first observe performs the AX work under OS
//! permission control. No AX action outcome or release claim is made here.
//!
//! The operator writes ONE bounded JSON config line on stdin; after that stdin
//! keeps the same lifetime and control role the relay host uses. All
//! configuration is validated before any listener, AX, thread or Jev I/O.

use std::io::{self, Read, Write};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::jev_client::JevClient;
use crate::json::{JsonValue, parse as parse_json};
use crate::native_computer_engine::{ComputerAction, NativeComputerConfig, NativeComputerEngine};
use crate::native_macos_computer::{MacComputerBackend, MacComputerConfig};
use crate::ui_host::{UiEngine, UiHostConfig};
use crate::ui_host_request::{MAX_SAFE_INTEGER, SurfaceBinding, SurfaceKind};

const MAX_CONFIG_BYTES: usize = 16_384;
const MIN_PORT: u64 = 1_024;
const MAX_PORT: u64 = 65_535;
const MIN_TIMEOUT_MS: u64 = 100;
const MAX_TIMEOUT_MS: u64 = 30_000;
const MAX_PID: u64 = 2_147_483_647;
const MAX_MICROSECONDS: u64 = 999_999;
const MAX_EXECUTABLE_BYTES: usize = 4_096;
const MAX_TITLE_BYTES: usize = 160;
const MAX_MARKER_BYTES: usize = 160;
const MAX_GOAL_BYTES: usize = 600;

const CONFIG_KEYS: [&str; 16] = [
    "port",
    "token",
    "timeout_ms",
    "expires_at",
    "host",
    "surface",
    "pid",
    "executable",
    "start_seconds",
    "start_microseconds",
    "window_title",
    "action",
    "marker",
    "goal",
    "jev_port",
    "jev_token",
];

/// Entry point dispatched by `sky computer-host`.
pub fn run(args: &[String]) -> i32 {
    if args.len() != 1 || args[0] != "computer-host" {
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

    match configure(&raw) {
        Some((config, engine)) => crate::ui_host_cli::run_engine(config, engine),
        None => {
            let _ = writeln!(io::stderr(), "UI_HOST_CONFIG");
            2
        }
    }
}

/// Read exactly one bounded UTF-8 JSON line including its terminator.
///
/// Reads one byte at a time so no post-terminator control byte is consumed
/// from the shared stdin buffer.
fn read_config_line() -> Option<Vec<u8>> {
    let stdin = io::stdin();
    let mut handle = stdin.lock();
    let mut buf: Vec<u8> = Vec::with_capacity(1_024);
    let mut byte = [0u8; 1];
    loop {
        match handle.read(&mut byte) {
            Ok(0) => return None,
            Ok(_) => {
                buf.push(byte[0]);
                if buf.len() > MAX_CONFIG_BYTES {
                    return None;
                }
                if byte[0] == b'\n' {
                    return Some(buf);
                }
            }
            Err(ref e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return None,
        }
    }
}

/// Fully validated operator configuration plus the native computer engine.
///
/// Performs no I/O; the returned engine connects lazily on first use, and the
/// macOS backend is constructed without touching AX or any target process.
fn configure(raw: &[u8]) -> Option<(UiHostConfig, Box<dyn UiEngine>)> {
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
    for i in 0..fields.len() {
        for j in (i + 1)..fields.len() {
            if fields[i].0 == fields[j].0 {
                return None;
            }
        }
    }

    let port = integer_field(&document, "port")?;
    let jev_port = integer_field(&document, "jev_port")?;
    let timeout_ms = integer_field(&document, "timeout_ms")?;
    let expires_at = integer_field(&document, "expires_at")?;
    let pid = integer_field(&document, "pid")?;
    let start_seconds = integer_field(&document, "start_seconds")?;
    let start_microseconds = integer_field(&document, "start_microseconds")?;

    if !(MIN_PORT..=MAX_PORT).contains(&port) {
        return None;
    }
    if !(MIN_PORT..=MAX_PORT).contains(&jev_port) {
        return None;
    }
    if port == jev_port {
        return None;
    }
    if !(MIN_TIMEOUT_MS..=MAX_TIMEOUT_MS).contains(&timeout_ms) {
        return None;
    }
    if expires_at == 0 || expires_at > MAX_SAFE_INTEGER {
        return None;
    }
    if expires_at <= unix_now() {
        return None;
    }
    if pid < 1 || pid > MAX_PID {
        return None;
    }
    if start_seconds < 1 || start_seconds > MAX_SAFE_INTEGER {
        return None;
    }
    if start_microseconds > MAX_MICROSECONDS {
        return None;
    }

    let token = string_field(&document, "token")?;
    let jev_token = string_field(&document, "jev_token")?;
    let host = string_field(&document, "host")?;
    let surface = string_field(&document, "surface")?;
    let executable = string_field(&document, "executable")?;
    let window_title = string_field(&document, "window_title")?;
    let action = string_field(&document, "action")?;
    let marker = string_field(&document, "marker")?;
    let goal = string_field(&document, "goal")?;

    if !valid_ui_token(token) {
        return None;
    }
    if !valid_jev_token(jev_token) {
        return None;
    }
    if token == jev_token {
        return None;
    }
    if token.contains(jev_token) || jev_token.contains(token) {
        return None;
    }

    for public in [
        host,
        surface,
        executable,
        window_title,
        action,
        marker,
        goal,
    ] {
        if public.contains(token) || public.contains(jev_token) {
            return None;
        }
    }

    if executable.is_empty() || executable.len() > MAX_EXECUTABLE_BYTES {
        return None;
    }
    if !executable.starts_with('/') {
        return None;
    }
    if has_ascii_control(executable.as_bytes()) {
        return None;
    }

    if window_title.is_empty() || window_title.len() > MAX_TITLE_BYTES {
        return None;
    }
    if window_title
        .as_bytes()
        .iter()
        .any(|b| *b < 0x20 || *b == 0x7f || *b == b'"')
    {
        return None;
    }

    if marker.is_empty() || marker.len() > MAX_MARKER_BYTES {
        return None;
    }
    if has_ascii_control(marker.as_bytes()) {
        return None;
    }

    if goal.is_empty() || goal.len() > MAX_GOAL_BYTES {
        return None;
    }
    if has_ascii_control(goal.as_bytes()) {
        return None;
    }

    let action = match action {
        "click" => ComputerAction::Click,
        "set_value" => ComputerAction::SetValue,
        _ => return None,
    };

    let binding =
        match SurfaceBinding::new(SurfaceKind::Computer, host.to_string(), surface.to_string()) {
            Ok(value) => value,
            Err(_) => return None,
        };

    let backend = match MacComputerBackend::new(MacComputerConfig {
        pid: pid as u32,
        executable: executable.to_string(),
        start_seconds,
        start_microseconds,
        window_title: window_title.to_string(),
    }) {
        Ok(value) => value,
        Err(_) => return None,
    };
    let scope = backend.scope();

    let engine_config = NativeComputerConfig {
        host: binding.host.clone(),
        surface: binding.surface.clone(),
        app_id: scope.app_id,
        window_title: scope.window_title,
        instance: scope.instance,
        window: scope.window,
        action,
        marker: marker.to_string(),
        goal: goal.to_string(),
    };

    let jev = match JevClient::new(jev_port as u16, jev_token.to_string()) {
        Ok(value) => value,
        Err(_) => return None,
    };

    let engine = match NativeComputerEngine::new(engine_config, Box::new(backend), jev) {
        Ok(value) => value,
        Err(_) => return None,
    };

    Some((
        UiHostConfig {
            port: port as u16,
            timeout_ms,
            token: token.to_string(),
            bindings: vec![binding],
            expires_at,
        },
        Box::new(engine),
    ))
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

fn has_ascii_control(bytes: &[u8]) -> bool {
    bytes.iter().any(|b| *b < 0x20 || *b == 0x7f)
}

fn valid_ui_token(token: &str) -> bool {
    let bytes = token.as_bytes();
    (16..=128).contains(&bytes.len()) && bytes.iter().all(|b| (0x21..=0x7e).contains(b))
}

fn valid_jev_token(token: &str) -> bool {
    let bytes = token.as_bytes();
    (32..=512).contains(&bytes.len()) && bytes.iter().all(|b| (0x21..=0x7e).contains(b))
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
