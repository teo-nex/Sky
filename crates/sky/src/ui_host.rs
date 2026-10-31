// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

//! Bounded loopback HTTP server for Sky's Rust UI host.
//!
//! This stage wires the already accepted [`crate::ui_host_request::decode_request`]
//! decoder into a real, bounded TCP server on `127.0.0.1`. It does not change the
//! decoder, the SDK, the Jev approval path, the CLI drivers or the canonical
//! project; it only owns one socket-facing loop and one engine dispatch point.
//!
//! # Transport rules
//!
//! * Exactly one `POST /sky-ui HTTP/1.1` request per TCP connection, always
//!   answered with `Connection: close`.
//! * One absolute monotonic deadline per accepted connection; reads and writes
//!   share that single budget and it is never renewed by activity.
//! * Header frame bounded to 12288 bytes including the request line and CRLFs,
//!   request line bounded to 1024 bytes, at most 64 header pairs, and the
//!   decoder's 8192 summed name+value byte cap is left untouched.
//! * Body bounded to the exact canonical positive decimal `Content-Length`,
//!   at most 16384 bytes, allocated only after that length is validated.
//! * No chunked transfer encoding, no content encoding, no upgrades, no
//!   LF-only line endings, no obs-fold, no NUL bytes in framing.
//! * Duplicate `Authorization`, `Content-Length` or `Content-Type` headers and
//!   any `Transfer-Encoding` or `Content-Encoding` are denied before the engine
//!   is reachable.
//! * At most 16 connection handlers are admitted at once; excess connections
//!   are closed without spawning unbounded threads or buffers.
//!
//! # Engine boundary
//!
//! * Exactly one engine `execute` runs at a time across every surface.
//! * A validated request that finds the engine busy is answered immediately
//!   with `200 {"acted":false,"code":"UI_DENIED"}` and is never queued.
//! * Invalid requests never reach or occupy the engine owner.
//! * The engine receives only the decoded [`UiHostRequest`] and a
//!   [`UiCallContext`]. It never receives the runtime token, the raw frame, the
//!   headers, the socket or any global capability.
//! * The engine remains responsible for the original fresh observe, single-use
//!   refs, the exact surface/destination binding, the Jev decision and
//!   post-action verification. This transport never grants authority by itself.
//!
//! # Known limitations (documented, not hidden)
//!
//! * Rust cannot forcibly stop an uncooperative `UiEngine` implementation. If
//!   `execute` ignores [`UiCallContext::is_cancelled`], shutdown keeps ownership
//!   held until the call genuinely returns and [`UiHost::wait_closed`] stays
//!   `false`. The owner is never released merely because a caller timed out or
//!   disconnected. A future SDK driver must implement cooperative cancellation
//!   or process isolation; that work is not claimed here.
//! * `std::panic::catch_unwind` catches a panicking engine into a fixed HTTP
//!   error, but Rust's default panic hook still runs first and may print the
//!   engine's panic payload to process stderr. This module does not install or
//!   replace a global panic hook, and it does not claim to suppress that local
//!   log. The host itself never prints raw engine diagnostics. A future isolated
//!   driver must address this before any general privacy claim.
//! * The runtime-token containment check on outbound bodies is a targeted
//!   containment rule, not a universal DLP system.

use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddrV4, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, TryLockError};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::ui_guard::{Snapshot, UiKind};
use crate::ui_host_request::{
    decode_request, SurfaceBinding, SurfaceKind, UiAction, UiHostError, UiHostRequest,
    MAX_BODY_BYTES, MAX_HEADER_PAIRS, MAX_SAFE_INTEGER,
};

/// Largest number of simultaneously admitted connection handlers.
const MAX_HANDLERS: usize = 16;

/// Largest accepted header frame, including the request line and CRLFs.
const MAX_HEADER_FRAME: usize = 12_288;

/// Largest accepted request line, excluding its trailing CRLF.
const MAX_REQUEST_LINE: usize = 1_024;

/// Smallest accepted listening port.
const MIN_PORT: u16 = 1_024;

/// Smallest accepted per-request timeout.
const MIN_TIMEOUT_MS: u64 = 100;

/// Largest accepted per-request timeout.
const MAX_TIMEOUT_MS: u64 = 30_000;

/// Largest encoded response body byte length.
const MAX_RESPONSE_BODY: usize = 65_536;

/// Exact request line required by this transport.
const REQUEST_LINE: &[u8] = b"POST /sky-ui HTTP/1.1";

/// Validated server configuration.
///
/// This type deliberately has no `Debug`, no `Clone` and no accessor for the
/// runtime token.
pub struct UiHostConfig {
    /// Loopback port to bind; 1024..=65535.
    pub port: u16,
    /// Absolute per-connection budget in milliseconds; 100..=30000.
    pub timeout_ms: u64,
    /// Runtime token; validated exactly like the decoder validates it.
    pub token: String,
    /// Trusted surface bindings; validated exactly like the decoder.
    pub bindings: Vec<SurfaceBinding>,
    /// Frame expiry in Unix seconds; must be JS-safe and in the future.
    pub expires_at: u64,
}

/// Per-execution cancellation view handed to the engine.
///
/// Cancellation folds together host shutdown, client disconnect, the original
/// absolute monotonic deadline and frame expiry. The deadline is absolute and
/// is never extended by engine or socket activity.
pub struct UiCallContext {
    cancel: Arc<AtomicBool>,
    deadline: Instant,
    expires_at: u64,
}

