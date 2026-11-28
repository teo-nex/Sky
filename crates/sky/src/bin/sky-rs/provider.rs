//! One authenticated loopback route per worker. Only this process holds the upstream key.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use sky::json::{self, JsonValue};

use super::net;

const MAX_HEADER: usize = 16 * 1024;
const MAX_REQUEST: usize = 512_000;
const MAX_RESPONSE: usize = 16 * 1024 * 1024;
const MAX_TURNS: usize = 32;
// Matches the worker's standard turn budget: the bridge must not cut off a
// turn the worker would still accept. Python left direct gateways unwrapped,
// so the effective ceiling there was the same worker deadline.
const TURN_TIMEOUT: Duration = Duration::from_secs(600);
const LOCAL_TIMEOUT: Duration = Duration::from_secs(10);

pub fn endpoint(base: &str) -> Result<net::Url, String> {
    let invalid = "Expected an HTTPS provider base URL without userinfo, query or fragment";
    if !base.starts_with("https://") {
        return Err(invalid.into());
    }
    let url = net::parse_url(&format!("{}/chat/completions", base.trim_end_matches('/')))
        .map_err(|_| invalid)?;
    if !url.https {
        return Err(invalid.into());
    }
    Ok(url)
}

enum Upstream {
    Remote(net::Url, String),
    ChatGpt(PathBuf),
    Relay(super::relay::Relay),
}

pub struct Bridge {
    pub url: String,
    pub token: String,
    port: u16,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        // Wake the accept loop instead of waiting out its poll interval.
        if let Ok(mut hint) = TcpStream::connect((Ipv4Addr::LOCALHOST, self.port)) {
            let _ = hint.write_all(b"X");
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Bridge {
    pub fn relay(root: PathBuf, model: &str) -> Result<Self, String> {
        Self::listen(
            Upstream::Relay(super::relay::Relay::new(root)?),
            model,
            Duration::from_secs(600),
        )
    }

    pub fn chatgpt(base: PathBuf, model: &str, seconds: u64) -> Result<Self, String> {
        Self::listen(Upstream::ChatGpt(base), model, Duration::from_secs(seconds))
    }

    pub fn start(base: &str, model: &str, key_env: &str) -> Result<Self, String> {
        let upstream = if let Some(port) = base
            .strip_prefix("http://127.0.0.1:")
            .and_then(|s| s.strip_suffix("/v1"))
        {
            let port: u16 = port
                .parse()
                .ok()
                .filter(|n| *n != 0)
                .ok_or("Invalid local gateway port")?;
            net::parse_url(&format!("http://127.0.0.1:{port}/v1/chat/completions"))
                .map_err(|_| "Invalid gateway URL")?
        } else {
            endpoint(base)?
        };
        let secret = std::env::var(key_env).map_err(|_| "Missing provider credential")?;
        if secret.is_empty() || secret.len() > 4096 || !secret.bytes().all(|b| b.is_ascii_graphic())
        {
            return Err("Invalid provider credential".into());
        }
        Self::listen(Upstream::Remote(upstream, secret), model, TURN_TIMEOUT)
    }

    fn listen(upstream: Upstream, model: &str, budget: Duration) -> Result<Self, String> {
        let mut bytes = [0; 32];
        sky::secutil::fill_random(&mut bytes).map_err(|_| "Cannot generate bridge credential")?;
        let token = sky::sha256::hex(&bytes);
        let listener =
            TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|_| "Cannot bind worker route")?;
        listener
            .set_nonblocking(true)
            .map_err(|_| "Cannot configure worker route")?;
        let port = listener
            .local_addr()
            .map_err(|_| "Missing worker route address")?
            .port();
        let bearer = format!("Bearer {token}");
        let model = model.to_owned();
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let thread = std::thread::Builder::new()
            .name("sky-provider-bridge".into())
            .spawn(move || serve(listener, &bearer, &model, upstream, budget, flag))
            .map_err(|_| "Cannot start provider bridge")?;
        Ok(Self {
            url: format!("http://127.0.0.1:{port}/v1"),
            token,
            port,
            stop,
            thread: Some(thread),
        })
    }
}

fn serve(
    listener: TcpListener,
    bearer: &str,
    model: &str,
    upstream: Upstream,
    budget: Duration,
    stop: Arc<AtomicBool>,
) {
    // The conversation and turn counter are shared: ChatGPT continuity is
    // per-bridge, and the turn budget is global. Connections themselves run
    // on their own threads so a stalled or idle peer cannot starve the worker.
    let shared = Arc::new(std::sync::Mutex::new((
        super::responses::Conversation::default(),
        0usize,
    )));
    let upstream = Arc::new(upstream);
    let bearer = Arc::new(bearer.to_string());
    let model = Arc::new(model.to_string());
    loop {
        if stop.load(Ordering::Acquire) {
            return;
        }
        let accepted = listener.accept();
        let socket = match accepted {
            Ok((socket, _)) => socket,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(15));
                continue;
            }
            Err(_) => return,
        };
        let shared = shared.clone();
        let upstream = upstream.clone();
        let bearer = bearer.clone();
        let model = model.clone();
        std::thread::spawn(move || {
            serve_connection(socket, &bearer, &model, &upstream, budget, &shared);
        });
    }
}