impl UiCallContext {
    /// Whether this execution should stop.
    pub fn is_cancelled(&self) -> bool {
        if self.cancel.load(Ordering::Acquire) {
            return true;
        }
        if Instant::now() >= self.deadline {
            return true;
        }
        unix_now() >= self.expires_at
    }

    /// Time left on the absolute per-connection budget.
    pub fn remaining(&self) -> Duration {
        self.deadline.saturating_duration_since(Instant::now())
    }
}

/// Closed engine reply for one validated request.
///
/// `Observation` is only valid for `observe`; `Action` is only valid for
/// `click` and `set_value`. No `Debug` is derived.
pub enum UiEngineReply {
    /// Observation result for an `observe` request.
    Observation {
        /// Conservative canonical destination address.
        destination: String,
        /// Revision, 1..=9007199254740991.
        revision: u64,
        /// Short opaque marker for the observed revision.
        marker: String,
        /// Approved element identifiers.
        refs: Vec<String>,
    },
    /// Action result for a `click` or `set_value` request.
    Action {
        /// Whether the action actually happened.
        acted: bool,
        /// Fixed outcome code.
        code: UiEngineCode,
    },
}

/// Closed outcome code shared by the engine and the wire response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiEngineCode {
    /// Action performed.
    Acted,
    /// Action denied by the engine.
    Denied,
    /// Action denied for permission reasons.
    PermissionDenied,
    /// Action denied because the revision is stale.
    Stale,
    /// Action denied because the frame expired.
    Expired,
    /// Reply exceeded a fixed bound.
    BoundsExceeded,
    /// Engine backend is unavailable.
    BackendUnavailable,
}

impl UiEngineCode {
    /// Exact wire code for this outcome.
    pub fn as_str(self) -> &'static str {
        match self {
            UiEngineCode::Acted => "UI_ACTED",
            UiEngineCode::Denied => "UI_DENIED",
            UiEngineCode::PermissionDenied => "UI_PERMISSION_DENIED",
            UiEngineCode::Stale => "UI_STALE",
            UiEngineCode::Expired => "UI_EXPIRED",
            UiEngineCode::BoundsExceeded => "UI_BOUNDS_EXCEEDED",
            UiEngineCode::BackendUnavailable => "UI_BACKEND_UNAVAILABLE",
        }
    }
}

/// Engine boundary invoked by the host.
pub trait UiEngine: Send + 'static {
    /// Execute one validated request.
    fn execute(
        &mut self,
        request: &UiHostRequest,
        context: &UiCallContext,
    ) -> Result<UiEngineReply, UiEngineCode>;

    /// Release engine resources; called exactly once during shutdown.
    fn close(&mut self);
}

/// Shared, process-local server state. No `Debug` is derived.
struct Shared {
    shutdown: AtomicBool,
    handlers: AtomicUsize,
    listener_alive: AtomicBool,
    engine_closed: AtomicBool,
    engine: Mutex<Option<Box<dyn UiEngine>>>,
    sockets: Mutex<Vec<Arc<TcpStream>>>,
    wait_mutex: Mutex<()>,
    wait_cv: Condvar,
    token: String,
    bindings: Vec<SurfaceBinding>,
    expires_at: u64,
    timeout_ms: u64,
}

impl Shared {
    fn notify(&self) {
        let _guard = self
            .wait_mutex
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        self.wait_cv.notify_all();
    }

    fn register_socket(&self, socket: &Arc<TcpStream>) {
        let mut guard = self.sockets.lock().unwrap_or_else(|e| e.into_inner());
        guard.push(socket.clone());
    }

    fn unregister_socket(&self, socket: &Arc<TcpStream>) {
        let mut guard = self.sockets.lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|item| !Arc::ptr_eq(item, socket));
    }

    fn close_active_sockets(&self) {
        let guard = self.sockets.lock().unwrap_or_else(|e| e.into_inner());
        for socket in guard.iter() {
            let _ = socket.shutdown(std::net::Shutdown::Both);
        }
    }
}

/// Bounded loopback UI host. No `Debug` is derived.
pub struct UiHost {
    shared: Arc<Shared>,
    port: u16,
}

impl UiHost {
    /// Validate configuration, bind `127.0.0.1`, and start serving.
    ///
    /// Configuration is validated before any bind attempt and before any
    /// engine method is reachable.
    pub fn start(config: UiHostConfig, engine: Box<dyn UiEngine>) -> Result<Self, UiHostError> {
        validate_config(&config)?;

        let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, config.port))
            .map_err(|_| UiHostError::BackendUnavailable)?;
        let port = listener
            .local_addr()
            .map_err(|_| UiHostError::BackendUnavailable)?
            .port();
        listener
            .set_nonblocking(true)
            .map_err(|_| UiHostError::BackendUnavailable)?;

        let shared = Arc::new(Shared {
            shutdown: AtomicBool::new(false),
            handlers: AtomicUsize::new(0),
            listener_alive: AtomicBool::new(true),
            engine_closed: AtomicBool::new(false),
            engine: Mutex::new(Some(engine)),
            sockets: Mutex::new(Vec::new()),
            wait_mutex: Mutex::new(()),
            wait_cv: Condvar::new(),
            token: config.token,
            bindings: config.bindings,
            expires_at: config.expires_at,
            timeout_ms: config.timeout_ms,
        });

        let accept_shared = shared.clone();
        thread::Builder::new()
            .name("sky-ui-accept".to_string())
            .spawn(move || accept_loop(accept_shared, listener))
            .map_err(|_| UiHostError::BackendUnavailable)?;

        Ok(UiHost { shared, port })
    }

    /// Actual bound loopback port.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Signal shutdown; idempotent and safe to call from any thread.
    pub fn shutdown(&self) {
        if self.shared.shutdown.swap(true, Ordering::AcqRel) {
            return;
        }
        self.shared.close_active_sockets();
        self.shared.notify();
    }

    /// Whether every host-owned worker and the engine have fully stopped.
    pub fn is_quiescent(&self) -> bool {
        !self.shared.listener_alive.load(Ordering::Acquire)
            && self.shared.handlers.load(Ordering::Acquire) == 0
            && self.shared.engine_closed.load(Ordering::Acquire)
    }

    /// Wait until [`UiHost::is_quiescent`] is true, or the caller's timeout
    /// elapses. Returns `true` only when shutdown is genuine.
    pub fn wait_closed(&self, timeout: Duration) -> bool {
        let limit = Instant::now() + timeout;
        let mut guard = self
            .shared
            .wait_mutex
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        loop {
            if self.is_quiescent() {
                return true;
            }
            let now = Instant::now();
            if now >= limit {
                return self.is_quiescent();
            }
            let step = limit.saturating_duration_since(now);
            let (next, _) = self
                .shared
                .wait_cv
                .wait_timeout(guard, step)
                .unwrap_or_else(|e| e.into_inner());
            guard = next;
        }
    }
}

impl Drop for UiHost {
    fn drop(&mut self) {
        // Signal shutdown but never wait indefinitely on an uncooperative
        // engine implementation.
        self.shutdown();
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn validate_config(config: &UiHostConfig) -> Result<(), UiHostError> {
    if config.port < MIN_PORT {
        return Err(UiHostError::BackendUnavailable);
    }
    if config.timeout_ms < MIN_TIMEOUT_MS || config.timeout_ms > MAX_TIMEOUT_MS {
        return Err(UiHostError::BackendUnavailable);
    }
    if config.expires_at == 0 || config.expires_at > MAX_SAFE_INTEGER {
        return Err(UiHostError::BackendUnavailable);
    }
    if config.expires_at <= unix_now() {
        return Err(UiHostError::BackendUnavailable);
    }
    if !valid_token(&config.token) {
        return Err(UiHostError::BackendUnavailable);
    }
    // A trusted token that appears inside any fixed outbound code would make that
    // code itself leak a runtime token substring; reject such configurations
    // before binding or invoking any engine method.
    if token_is_fixed_code_substring(&config.token) {
        return Err(UiHostError::BackendUnavailable);
    }
    if !valid_bindings(&config.bindings, &config.token) {
        return Err(UiHostError::BackendUnavailable);
    }
    Ok(())
}

fn valid_token(token: &str) -> bool {
    let bytes = token.as_bytes();
    (16..=128).contains(&bytes.len())
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

/// Reject tokens that would appear inside a fixed outbound code.
/// This is a strict-subset trusted-token validation: the decoder's accepted
/// token API is unchanged, but a token that is a substring of any possible
/// fixed success/error code cannot be used as a trusted configuration token.
fn token_is_fixed_code_substring(token: &str) -> bool {
    [
        "UI_ACTED",
        "UI_DENIED",
        "UI_PERMISSION_DENIED",
        "UI_STALE",
        "UI_EXPIRED",
        "UI_BOUNDS_EXCEEDED",
        "UI_BACKEND_UNAVAILABLE",
    ]
    .iter()
    .any(|code| code.contains(token))
}

fn valid_bindings(bindings: &[SurfaceBinding], token: &str) -> bool {
    if bindings.is_empty() || bindings.len() > 2 {
        return false;
    }
    let mut browser = false;
    let mut computer = false;
    for binding in bindings {
        if !valid_binding_identifier(&binding.host) || !valid_binding_identifier(&binding.surface) {
            return false;
        }
        if binding.host.contains(token) || binding.surface.contains(token) {
            return false;
        }
        match binding.kind {
            SurfaceKind::Browser => {
                if browser {
                    return false;
                }
                browser = true;
            }
            SurfaceKind::Computer => {
                if computer {
                    return false;
                }
                computer = true;
            }
        }
    }
    true
}

fn valid_binding_identifier(value: &str) -> bool {
    let bytes = value.as_bytes();
    (1..=128).contains(&bytes.len())
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-'))
}

fn accept_loop(shared: Arc<Shared>, listener: TcpListener) {
    let mut workers: Vec<thread::JoinHandle<()>> = Vec::new();

    loop {
        workers.retain(|handle| !handle.is_finished());
        if shared.shutdown.load(Ordering::Acquire) {
            break;
        }
        match listener.accept() {
            Ok((stream, _addr)) => {
                if shared.shutdown.load(Ordering::Acquire) {
                    drop(stream);
                    break;
                }
                if shared.handlers.load(Ordering::Acquire) >= MAX_HANDLERS {
                    // Excess connection is dropped immediately: no thread, no
                    // buffer growth, no queuing.
                    drop(stream);
                    continue;
                }
                if workers.len() >= MAX_HANDLERS {
                    // Finished-handle reaping has already run above; the
                    // worker vector is still at the fixed bound.
                    drop(stream);
                    continue;
                }
                if stream.set_nonblocking(true).is_err() {
                    let _ = stream.shutdown(std::net::Shutdown::Both);
                    continue;
                }
                let _ = stream.set_nodelay(true);
                let socket = Arc::new(stream);
                shared.register_socket(&socket);
                shared.handlers.fetch_add(1, Ordering::AcqRel);
                let deadline = Instant::now() + Duration::from_millis(shared.timeout_ms);

                let handler_shared = shared.clone();
                let fallback = socket.clone();
                match thread::Builder::new()
                    .name("sky-ui-conn".to_string())
                    .spawn(move || run_handler(handler_shared, socket, deadline))
                {
                    Ok(handle) => workers.push(handle),
                    Err(_) => {
                        let _ = fallback.shutdown(std::net::Shutdown::Both);
                        shared.unregister_socket(&fallback);
                        shared.handlers.fetch_sub(1, Ordering::AcqRel);
                        shared.notify();
                    }
                }
            }
            Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(5));
            }
            Err(_) => {
                thread::sleep(Duration::from_millis(5));
            }
        }
    }

    drop(listener);
    shared.listener_alive.store(false, Ordering::Release);
    shared.notify();

    // Wait for every handler to genuinely exit before touching the engine
    // again. A handler stuck inside an uncooperative engine keeps ownership
    // here, exactly as documented.
    {
        let mut guard = shared.wait_mutex.lock().unwrap_or_else(|e| e.into_inner());
        while shared.handlers.load(Ordering::Acquire) > 0 {
            let (next, _) = shared
                .wait_cv
                .wait_timeout(guard, Duration::from_millis(50))
                .unwrap_or_else(|e| e.into_inner());
            guard = next;
        }
    }

    for handle in workers {
        let _ = handle.join();
    }

    // Engine close runs exactly once, after all executions have returned.
    let close_ok = {
        let mut slot = shared.engine.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(mut engine) = slot.take() {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                engine.close();
            }))
            .is_ok()
        } else {
            false
        }
    };
    if close_ok {
        shared.engine_closed.store(true, Ordering::Release);
    }
    shared.notify();
}