fn serve_connection(
    mut socket: TcpStream,
    bearer: &str,
    model: &str,
    upstream: &Upstream,
    budget: Duration,
    shared: &std::sync::Mutex<(super::responses::Conversation, usize)>,
) {
    let _ = socket.set_read_timeout(Some(LOCAL_TIMEOUT));
    let _ = socket.set_write_timeout(Some(LOCAL_TIMEOUT));
    // The Python custom bridge strips reasoning_effort for remote providers;
    // the ChatGPT adapter forwards it. Match that split.
    let strip_reasoning = matches!(upstream, Upstream::Remote(_, _));
    let body = match read_request(&mut socket, bearer, model, strip_reasoning) {
        Ok(body) => body,
        Err(code) => {
            reject(&mut socket, code);
            return;
        }
    };
    if matches!(upstream, Upstream::Remote(_, _)) {
        let mut guard = match shared.lock() {
            Ok(guard) => guard,
            Err(_) => {
                reject(&mut socket, 502);
                return;
            }
        };
        let (_, turns) = &mut *guard;
        if *turns >= MAX_TURNS {
            reject(&mut socket, 429);
            return;
        }
        *turns += 1;
    }
    // Once streaming starts, a failure must leave the message incomplete.
    // Never turn a truncated response into a successful zero-sized final chunk.
    let deadline = Instant::now() + budget;
    match upstream {
        Upstream::Remote(url, secret) => {
            let _ = forward(url, secret, body, &mut socket, deadline);
        }
        Upstream::ChatGpt(base) => {
            let result = {
                let mut guard = match shared.lock() {
                    Ok(guard) => guard,
                    Err(_) => {
                        reject(&mut socket, 502);
                        return;
                    }
                };
                let (conversation, turns) = &mut *guard;
                if *turns >= MAX_TURNS {
                    reject(&mut socket, 429);
                    return;
                }
                *turns += 1;
                conversation.turn(base, &body, deadline)
            };
            match result {
                Ok((status, wire)) => {
                    let header = format!("HTTP/1.1 {status} Response\r\nContent-Type: text/event-stream\r\nConnection: close\r\nContent-Length: {}\r\n\r\n", wire.len());
                    let _ = socket
                        .write_all(header.as_bytes())
                        .and_then(|_| socket.write_all(&wire));
                }
                Err(code) => reject(&mut socket, code),
            }
        }
        Upstream::Relay(relay) => {
            {
                let mut guard = match shared.lock() {
                    Ok(guard) => guard,
                    Err(_) => {
                        reject(&mut socket, 502);
                        return;
                    }
                };
                let (_, turns) = &mut *guard;
                if *turns >= MAX_TURNS {
                    reject(&mut socket, 429);
                    return;
                }
                *turns += 1;
            }
            match relay.request(body) {
                Ok((status, wire)) => {
                    let header = format!("HTTP/1.1 {status} Response\r\nContent-Type: text/event-stream\r\nConnection: close\r\nContent-Length: {}\r\n\r\n", wire.len());
                    let _ = socket
                        .write_all(header.as_bytes())
                        .and_then(|_| socket.write_all(&wire));
                }
                Err(code) => reject(&mut socket, code),
            }
        }
    }
}