/// Read/transport failure classification. Never rendered to the client.
enum ReadFailure {
    Timeout,
    Closed,
    Malformed,
}

fn run_handler(shared: Arc<Shared>, stream: Arc<TcpStream>, deadline: Instant) {
    let inner_shared = shared.clone();
    let inner_stream = stream.clone();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        if let Some(bytes) = process_request(&inner_shared, &inner_stream, deadline) {
            let _ = write_all_deadline(&inner_stream, &bytes, deadline);
        }
    }));
    let _ = outcome;

    let _ = stream.shutdown(std::net::Shutdown::Both);
    shared.unregister_socket(&stream);
    shared.handlers.fetch_sub(1, Ordering::AcqRel);
    shared.notify();
}

fn process_request(
    shared: &Arc<Shared>,
    stream: &Arc<TcpStream>,
    deadline: Instant,
) -> Option<Vec<u8>> {
    let mut raw: Vec<u8> = Vec::with_capacity(4_096);
    let header_end = match read_header_frame(stream, &mut raw, deadline) {
        Ok(position) => position,
        Err(ReadFailure::Timeout) | Err(ReadFailure::Closed) => return None,
        Err(ReadFailure::Malformed) => return Some(denied_response()),
    };

    // Request line is the exact literal this transport accepts.
    let first_crlf = match find_crlf(&raw[..header_end]) {
        Some(index) => index,
        None => return Some(denied_response()),
    };
    if first_crlf > MAX_REQUEST_LINE {
        return Some(denied_response());
    }
    if &raw[..first_crlf] != REQUEST_LINE {
        return Some(denied_response());
    }

    // Header region sits between the request line CRLF and the closing CRLF.
    let region_start = first_crlf + 2;
    if region_start > header_end.saturating_sub(2) {
        return Some(denied_response());
    }
    let region_end = header_end - 2;
    let region = &raw[region_start..region_end];

    let mut headers: Vec<(String, String)> = Vec::new();
    let mut index = 0usize;
    while index < region.len() {
        let relative = match find_crlf(&region[index..]) {
            Some(value) => value,
            None => return Some(denied_response()),
        };
        let line = &region[index..index + relative];
        index += relative + 2;
        if line.is_empty() {
            continue;
        }
        let colon = match line.iter().position(|b| *b == b':') {
            Some(value) => value,
            None => return Some(denied_response()),
        };
        let name = match std::str::from_utf8(&line[..colon]) {
            Ok(value) => value,
            Err(_) => return Some(denied_response()),
        };
        let mut value_bytes = &line[colon + 1..];
        // Remove exactly one optional ASCII SP after ':' and keep every other
        // byte for the decoder.
        if value_bytes.first() == Some(&b' ') {
            value_bytes = &value_bytes[1..];
        }
        let value = match std::str::from_utf8(value_bytes) {
            Ok(value) => value,
            Err(_) => return Some(denied_response()),
        };
        if headers.len() >= MAX_HEADER_PAIRS {
            return Some(denied_response());
        }
        headers.push((name.to_string(), value.to_string()));
    }

    // Framing denials that must happen before the body is read at all.
    let mut content_length_count = 0usize;
    let mut content_length_value: Option<&str> = None;
    for (name, value) in &headers {
        let lower = name.to_ascii_lowercase();
        match lower.as_str() {
            "transfer-encoding" | "content-encoding" => return Some(denied_response()),
            "content-length" => {
                content_length_count += 1;
                content_length_value = Some(value.as_str());
            }
            _ => {}
        }
    }
    if content_length_count != 1 {
        return Some(denied_response());
    }
    let content_length = match canonical_decimal(content_length_value.unwrap_or("")) {
        Some(value) if value >= 1 && value <= MAX_BODY_BYTES as u64 => value,
        _ => return Some(denied_response()),
    };

    let mut body: Vec<u8> = raw[header_end..].to_vec();
    if body.len() as u64 > content_length {
        return Some(denied_response());
    }
    let mut chunk = [0u8; 1_024];
    while (body.len() as u64) < content_length {
        match read_some(stream, &mut chunk, deadline) {
            Ok(0) => return None,
            Ok(read) => {
                body.extend_from_slice(&chunk[..read]);
                if body.len() as u64 > content_length {
                    return Some(denied_response());
                }
            }
            Err(ReadFailure::Timeout) | Err(ReadFailure::Closed) => return None,
            Err(ReadFailure::Malformed) => return Some(denied_response()),
        }
    }

    let now = unix_now();
    let decoded = decode_request(
        "POST",
        "/sky-ui",
        &headers,
        &body,
        &shared.token,
        &shared.bindings,
        now,
        shared.expires_at,
    );
    let request = match decoded {
        Ok(value) => value,
        Err(error) => return Some(error_response(error.status(), error.code())),
    };

    if Instant::now() >= deadline {
        return None;
    }

    dispatch(shared, stream, deadline, &request)
}

fn dispatch(
    shared: &Arc<Shared>,
    stream: &Arc<TcpStream>,
    deadline: Instant,
    request: &UiHostRequest,
) -> Option<Vec<u8>> {
    if shared.shutdown.load(Ordering::Acquire) {
        return Some(error_response(503, "UI_BACKEND_UNAVAILABLE"));
    }

    // Exactly one engine execute at a time; a competing validated request is
    // refused immediately and is never queued.
    let mut guard = match shared.engine.try_lock() {
        Ok(value) => value,
        Err(TryLockError::WouldBlock) => return Some(error_response(200, "UI_DENIED")),
        Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
    };

    if guard.is_none() {
        return Some(error_response(503, "UI_BACKEND_UNAVAILABLE"));
    }
    if shared.shutdown.load(Ordering::Acquire) {
        return Some(error_response(503, "UI_BACKEND_UNAVAILABLE"));
    }
    if Instant::now() >= deadline {
        return None;
    }
    if unix_now() >= shared.expires_at {
        return Some(error_response(200, "UI_EXPIRED"));
    }

    let cancel = Arc::new(AtomicBool::new(false));
    let context = UiCallContext {
        cancel: cancel.clone(),
        deadline,
        expires_at: shared.expires_at,
    };

    let stop = Arc::new(AtomicBool::new(false));
    let watcher = match spawn_watcher(
        stream.clone(),
        cancel.clone(),
        stop.clone(),
        deadline,
        shared.expires_at,
    ) {
        Some(handle) => handle,
        None => return Some(error_response(503, "UI_BACKEND_UNAVAILABLE")),
    };

    if shared.shutdown.load(Ordering::Acquire)
        || Instant::now() >= deadline
        || unix_now() >= shared.expires_at
    {
        stop.store(true, Ordering::Release);
        let _ = watcher.join();
        return None;
    }

    if cancel.load(Ordering::Acquire) {
        stop.store(true, Ordering::Release);
        let _ = watcher.join();
        return None;
    }

    // Immediately before execution, synchronously sample nonblocking peer
    // readiness. Any extra readable byte, EOF, or fatal socket error cancels;
    // WouldBlock is the only acceptable result. This check never waits or
    // retries.
    let mut probe = [0u8; 1];
    match stream.peek(&mut probe) {
        Ok(0) => {
            cancel.store(true, Ordering::Release);
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
        Ok(_) => {
            cancel.store(true, Ordering::Release);
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
        Err(ref e)
            if e.kind() == io::ErrorKind::WouldBlock
                || e.kind() == io::ErrorKind::Interrupted => {}
        Err(_) => {
            cancel.store(true, Ordering::Release);
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
    }
    if cancel.load(Ordering::Acquire) {
        stop.store(true, Ordering::Release);
        let _ = watcher.join();
        return None;
    }

    let reply = {
        let engine = guard.as_mut().expect("engine present");
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            engine.execute(request, &context)
        }));
        match outcome {
            Ok(value) => value,
            Err(_) => Err(UiEngineCode::BackendUnavailable),
        }
    };

    stop.store(true, Ordering::Release);
    let _ = watcher.join();

    // Re-check cancellation, deadline, shutdown and expiry after the engine
    // returns; a cancelled or timed-out execution never yields success.
    if cancel.load(Ordering::Acquire) || Instant::now() >= deadline {
        return None;
    }
    if shared.shutdown.load(Ordering::Acquire) {
        return Some(error_response(503, "UI_BACKEND_UNAVAILABLE"));
    }
    if unix_now() >= shared.expires_at {
        return Some(error_response(200, "UI_EXPIRED"));
    }

    let body_text = match reply {
        Ok(UiEngineReply::Observation {
            destination,
            revision,
            marker,
            refs,
        }) => {
            if !matches!(request.action, UiAction::Observe) {
                return Some(error_response(200, "UI_BACKEND_UNAVAILABLE"));
            }
            match build_observation(shared, request, &destination, revision, &marker, &refs) {
                Some(value) => value,
                None => return Some(error_response(200, "UI_BACKEND_UNAVAILABLE")),
            }
        }
        Ok(UiEngineReply::Action { acted, code }) => {
            if matches!(request.action, UiAction::Observe) {
                return Some(error_response(200, "UI_BACKEND_UNAVAILABLE"));
            }
            let valid = if acted {
                code == UiEngineCode::Acted
            } else {
                matches!(
                    code,
                    UiEngineCode::Denied
                        | UiEngineCode::PermissionDenied
                        | UiEngineCode::Stale
                        | UiEngineCode::Expired
                        | UiEngineCode::BoundsExceeded
                        | UiEngineCode::BackendUnavailable
                )
            };
            if !valid {
                return Some(error_response(200, "UI_BACKEND_UNAVAILABLE"));
            }
            action_body(acted, code.as_str())
        }
        Err(code) => {
            if code == UiEngineCode::Acted {
                return Some(error_response(200, "UI_BACKEND_UNAVAILABLE"));
            }
            action_body(false, code.as_str())
        }
    };

    if body_text.len() > MAX_RESPONSE_BODY {
        return Some(error_response(200, "UI_BACKEND_UNAVAILABLE"));
    }

    // Runtime-token containment: an engine string may never carry the runtime
    // token into an outbound body. This substitutes a fixed permission denial
    // rather than attempting any redaction.
    if !shared.token.is_empty() && body_text.contains(&shared.token) {
        return Some(error_response(200, "UI_PERMISSION_DENIED"));
    }

    Some(build_http(200, &body_text))
}