fn read_request(
    socket: &mut TcpStream,
    bearer: &str,
    model: &str,
    strip_reasoning: bool,
) -> Result<Vec<u8>, u16> {
    let head = net::read_request_head(socket, MAX_HEADER).map_err(|_| 400u16)?;
    if head.method != "POST" || head.path != "/v1/chat/completions" {
        return Err(400);
    }
    let mut authorized = None;
    let mut length = None;
    for (name, value) in &head.headers {
        if name == "authorization" {
            if authorized.is_some() {
                return Err(400);
            }
            authorized = Some(sky::secutil::ct_eq(bearer.as_bytes(), value));
        } else if name == "content-length" {
            if length.is_some() || !value.iter().all(u8::is_ascii_digit) {
                return Err(400);
            }
            length = Some(
                std::str::from_utf8(value)
                    .ok()
                    .and_then(|s| s.parse::<usize>().ok())
                    .ok_or(400u16)?,
            );
        } else if name == "transfer-encoding" {
            return Err(400);
        }
    }
    if authorized != Some(true) {
        return Err(403);
    }
    let length = length
        .filter(|n| (1..=MAX_REQUEST).contains(n))
        .ok_or(400u16)?;
    let mut body = head.rest;
    if body.len() > length {
        return Err(400);
    }
    while body.len() < length {
        let mut buf = [0u8; 8192];
        let want = (length - body.len()).min(buf.len());
        let n = socket.read(&mut buf[..want]).map_err(|_| 400u16)?;
        if n == 0 {
            return Err(400);
        }
        body.extend_from_slice(&buf[..n]);
    }
    let text = std::str::from_utf8(&body).map_err(|_| 400u16)?;
    let request = json::parse_control(text).map_err(|_| 400u16)?;
    if request.get("model").and_then(JsonValue::as_str) != Some(model)
        || request.get("stream").and_then(JsonValue::as_bool) != Some(true)
    {
        return Err(400);
    }
    if strip_reasoning && request.get("reasoning_effort").and_then(JsonValue::as_str) == Some("none") {
        let JsonValue::Object(mut fields) = request else {
            return Err(400);
        };
        fields.retain(|(key, _)| key != "reasoning_effort");
        return Ok(json::stringify(&JsonValue::Object(fields)).into_bytes());
    }
    Ok(body)
}

fn reject(socket: &mut TcpStream, code: u16) {
    let headers = format!("HTTP/1.1 {code} Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    let _ = socket.write_all(headers.as_bytes());
}

fn forward(
    endpoint: &net::Url,
    key: &str,
    body: Vec<u8>,
    socket: &mut TcpStream,
    deadline: Instant,
) -> Result<(), ()> {
    let headers = vec![
        ("authorization".to_string(), format!("Bearer {key}")),
        ("content-type".to_string(), "application/json".to_string()),
        ("accept".to_string(), "text/event-stream".to_string()),
    ];
    let mut response = match net::exchange("POST", endpoint, &headers, &body, deadline) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("bridge forward exchange error: {} {:?}", e.detail, e.fault);
            let code = match e.fault {
                net::Fault::Timeout => 504,
                net::Fault::Connect => 503,
                net::Fault::Protocol => 502,
            };
            reject(socket, code);
            return Err(());
        }
    };
    if response.status != 200 {
        eprintln!("bridge forward upstream status {}", response.status);
        // Pass through only the statuses the worker can meaningfully
        // classify; everything else is provider-unavailable.
        let code = if matches!(response.status, 400 | 401 | 403 | 429) {
            response.status
        } else {
            502
        };
        reject(socket, code);
        return Err(());
    }
    socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n").map_err(|_| ())?;
    let mut received = 0usize;
    let mut matcher = sky::secutil::SecretMatcher::new(key.as_bytes());
    // Retain a suffix so an echoed upstream key cannot escape across chunk boundaries.
    let mut pending = Vec::new();
    loop {
        let chunk = match response.read_chunk() {
            Ok(Some(chunk)) => chunk,
            Ok(None) => break,
            Err(_) => return Err(()),
        };
        received += chunk.len();
        if received > MAX_RESPONSE {
            return Err(());
        }
        if !matcher.feed(&chunk) {
            return Err(());
        }
        pending.extend_from_slice(&chunk);
        let send = pending.len().saturating_sub(key.len() - 1);
        write_chunk(socket, &pending[..send])?;
        pending.drain(..send);
    }
    write_chunk(socket, &pending)?;
    socket.write_all(b"0\r\n\r\n").map_err(|_| ())
}

fn write_chunk(socket: &mut TcpStream, bytes: &[u8]) -> Result<(), ()> {
    if !bytes.is_empty() {
        socket
            .write_all(format!("{:x}\r\n", bytes.len()).as_bytes())
            .and_then(|_| socket.write_all(bytes))
            .and_then(|_| socket.write_all(b"\r\n"))
            .map_err(|_| ())?;
    }
    Ok(())
}