fn spawn_watcher(
    stream: Arc<TcpStream>,
    cancel: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    deadline: Instant,
    expires_at: u64,
) -> Option<thread::JoinHandle<()>> {
    thread::Builder::new()
        .name("sky-ui-watch".to_string())
        .spawn(move || {
            let mut buf = [0u8; 1];
            while !stop.load(Ordering::Acquire) {
                if Instant::now() >= deadline || unix_now() >= expires_at {
                    cancel.store(true, Ordering::Release);
                    let _ = stream.shutdown(std::net::Shutdown::Both);
                    return;
                }
                match stream.peek(&mut buf) {
                    Ok(0) => {
                        cancel.store(true, Ordering::Release);
                        let _ = stream.shutdown(std::net::Shutdown::Both);
                        return;
                    }
                    Ok(_) => {
                        cancel.store(true, Ordering::Release);
                        let _ = stream.shutdown(std::net::Shutdown::Both);
                        return;
                    }
                    Err(ref e)
                        if e.kind() == io::ErrorKind::WouldBlock
                            || e.kind() == io::ErrorKind::Interrupted => {}
                    Err(_) => {
                        cancel.store(true, Ordering::Release);
                        let _ = stream.shutdown(std::net::Shutdown::Both);
                        return;
                    }
                }
                // Poll in short slices so the watcher exits promptly once the
                // engine returns.
                for _ in 0..2 {
                    if stop.load(Ordering::Acquire) {
                        return;
                    }
                    thread::sleep(Duration::from_millis(5));
                }
            }
        })
        .ok()
}

fn read_header_frame(
    stream: &TcpStream,
    buffer: &mut Vec<u8>,
    deadline: Instant,
) -> Result<usize, ReadFailure> {
    if let Some(position) = find_crlfcrlf(buffer) {
        let header_end = position + 4;
        if header_end > MAX_HEADER_FRAME {
            return Err(ReadFailure::Malformed);
        }
        if !validate_frame_bytes(&buffer[..header_end]) {
            return Err(ReadFailure::Malformed);
        }
        return Ok(header_end);
    }

    let mut chunk = [0u8; 1_024];
    loop {
        if buffer.len() >= MAX_HEADER_FRAME {
            return Err(ReadFailure::Malformed);
        }
        let remaining = MAX_HEADER_FRAME - buffer.len();
        let cap = remaining.min(chunk.len());
        let read = read_some(stream, &mut chunk[..cap], deadline)?;
        if read == 0 {
            return Err(ReadFailure::Closed);
        }
        buffer.extend_from_slice(&chunk[..read]);

        if let Some(position) = find_crlfcrlf(buffer) {
            let header_end = position + 4;
            if header_end > MAX_HEADER_FRAME {
                return Err(ReadFailure::Malformed);
            }
            if !validate_frame_bytes(&buffer[..header_end]) {
                return Err(ReadFailure::Malformed);
            }
            return Ok(header_end);
        }
        if buffer.len() > MAX_HEADER_FRAME {
            return Err(ReadFailure::Malformed);
        }
        if !validate_frame_bytes(buffer) {
            return Err(ReadFailure::Malformed);
        }
    }
}

fn read_some(
    mut stream: &TcpStream,
    buffer: &mut [u8],
    deadline: Instant,
) -> Result<usize, ReadFailure> {
    loop {
        if Instant::now() >= deadline {
            return Err(ReadFailure::Timeout);
        }
        match stream.read(buffer) {
            Ok(read) => return Ok(read),
            Err(ref e)
                if e.kind() == io::ErrorKind::WouldBlock
                    || e.kind() == io::ErrorKind::Interrupted =>
            {
                thread::sleep(Duration::from_millis(1));
            }
            Err(_) => return Err(ReadFailure::Closed),
        }
    }
}

fn write_all_deadline(
    mut stream: &TcpStream,
    data: &[u8],
    deadline: Instant,
) -> io::Result<()> {
    let mut written = 0usize;
    while written < data.len() {
        if Instant::now() >= deadline {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "timeout"));
        }
        match stream.write(&data[written..]) {
            Ok(0) => {
                return Err(io::Error::new(io::ErrorKind::WriteZero, "write zero"));
            }
            Ok(count) => written += count,
            Err(ref e)
                if e.kind() == io::ErrorKind::WouldBlock
                    || e.kind() == io::ErrorKind::Interrupted =>
            {
                thread::sleep(Duration::from_millis(1));
            }
            Err(error) => return Err(error),
        }
    }
    Ok(())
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

fn validate_frame_bytes(buffer: &[u8]) -> bool {
    for i in 0..buffer.len() {
        let byte = buffer[i];
        if byte == 0 {
            return false;
        }
        if byte == b'\n' {
            if i == 0 || buffer[i - 1] != b'\r' {
                return false;
            }
        } else if byte == b'\r' && i + 1 < buffer.len() && buffer[i + 1] != b'\n' {
            return false;
        }
    }
    true
}

fn canonical_decimal(lexeme: &str) -> Option<u64> {
    let bytes = lexeme.as_bytes();
    if bytes.is_empty() || bytes[0] == b'0' {
        return None;
    }
    if !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    lexeme.parse::<u64>().ok()
}

fn denied_response() -> Vec<u8> {
    error_response(403, "UI_DENIED")
}

fn error_response(status: u16, code: &str) -> Vec<u8> {
    let body = action_body(false, code);
    build_http(status, &body)
}

fn action_body(acted: bool, code: &str) -> String {
    let mut body = String::with_capacity(48);
    body.push_str("{\"acted\":");
    body.push_str(if acted { "true" } else { "false" });
    body.push_str(",\"code\":\"");
    body.push_str(code);
    body.push_str("\"}");
    body
}

fn build_http(status: u16, body: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len() + 128);
    out.extend_from_slice(
        format!("HTTP/1.1 {} {}\r\n", status, reason_phrase(status)).as_bytes(),
    );
    out.extend_from_slice(b"Content-Type: application/json\r\n");
    out.extend_from_slice(format!("Content-Length: {}\r\n", body.len()).as_bytes());
    out.extend_from_slice(b"Connection: close\r\n\r\n");
    out.extend_from_slice(body.as_bytes());
    out
}

fn reason_phrase(status: u16) -> &'static str {
    match status {
        200 => "OK",
        403 => "Forbidden",
        503 => "Service Unavailable",
        _ => "Error",
    }
}

fn json_escape(out: &mut String, value: &str) {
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

fn build_observation(
    shared: &Arc<Shared>,
    request: &UiHostRequest,
    destination: &str,
    revision: u64,
    marker: &str,
    refs: &[String],
) -> Option<String> {
    if revision == 0 || revision > MAX_SAFE_INTEGER {
        return None;
    }
    if marker.len() > 512 || refs.len() > 128 {
        return None;
    }
    let kind = match request.kind {
        SurfaceKind::Browser => UiKind::Browser,
        SurfaceKind::Computer => UiKind::Computer,
    };
    let refs_slice: Vec<&str> = refs.iter().map(|value| value.as_str()).collect();
    if Snapshot::new(
        kind,
        &request.host,
        &request.surface,
        destination,
        revision,
        marker,
        &refs_slice,
    )
    .is_err()
    {
        return None;
    }
    match kind {
        UiKind::Browser => {
            if !canonical_browser_url(destination) {
                return None;
            }
        }
        UiKind::Computer => {
            if !canonical_computer_destination(destination) {
                return None;
            }
        }
    }

    // Identity (kind/host/surface) is always taken from the decoded request,
    // never chosen by the engine.
    let mut body = String::with_capacity(256);
    body.push_str("{\"kind\":");
    json_escape(&mut body, request.kind.as_str());
    body.push_str(",\"host\":");
    json_escape(&mut body, &request.host);
    body.push_str(",\"surface\":");
    json_escape(&mut body, &request.surface);
    body.push_str(",\"destination\":");
    json_escape(&mut body, destination);
    body.push_str(",\"revision\":");
    body.push_str(&revision.to_string());
    body.push_str(",\"marker\":");
    json_escape(&mut body, marker);
    body.push_str(",\"refs\":[");
    for (index, value) in refs.iter().enumerate() {
        if index > 0 {
            body.push(',');
        }
        json_escape(&mut body, value);
    }
    body.push_str("]}");

    let _ = shared;
    Some(body)
}

fn canonical_computer_destination(destination: &str) -> bool {
    if destination.is_empty() || destination.len() > 2_048 {
        return false;
    }
    destination
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-'))
}

fn canonical_browser_url(url: &str) -> bool {
    for &byte in url.as_bytes() {
        if byte >= 0x80
            || byte <= 0x20
            || byte == 0x7f
            || byte == b'*'
            || byte == b'\\'
            || byte == b'"'
            || byte == b'<'
            || byte == b'>'
            || byte == b'`'
            || byte == b'{'
            || byte == b'}'
            || byte == b'|'
            || byte == b'^'
        {
            return false;
        }
    }
    if url.contains('?') || url.contains('#') {
        return false;
    }
    let (is_http, rest) = if let Some(value) = url.strip_prefix("http://") {
        (true, value)
    } else if let Some(value) = url.strip_prefix("https://") {
        (false, value)
    } else {
        return false;
    };

    let slash = match rest.find('/') {
        Some(index) => index,
        None => return false,
    };
    let authority = &rest[..slash];
    let path = &rest[slash..];
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    if authority.bytes().any(|b| b.is_ascii_uppercase()) {
        return false;
    }

    let (host, port_text) = if let Some(inner) = authority.strip_prefix('[') {
        let close = match inner.find(']') {
            Some(index) => index,
            None => return false,
        };
        let literal = &inner[..close];
        let after = &inner[close + 1..];
        let port = if after.is_empty() {
            None
        } else if let Some(value) = after.strip_prefix(':') {
            Some(value)
        } else {
            return false;
        };
        if literal.contains('.') {
            return false;
        }
        let address: Ipv6Addr = match literal.parse() {
            Ok(value) => value,
            Err(_) => return false,
        };
        if address.to_string() != literal {
            return false;
        }
        (literal, port)
    } else {
        match authority.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (authority, None),
        }
    };

    if !authority.starts_with('[') {
        if host.is_empty() {
            return false;
        }
        if let Ok(address) = host.parse::<Ipv4Addr>() {
            if address.to_string() != host {
                return false;
            }
        } else {
            if host.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
                return false;
            }
            if let Some(last) = host.rsplit('.').next() {
                let decimal = !last.is_empty()
                    && last.bytes().all(|b| b.is_ascii_digit());
                let hex = last
                    .strip_prefix("0x")
                    .map_or(false, |tail| {
                        !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_hexdigit())
                    });
                if decimal || hex {
                    return false;
                }
            }
            for label in host.split('.') {
                if label.is_empty() {
                    return false;
                }
                if label.starts_with('-') || label.ends_with('-') {
                    return false;
                }
                if !label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                {
                    return false;
                }
            }
        }
    }

    if let Some(port) = port_text {
        if port.is_empty() {
            return false;
        }
        if port.len() > 1 && port.starts_with('0') {
            return false;
        }
        match port.parse::<u32>() {
            Ok(value) if (1..=65_535).contains(&value) => {}
            _ => return false,
        }
        if is_http && port == "80" {
            return false;
        }
        if !is_http && port == "443" {
            return false;
        }
    }

    for segment in path.split('/') {
        let lower = segment.to_ascii_lowercase();
        if segment == "." || segment == ".." {
            return false;
        }
        if lower == "%2e" || lower == "%2e%2e" || lower == ".%2e" || lower == "%2e." {
            return false;
        }
    }

    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_token() -> String {
        "abcdefghijklmnop".to_string()
    }

    #[test]
    fn browser_url_accepts_canonical_forms() {
        assert!(canonical_browser_url("https://example.com/"));
        assert!(canonical_browser_url("http://127.0.0.1/"));
        assert!(canonical_browser_url("https://[::1]/"));
        assert!(canonical_browser_url("https://example.com:8443/a/b"));
    }

    #[test]
    fn browser_url_rejects_noncanonical_forms() {
        assert!(!canonical_browser_url("https://Example.com/"));
        assert!(!canonical_browser_url("https://example.com"));
        assert!(!canonical_browser_url("https://example.com/?q=1"));
        assert!(!canonical_browser_url("https://user@example.com/"));
        assert!(!canonical_browser_url("https://example.com/a/../b"));
        assert!(!canonical_browser_url("https://example.com/%2e%2e/"));
        assert!(!canonical_browser_url("https://example.com:443/"));
        assert!(!canonical_browser_url("ftp://example.com/"));
        assert!(!canonical_browser_url("https://999.999.999.999/"));
    }

    #[test]
    fn computer_destination_grammar_is_exact() {
        assert!(canonical_computer_destination("session:1"));
        assert!(canonical_computer_destination("A_b-1.2:3"));
        assert!(!canonical_computer_destination("a/b"));
        assert!(!canonical_computer_destination("a b"));
        assert!(!canonical_computer_destination(""));
    }

    #[test]
    fn config_validation_rejects_invalid_bounds() {
        let mut config = UiHostConfig {
            port: 80,
            timeout_ms: 500,
            token: sample_token(),
            bindings: vec![],
            expires_at: unix_now() + 3_600,
        };
        assert!(validate_config(&config).is_err());

        config.port = 18_080;
        config.timeout_ms = 50;
        assert!(validate_config(&config).is_err());

        config.timeout_ms = 1_000;
        config.expires_at = 0;
        assert!(validate_config(&config).is_err());

        config.expires_at = unix_now() + 1;
        config.token = "short".to_string();
        assert!(validate_config(&config).is_err());
    }

    #[test]
    fn config_validation_accepts_valid_shape() {
        let config = UiHostConfig {
            port: 18_080,
            timeout_ms: 1_000,
            token: sample_token(),
            bindings: vec![SurfaceBinding::new(SurfaceKind::Browser, "localhost", "main").unwrap()],
            expires_at: unix_now() + 3_600,
        };
        assert!(validate_config(&config).is_ok());
    }

    #[test]
    fn fixed_error_bodies_stay_in_closed_set() {
        let bytes = error_response(403, "UI_DENIED");
        let text = String::from_utf8(bytes).expect("utf8");
        assert!(text.contains("{\"acted\":false,\"code\":\"UI_DENIED\"}"));
        assert!(text.contains("Connection: close"));
        assert!(text.contains("Content-Type: application/json"));
    }
}
