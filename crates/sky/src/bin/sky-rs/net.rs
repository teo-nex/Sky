//! Blocking HTTP/1.1 client over rustls plus strict loopback server parsing.
//!
//! The launcher talks to exactly two kinds of endpoints: public HTTPS APIs
//! (OpenAI, operator-configured providers) and loopback plain-HTTP services
//! (the worker bridge itself, an operator's local gateway). No proxies, no
//! redirects, no retries: every behavior is visible in this file.

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Url {
    pub https: bool,
    pub host: String,
    pub port: u16,
    /// Path plus query, always starting with '/'.
    pub path: String,
}

fn valid_host(host: &str) -> bool {
    // DNS names, IPv4 literals and bracketed IPv6 literals. Rejects userinfo
    // and control characters by construction because callers split on them.
    !host.is_empty()
        && host.len() <= 253
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-_[]:".contains(&b))
}

pub fn parse_url(text: &str) -> Result<Url, String> {
    let invalid = || "expected an http(s) URL without userinfo or fragment".to_string();
    if text.len() > 2048 || text.bytes().any(|b| b.is_ascii_control() || b == b' ') {
        return Err(invalid());
    }
    let (https, rest) = if let Some(rest) = text.strip_prefix("https://") {
        (true, rest)
    } else if let Some(rest) = text.strip_prefix("http://") {
        (false, rest)
    } else {
        return Err(invalid());
    };
    if rest.contains(['\\', '#']) {
        return Err(invalid());
    }
    let (authority, path) = match rest.find('/') {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, "/"),
    };
    // '?' introduces the query string and is only meaningful inside the path
    // component we forward; in the authority it means a malformed URL.
    if authority.is_empty() || authority.contains(['@', '?']) {
        return Err(invalid());
    }
    let (host, port) = if let Some(bracketed) = authority.strip_prefix('[') {
        let end = bracketed.find(']').ok_or_else(invalid)?;
        let host = &bracketed[..end];
        let tail = &bracketed[end + 1..];
        let port = match tail.strip_prefix(':') {
            Some(p) => p
                .parse::<u16>()
                .ok()
                .filter(|p| *p != 0)
                .ok_or_else(invalid)?,
            None if tail.is_empty() => {
                if https {
                    443
                } else {
                    80
                }
            }
            None => return Err(invalid()),
        };
        (host.to_string(), port)
    } else {
        match authority.rsplit_once(':') {
            Some((host, p)) if !host.is_empty() => {
                let port = p
                    .parse::<u16>()
                    .ok()
                    .filter(|p| *p != 0)
                    .ok_or_else(invalid)?;
                (host.to_string(), port)
            }
            _ => (authority.to_string(), if https { 443 } else { 80 }),
        }
    };
    if !valid_host(&host) || (https && port == 0) {
        return Err(invalid());
    }
    Ok(Url {
        https,
        host,
        port,
        path: path.to_string(),
    })
}

impl Url {
    /// Loopback recognition matches the Python custom-provider string-level
    /// rule: only literal 127.0.0.1, localhost, or ::1 upstreams may use plain
    /// HTTP. Resolution of localhost is system-dependent, exactly as in Python.
    pub fn is_loopback(&self) -> bool {
        self.host == "127.0.0.1"
            || self.host == "localhost"
            || self.host == "::1"
            || self.host == "[::1]"
    }

    /// Host header authority form: IPv6 literals bracketed, port present only
    /// when it is not the scheme default (RFC 7230 section 5.4).
    pub fn authority(&self) -> String {
        let host = if self.host.contains(':') && !self.host.starts_with('[') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        let default = if self.https { 443 } else { 80 };
        if self.port == default {
            host
        } else {
            format!("{host}:{}", self.port)
        }
    }
}

pub enum Transport {
    Plain {
        socket: TcpStream,
        deadline: Instant,
    },
    Tls(Box<StreamOwned<ClientConnection, Transport>>),
}

fn time_left(deadline: Instant) -> std::io::Result<Duration> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        Err(std::io::ErrorKind::TimedOut.into())
    } else {
        Ok(remaining)
    }
}

impl Transport {
    fn set_deadline(&mut self, end: Instant) {
        match self {
            Transport::Plain { deadline, .. } => *deadline = end,
            Transport::Tls(tls) => tls.sock.set_deadline(end),
        }
    }
}

impl Read for Transport {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Transport::Plain { socket, deadline } => {
                socket.set_read_timeout(Some(time_left(*deadline)?))?;
                socket.read(buf)
            }
            Transport::Tls(tls) => tls.read(buf),
        }
    }
}

impl Write for Transport {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Transport::Plain { socket, deadline } => {
                socket.set_write_timeout(Some(time_left(*deadline)?))?;
                socket.write(buf)
            }
            Transport::Tls(tls) => tls.write(buf),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Transport::Plain { socket, .. } => socket.flush(),
            Transport::Tls(tls) => tls.flush(),
        }
    }
}

/// Python parity note: ssl.create_default_context() trusts the system CA
/// store. We merge the bundled webpki roots with PEM roots from the standard
/// system bundle locations (Linux/macOS file stores). Unparseable or absent
/// system bundles never fail the client; the webpki baseline always remains.
fn system_root_paths() -> &'static [&'static str] {
    &[
        "/etc/ssl/certs/ca-certificates.crt",
        "/etc/pki/tls/certs/ca-bundle.crt",
        "/etc/ssl/ca-bundle.pem",
        "/etc/ssl/cert.pem",
        "/usr/local/share/certs/ca-root-nss.crt",
    ]
}

fn load_system_roots(store: &mut RootCertStore) {
    use std::io::BufRead;
    for path in system_root_paths() {
        let Ok(file) = std::fs::File::open(path) else {
            continue;
        };
        let mut reader = std::io::BufReader::new(file);
        let mut line = String::new();
        let mut pem: Vec<String> = Vec::new();
        let mut inside = false;
        loop {
            line.clear();
            let Ok(n) = reader.read_line(&mut line) else {
                break;
            };
            if n == 0 {
                break;
            }
            let trimmed = line.trim_end();
            if trimmed == "-----BEGIN CERTIFICATE-----" {
                inside = true;
                pem.clear();
            } else if trimmed == "-----END CERTIFICATE-----" && inside {
                let joined = pem.concat();
                if let Ok(der) = sky::b64::decode_standard(&joined) {
                    let _ = store.add(rustls::pki_types::CertificateDer::from(der));
                }
                inside = false;
            } else if inside {
                pem.push(trimmed.to_string());
            }
        }
    }
}

fn tls_config() -> Result<Arc<ClientConfig>, String> {
    static CACHED: std::sync::OnceLock<Result<Arc<ClientConfig>, String>> =
        std::sync::OnceLock::new();
    CACHED
        .get_or_init(|| {
            let mut roots = RootCertStore::empty();
            roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
            load_system_roots(&mut roots);
            let provider = rustls::crypto::ring::default_provider();
            let config = ClientConfig::builder_with_provider(provider.into())
                .with_safe_default_protocol_versions()
                .map_err(|_| "no safe TLS protocol versions".to_string())?
                .with_root_certificates(roots)
                .with_no_client_auth();
            let mut config = config;
            config.alpn_protocols = vec![b"http/1.1".to_vec()];
            Ok(Arc::new(config))
        })
        .clone()
}

struct ProxySpec {
    https: bool,
    host: String,
    port: u16,
    auth: Option<String>,
}

fn proxy_env(name_upper: &str) -> Option<String> {
    // CVE-2016-1000110 parity with Python urllib: the uppercase HTTP_PROXY is
    // ignored in CGI-like processes where it can be attacker-controlled; the
    // lowercase spelling is still honored. HTTPS_PROXY has no such history in
    // urllib but applying the same guard is conservative and harmless.
    let cgi = std::env::var_os("REQUEST_METHOD").is_some();
    if !cgi {
        if let Ok(value) = std::env::var(name_upper) {
            if !value.is_empty() {
                return Some(value);
            }
        }
    }
    std::env::var(name_upper.to_lowercase())
        .ok()
        .filter(|v| !v.is_empty())
}

fn no_proxy_bypass(url: &Url, exclusions: &str) -> bool {
    let host = url.host.trim_matches(['[', ']']).to_ascii_lowercase();
    exclusions.split(',').any(|entry| {
        let entry = entry.trim().trim_start_matches('.').to_ascii_lowercase();
        if entry == "*" {
            return true;
        }
        let (name, port) = if let Some(ipv6) = entry.strip_prefix('[') {
            let Some((name, suffix)) = ipv6.split_once(']') else {
                return false;
            };
            if suffix.is_empty() {
                (name, None)
            } else if let Some(value) = suffix.strip_prefix(':') {
                (name, Some(value))
            } else {
                return false;
            }
        } else if entry.matches(':').count() == 1 {
            let (name, port) = entry.split_once(':').unwrap();
            (name, Some(port))
        } else {
            (entry.as_str(), None)
        };
        if name.is_empty() || port.is_some_and(|p| p.parse::<u16>().ok() != Some(url.port)) {
            return false;
        }
        host == name || host.ends_with(&format!(".{name}"))
    })
}

/// Python urllib parity: build_opener honors the ambient proxy environment.
/// Deliberate secure divergence: loopback destinations are never proxied —
/// loopback is local by definition and worker bridges must be immune to
/// ambient proxy configuration.
fn proxy_for(url: &Url) -> Result<Option<ProxySpec>, String> {
    if !url.https
        || url.is_loopback()
        || proxy_env("NO_PROXY").is_some_and(|entries| no_proxy_bypass(url, &entries))
    {
        return Ok(None);
    }
    proxy_env("HTTPS_PROXY")
        .as_deref()
        .map(parse_proxy)
        .transpose()
}

fn percent_decode(text: &str, form_encoding: bool) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'%' => {
                if index + 2 >= bytes.len() {
                    return Err("truncated percent escape".into());
                }
                let hex = |b: u8| -> Result<u8, String> {
                    match b {
                        b'0'..=b'9' => Ok(b - b'0'),
                        b'a'..=b'f' => Ok(b - b'a' + 10),
                        b'A'..=b'F' => Ok(b - b'A' + 10),
                        _ => Err("invalid percent escape".into()),
                    }
                };
                out.push((hex(bytes[index + 1])? << 4) | hex(bytes[index + 2])?);
                index += 3;
            }
            b'+' if form_encoding => {
                out.push(b' ');
                index += 1;
            }
            b => {
                out.push(b);
                index += 1;
            }
        }
    }
    Ok(out)
}

fn parse_proxy(raw: &str) -> Result<ProxySpec, String> {
    let (scheme, address) = raw.split_once("://").unwrap_or(("http", raw));
    if !matches!(scheme, "http" | "https")
        || address.contains(['?', '#', '\\'])
        || address.trim_end_matches('/').contains('/')
        || address.bytes().any(|b| b.is_ascii_control() || b == b' ')
    {
        return Err("Invalid HTTP proxy configuration".into());
    }
    let authority = address.trim_end_matches('/');
    let (auth, hostport) = match authority.rsplit_once('@') {
        Some((auth, hostport)) => {
            let (user, password) = auth.split_once(':').unwrap_or((auth, ""));
            let mut plain = percent_decode(user, false)?;
            if plain.contains(&b':') {
                return Err("Invalid HTTP proxy user name".into());
            }
            plain.push(b':');
            plain.extend(percent_decode(password, false)?);
            (Some(sky::b64::encode_standard(&plain)), hostport)
        }
        None => (None, authority),
    };
    let parsed = parse_url(&format!("{scheme}://{hostport}"))?;
    Ok(ProxySpec {
        https: parsed.https,
        host: parsed.host,
        port: parsed.port,
        auth,
    })
}

fn io_failure(error: std::io::Error, operation: &str) -> String {
    if matches!(
        error.kind(),
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
    ) {
        format!("{operation} timed out")
    } else {
        format!("{operation} failed")
    }
}

fn resolve_before(
    host: &str,
    port: u16,
    deadline: Instant,
) -> Result<Vec<std::net::SocketAddr>, String> {
    use std::net::{IpAddr, SocketAddr};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc::{RecvTimeoutError, sync_channel};
    // The system resolver has no portable cancellation interface. Bound both the
    // caller's wait and the number of lookups that can outlive their caller.
    static RESOLVING: AtomicUsize = AtomicUsize::new(0);
    let host = host.trim_matches(['[', ']']);
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(vec![SocketAddr::new(ip, port)]);
    }
    time_left(deadline).map_err(|e| io_failure(e, "DNS lookup"))?;
    let mut active = RESOLVING.load(Ordering::Acquire);
    loop {
        if active >= 16 {
            return Err("DNS resolver is busy".into());
        }
        match RESOLVING.compare_exchange_weak(
            active,
            active + 1,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => break,
            Err(actual) => active = actual,
        }
    }
    let (tx, rx) = sync_channel(1);
    let host = host.to_owned();
    if std::thread::Builder::new()
        .name("sky-dns".into())
        .spawn(move || {
            let result = (host.as_str(), port)
                .to_socket_addrs()
                .map(|addresses| addresses.collect());
            RESOLVING.fetch_sub(1, Ordering::AcqRel);
            let _ = tx.send(result);
        })
        .is_err()
    {
        RESOLVING.fetch_sub(1, Ordering::AcqRel);
        return Err("cannot start DNS resolver".into());
    }
    rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .map_err(|e| match e {
            RecvTimeoutError::Timeout => "DNS lookup timed out",
            RecvTimeoutError::Disconnected => "cannot resolve host",
        })?
        .map_err(|_| "cannot resolve host".into())
}

fn tcp_connect(host: &str, port: u16, deadline: Instant) -> Result<TcpStream, String> {
    let mut last_err = None;
    for address in resolve_before(host, port, deadline)? {
        let remaining = time_left(deadline).map_err(|e| io_failure(e, "connect"))?;
        match TcpStream::connect_timeout(&address, remaining) {
            Ok(stream) => return Ok(stream),
            Err(e) => last_err = Some(e),
        }
    }
    Err(last_err
        .map(|e| io_failure(e, "connect"))
        .unwrap_or_else(|| "cannot connect".into()))
}

/// Establishes a CONNECT tunnel through the proxy to the target authority.
/// Only an exact 200 status is accepted, matching Python http.client tunnel
/// semantics; the response head is capped at 8 KiB.
fn connect_tunnel(stream: &mut Transport, url: &Url, proxy: &ProxySpec) -> Result<(), String> {
    let authority = format!(
        "{}:{}",
        if url.host.contains(':') && !url.host.starts_with('[') {
            format!("[{}]", url.host)
        } else {
            url.host.clone()
        },
        url.port
    );
    let mut head = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n");
    if let Some(auth) = &proxy.auth {
        head.push_str(&format!("Proxy-Authorization: Basic {auth}\r\n"));
    }
    head.push_str("\r\n");
    stream
        .write_all(head.as_bytes())
        .and_then(|_| stream.flush())
        .map_err(|e| io_failure(e, "CONNECT request"))?;
    let mut buf = Vec::with_capacity(1024);
    let mut byte = [0u8; 1];
    while !buf.ends_with(b"\r\n\r\n") {
        if buf.len() >= 8192 {
            return Err("oversized CONNECT response".into());
        }
        match stream.read(&mut byte) {
            Ok(0) => return Err("proxy closed CONNECT".into()),
            Ok(_) => buf.push(byte[0]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(io_failure(e, "CONNECT response")),
        }
    }
    let head_text =
        std::str::from_utf8(&buf).map_err(|_| "invalid CONNECT response".to_string())?;
    let status = head_text
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok());
    if status != Some(200) {
        return Err("proxy CONNECT refused".into());
    }
    Ok(())
}

/// Connects to `url`, performing the TLS handshake when required. Plain HTTP
/// is only valid for loopback destinations; callers must enforce that rule
/// before asking for a non-TLS transport.
pub fn connect(url: &Url, deadline: Instant) -> Result<Transport, String> {
    connect_via(url, deadline, proxy_for(url)?.as_ref())
}

fn connect_via(
    url: &Url,
    deadline: Instant,
    proxy: Option<&ProxySpec>,
) -> Result<Transport, String> {
    let (host, port) = match proxy {
        Some(p) => (p.host.as_str(), p.port),
        None => (url.host.as_str(), url.port),
    };
    let socket = tcp_connect(host, port, deadline)?;
    let _ = socket.set_nodelay(true);
    let mut stream = Transport::Plain { socket, deadline };
    if let Some(p) = proxy {
        if p.https {
            stream = tls_transport(stream, &p.host)?;
        }
        connect_tunnel(&mut stream, url, p)?;
    }
    if url.https {
        tls_transport(stream, &url.host)
    } else {
        Ok(stream)
    }
}

fn tls_transport(stream: Transport, host: &str) -> Result<Transport, String> {
    let name = ServerName::try_from(host.to_string())
        .map_err(|_| "invalid TLS server name".to_string())?;
    let conn = ClientConnection::new(tls_config()?, name)
        .map_err(|_| "cannot initialise TLS".to_string())?;
    let mut tls = StreamOwned::new(conn, stream);
    // Drive the handshake to completion eagerly so connect errors surface here.
    while tls.conn.is_handshaking() {
        tls.conn
            .complete_io(&mut tls.sock)
            .map_err(|e| io_failure(e, "TLS handshake"))?;
    }
    Ok(Transport::Tls(Box::new(tls)))
}

/// Writes an HTTP/1.1 request head and body. Connection reuse is deliberately
/// not implemented yet: every request ends the connection.
pub fn write_request(
    stream: &mut Transport,
    method: &str,
    url: &Url,
    headers: &[(String, String)],
    body: &[u8],
) -> Result<(), String> {
    let mut head = format!(
        "{} {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nAccept-Encoding: gzip, identity\r\nContent-Length: {}\r\n",
        method,
        url.path,
        url.authority(),
        body.len()
    );
    for (name, value) in headers {
        if !name.bytes().all(|b| b.is_ascii_graphic() && b != b':')
            || value.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0)
        {
            return Err("invalid request header".into());
        }
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    stream
        .write_all(head.as_bytes())
        .and_then(|_| stream.write_all(body))
        .and_then(|_| stream.flush())
        .map_err(|e| io_failure(e, "send request"))
}

// The HTTP framing decoder separately limits the encoded body size. Limit
// the expanded bytes as they are written and drain them on each network read.
struct DecodedBytes {
    pending: Vec<u8>,
    remaining: usize,
}

impl Write for DecodedBytes {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        if data.len() > self.remaining {
            return Err(std::io::Error::other("decoded response exceeds size limit"));
        }
        self.pending.extend_from_slice(data);
        self.remaining -= data.len();
        Ok(data.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub struct Response {
    pub status: u16,
    decoder: sky::http_body::Decoder,
    stream: Transport,
    deadline: Instant,
    /// Body bytes that arrived in the same segment as the headers.
    prefetched: Vec<u8>,
    /// Non-200 response: headers valid, body inaccessible through the decoder.
    error_status: bool,
    gzip: Option<flate2::write::MultiGzDecoder<DecodedBytes>>,
}

impl Response {
    pub fn codex_turn_state(&self) -> Option<&str> {
        self.decoder.codex_turn_state()
    }

    /// Feeds the decoder until the status line is known or the stream fails.
    fn await_headers(&mut self) -> Result<(), String> {
        let mut buf = [0u8; 8192];
        while self.decoder.status().is_none() {
            self.stream.set_deadline(self.deadline);
            let n = self.stream.read(&mut buf).map_err(|error| {
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                ) {
                    "response timed out".to_string()
                } else {
                    "cannot read response".to_string()
                }
            })?;
            if n == 0 {
                return Err("truncated response headers".into());
            }
            if Instant::now() >= self.deadline {
                return Err("response timed out".into());
            }
            match self.decoder.push(&buf[..n]) {
                Ok(out) => self.prefetched.extend_from_slice(&out),
                // HTTP_STATUS_ERROR means the status line, headers and framing
                // all validated; the decoder only refuses non-200 bodies. That
                // is a complete, usable response for status-driven callers.
                Err(e)
                    if e == sky::http_body::HTTP_STATUS_ERROR
                        && self.decoder.status().is_some() =>
                {
                    self.error_status = true;
                    return Ok(());
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// Reads some body bytes, returning `None` at end of body. Bytes are
    /// delivered incrementally so SSE streams reach the worker in real time.
    pub fn read_chunk(&mut self) -> Result<Option<Vec<u8>>, String> {
        if self.gzip.is_none() {
            return self.read_framed_chunk();
        }
        loop {
            let input = self.read_framed_chunk()?;
            let decoder = self.gzip.as_mut().expect("active gzip decoder");
            let Some(bytes) = input else {
                decoder
                    .try_finish()
                    .map_err(|_| "invalid or truncated gzip response")?;
                let output = std::mem::take(&mut decoder.get_mut().pending);
                self.gzip = None;
                return Ok((!output.is_empty()).then_some(output));
            };
            decoder
                .write_all(&bytes)
                .map_err(|_| "invalid or oversized gzip response")?;
            if !decoder.get_ref().pending.is_empty() {
                return Ok(Some(std::mem::take(&mut decoder.get_mut().pending)));
            }
        }
    }

    fn read_framed_chunk(&mut self) -> Result<Option<Vec<u8>>, String> {
        if self.decoder.status().is_none() && !self.error_status {
            self.await_headers()?;
        }
        if self.error_status {
            return Ok(None);
        }
        if !self.prefetched.is_empty() {
            return Ok(Some(std::mem::take(&mut self.prefetched)));
        }
        let mut buf = [0u8; 8192];
        loop {
            if self.decoder.is_complete() {
                return Ok(None);
            }
            self.stream.set_deadline(self.deadline);
            if Instant::now() >= self.deadline {
                return Err("response timed out".into());
            }
            let n = match self.stream.read(&mut buf) {
                Ok(n) => n,
                Err(e)
                    if e.kind() == std::io::ErrorKind::WouldBlock
                        || e.kind() == std::io::ErrorKind::TimedOut =>
                {
                    return Err("response timed out".into());
                }
                Err(_) => return Err("cannot read response".into()),
            };
            if n == 0 {
                self.decoder
                    .finish()
                    .map_err(|e| format!("truncated response: {e}"))?;
                return Ok(None);
            }
            let out = self.decoder.push(&buf[..n])?;
            if !out.is_empty() || self.decoder.is_complete() {
                return Ok(Some(out));
            }
        }
    }

    pub fn read_to_end(&mut self, limit: usize) -> Result<Vec<u8>, String> {
        let mut body = Vec::new();
        while let Some(chunk) = self.read_chunk()? {
            if body.len() + chunk.len() > limit {
                return Err("response exceeds size limit".into());
            }
            body.extend_from_slice(&chunk);
        }
        Ok(body)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    Timeout,
    Connect,
    Protocol,
}

#[derive(Debug)]
pub struct NetError {
    pub fault: Fault,
    pub detail: String,
}

impl NetError {
    pub fn status(&self) -> u16 {
        match self.fault {
            Fault::Timeout => 504,
            Fault::Connect => 503,
            Fault::Protocol => 502,
        }
    }
    pub fn timeout(detail: impl Into<String>) -> Self {
        NetError {
            fault: Fault::Timeout,
            detail: detail.into(),
        }
    }
    pub fn connect(detail: impl Into<String>) -> Self {
        NetError {
            fault: Fault::Connect,
            detail: detail.into(),
        }
    }
    pub fn protocol(detail: impl Into<String>) -> Self {
        NetError {
            fault: Fault::Protocol,
            detail: detail.into(),
        }
    }
}

/// One blocking request. `deadline` bounds the whole exchange including the
/// connect, handshake and the final body byte.
pub fn exchange(
    method: &str,
    url: &Url,
    headers: &[(String, String)],
    body: &[u8],
    deadline: Instant,
) -> Result<Response, NetError> {
    exchange_with_limit(
        method,
        url,
        headers,
        body,
        deadline,
        sky::http_body::MAX_BODY_BYTES,
    )
}

pub fn exchange_with_limit(
    method: &str,
    url: &Url,
    headers: &[(String, String)],
    body: &[u8],
    deadline: Instant,
    body_limit: usize,
) -> Result<Response, NetError> {
    let transport = connect_for_request(url, deadline)?;
    exchange_connected(transport, method, url, headers, body, deadline, body_limit)
}

// This stage never writes the upstream HTTP request, even through a CONNECT proxy.
pub(super) fn connect_for_request(url: &Url, deadline: Instant) -> Result<Transport, NetError> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(NetError::timeout("request budget exhausted"));
    }
    connect(url, deadline.min(Instant::now() + Duration::from_secs(10))).map_err(|e| {
        if e.contains("timed out") {
            NetError::timeout(e)
        } else {
            NetError::connect(e)
        }
    })
}

pub(super) fn exchange_connected(
    mut transport: Transport,
    method: &str,
    url: &Url,
    headers: &[(String, String)],
    body: &[u8],
    deadline: Instant,
    body_limit: usize,
) -> Result<Response, NetError> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(NetError::timeout("request budget exhausted"));
    }
    transport.set_deadline(deadline);
    write_request(&mut transport, method, url, headers, body).map_err(|e| classify(&e))?;
    let mut response = Response {
        status: 0,
        decoder: sky::http_body::Decoder::with_gzip_limit(body_limit),
        stream: transport,
        deadline,
        prefetched: Vec::new(),
        error_status: false,
        gzip: None,
    };
    response.await_headers().map_err(|e| classify(&e))?;
    if response.decoder.gzip_encoded() {
        response.gzip = Some(flate2::write::MultiGzDecoder::new(DecodedBytes {
            pending: Vec::new(),
            remaining: body_limit,
        }));
    }
    response.status = response
        .decoder
        .status()
        .ok_or_else(|| NetError::protocol("missing response status"))?;
    Ok(response)
}

pub(super) fn classify(error: &str) -> NetError {
    if error.contains("timed out") || error.contains("deadline") || error.contains("budget") {
        NetError::timeout(error.to_string())
    } else {
        NetError::protocol(error.to_string())
    }
}

// ---------------------------------------------------------------------------
// Loopback server side
// ---------------------------------------------------------------------------

pub struct RequestHead {
    pub method: String,
    pub path: String,
    /// Header names lowercased, values raw bytes (token-visible ASCII only).
    pub headers: Vec<(String, Vec<u8>)>,
    /// Bytes already read past the head.
    pub rest: Vec<u8>,
}

fn valid_header_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

/// Parses a strict HTTP/1.x request head. This server only talks to the Sky
/// worker, so anything unusual is a rejection, not a compatibility problem.
pub fn parse_request_head(data: &[u8]) -> Result<Option<RequestHead>, String> {
    let Some(end) = find_subsequence(data, b"\r\n\r\n").map(|i| i + 4) else {
        return Ok(None);
    };
    let head =
        std::str::from_utf8(&data[..end]).map_err(|_| "non-ASCII request head".to_string())?;
    let mut lines = head.split("\r\n");
    let request_line = lines.next().ok_or("missing request line")?;
    let mut parts = request_line.split(' ');
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("");
    let version = parts.next().unwrap_or("");
    if parts.next().is_some()
        || !method.bytes().all(|b| b.is_ascii_uppercase())
        || !path.starts_with('/')
        || path.bytes().any(|b| b.is_ascii_control() || b == b' ')
        || !matches!(version, "HTTP/1.0" | "HTTP/1.1")
    {
        return Err("malformed request line".into());
    }
    let mut headers = Vec::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let (name, value) = line.split_once(':').ok_or("malformed header line")?;
        if !valid_header_name(name) {
            return Err("malformed header name".into());
        }
        let value = value.strip_prefix(' ').unwrap_or(value);
        if value.bytes().any(|b| (b < 0x20 && b != b'\t') || b == 0x7f) {
            return Err("malformed header value".into());
        }
        if headers.len() >= 32 {
            return Err("too many headers".into());
        }
        headers.push((name.to_ascii_lowercase(), value.as_bytes().to_vec()));
    }
    Ok(Some(RequestHead {
        method: method.to_string(),
        path: path.to_string(),
        headers,
        rest: data[end..].to_vec(),
    }))
}

pub fn find_subsequence(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// Reads a request head from a loopback stream with a hard byte cap.
pub fn read_request_head(stream: &mut TcpStream, cap: usize) -> Result<RequestHead, String> {
    let mut data = Vec::new();
    let mut buf = [0u8; 2048];
    loop {
        if let Some(head) = parse_request_head(&data)? {
            return Ok(head);
        }
        if data.len() >= cap {
            return Err("request head too large".into());
        }
        let n = stream
            .read(&mut buf)
            .map_err(|_| "cannot read request".to_string())?;
        if n == 0 {
            return Err("truncated request head".into());
        }
        data.extend_from_slice(&buf[..n]);
    }
}

/// Percent-decodes query parameters using application/x-www-form-urlencoded
/// rules, rejecting malformed pairs and duplicates.
pub fn query_fields(query: &str, max: usize) -> Result<Vec<(String, String)>, String> {
    let unescape = |text: &str| {
        String::from_utf8(percent_decode(text, true)?)
            .map_err(|_| String::from("invalid UTF-8 in query"))
    };
    let mut fields: Vec<(String, String)> = Vec::new();
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        let name = unescape(name)?;
        if fields.len() >= max || fields.iter().any(|(seen, _)| seen == &name) {
            return Err("duplicate or excess query fields".into());
        }
        fields.push((name, unescape(value)?));
    }
    Ok(fields)
}

/// Form-encodes pairs for application/x-www-form-urlencoded bodies.
pub fn form_encode(fields: &[(String, String)]) -> Vec<u8> {
    fn escape(text: &str) -> String {
        let mut out = String::new();
        for byte in text.bytes() {
            if byte.is_ascii_alphanumeric() || b"*-._".contains(&byte) {
                out.push(byte as char);
            } else if byte == b' ' {
                out.push('+');
            } else {
                out.push_str(&format!("%{byte:02X}"));
            }
        }
        out
    }
    fields
        .iter()
        .map(|(name, value)| format!("{}={}", escape(name), escape(value)))
        .collect::<Vec<_>>()
        .join("&")
        .into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_url_accepts_expected_shapes() {
        let url = parse_url("https://api.openai.com/v1/chat/completions").unwrap();
        assert!(url.https && url.host == "api.openai.com" && url.port == 443);
        assert_eq!(url.path, "/v1/chat/completions");
        let local = parse_url("http://127.0.0.1:20128/v1").unwrap();
        assert!(!local.https && local.port == 20128 && local.is_loopback());
        assert!(!parse_url("https://example.com").unwrap().is_loopback());
        let v6 = parse_url("http://[::1]:8080/x").unwrap();
        assert_eq!(v6.port, 8080);
    }

    #[test]
    fn parse_url_rejects_abuse() {
        for bad in [
            "https://user@host/path",
            "https://user:pw@host/path",
            "ftp://host/path",
            "https://host:0/path",
            "https://host:99999/path",
            "https://ho st/path",
            "https://host/path#frag",
            "https://host/with\\backslash",
            "https:///empty-host",
            "https://host:abc/path",
        ] {
            assert!(parse_url(bad).is_err(), "{bad} should fail");
        }
    }

    #[test]
    fn request_head_strictness() {
        let good = b"POST /v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 4\r\n\r\nbody";
        let head = parse_request_head(good).unwrap().unwrap();
        assert_eq!(head.method, "POST");
        assert_eq!(head.path, "/v1/chat/completions");
        assert_eq!(head.rest, b"body");
        assert!(parse_request_head(b"POST x HTTP/1.1\r\n\r\n").is_err());
        assert!(parse_request_head(b"POST / x\r\n\r\n").is_err());
        assert!(parse_request_head(b"POST / HTTP/1.1\r\nBad Header: x\r\n\r\n").is_err());
        assert!(parse_request_head(b"POST / HTTP/1.1\r\nNoColon\r\n\r\n").is_err());
        assert!(parse_request_head(b"POST / HTTP/1.1\r\nEvil: a\x01b\r\n\r\n").is_err());
        assert!(
            parse_request_head(b"POST / HTTP/1.1\r\nA: b\r\n")
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn query_fields_decode() {
        let fields = query_fields("code=abc%20def&state=x%2By", 20).unwrap();
        assert_eq!(
            fields,
            vec![
                ("code".to_string(), "abc def".to_string()),
                ("state".to_string(), "x+y".to_string()),
            ]
        );
        assert!(query_fields("a=1&a=2", 20).is_err());
        assert!(query_fields("a=%zz", 20).is_err());
        assert!(query_fields("a=%4", 20).is_err());
    }

    #[test]
    fn form_encoding_roundtrip() {
        let encoded = form_encode(&[
            ("grant_type".to_string(), "authorization_code".to_string()),
            (
                "redirect_uri".to_string(),
                "http://127.0.0.1:5000/auth callback".to_string(),
            ),
        ]);
        let text = String::from_utf8(encoded).unwrap();
        assert!(text.contains("grant_type=authorization_code"));
        assert!(text.contains("redirect_uri=http%3A%2F%2F127.0.0.1%3A5000%2Fauth+callback"));
    }
}

#[cfg(test)]
mod exchange_tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;

    #[test]
    fn expired_budget_stops_name_lookup_and_socket_io() {
        let expired = Instant::now();
        assert_eq!(
            resolve_before("localhost", 443, expired).unwrap_err(),
            "DNS lookup timed out"
        );
        assert_eq!(
            tcp_connect("127.0.0.1", 443, expired).unwrap_err(),
            "connect timed out"
        );
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let socket = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let mut transport = Transport::Plain {
            socket,
            deadline: expired,
        };
        assert_eq!(
            transport.write(b"x").unwrap_err().kind(),
            std::io::ErrorKind::TimedOut
        );
        assert_eq!(
            transport.read(&mut [0u8]).unwrap_err().kind(),
            std::io::ErrorKind::TimedOut
        );
    }

    #[test]
    fn proxy_exclusions_respect_host_suffix_and_port() {
        let url = parse_url("https://a.example.test:8443/path").unwrap();
        assert!(no_proxy_bypass(&url, "elsewhere:443, .example.test:8443"));
        assert!(!no_proxy_bypass(&url, ".example.test:443"));
        assert!(no_proxy_bypass(&url, "example.test"));
        assert!(!no_proxy_bypass(&url, "ample.test"));
        let ip = parse_url("https://[::1]:8443").unwrap();
        assert!(no_proxy_bypass(&ip, "[::1]:8443"));
        assert!(!no_proxy_bypass(&ip, "[::1]:443"));
    }

    #[test]
    fn proxy_basic_auth_uses_decoded_url_bytes() {
        let p = parse_proxy("http://user%2Btest:pass%40word%3A+@localhost:3128").unwrap();
        assert_eq!(
            p.auth.unwrap(),
            sky::b64::encode_standard(b"user+test:pass@word:+")
        );
        assert!(parse_proxy("http://user:bad%4@localhost").is_err());
    }

    #[test]
    fn exchange_posts_and_reads_content_length_response() {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut input = BufReader::new(stream.try_clone().unwrap());
            let mut length = None;
            let mut first = String::new();
            loop {
                let mut line = String::new();
                if input.read_line(&mut line).unwrap() == 0 {
                    panic!("eof before headers");
                }
                if first.is_empty() {
                    first = line.trim().to_string();
                }
                if line == "\r\n" {
                    break;
                }
                if let Some((k, v)) = line.split_once(':') {
                    if k.eq_ignore_ascii_case("content-length") {
                        length = Some(v.trim().parse::<usize>().unwrap());
                    }
                }
            }
            assert!(first.starts_with("POST /v1/chat/completions"), "{first}");
            let mut body = vec![0; length.unwrap()];
            input.read_exact(&mut body).unwrap();
            assert_eq!(body, br#"{"stream":true}"#);
            let sse = b"data: {}\n\ndata: [DONE]\n\n";
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", sse.len()).unwrap();
            stream.write_all(sse).unwrap();
        });
        let url = parse_url(&format!("http://127.0.0.1:{port}/v1/chat/completions")).unwrap();
        let headers = vec![("content-type".to_string(), "application/json".to_string())];
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut response =
            exchange("POST", &url, &headers, br#"{"stream":true}"#, deadline).unwrap();
        assert_eq!(response.status, 200);
        let body = response.read_to_end(1 << 20).unwrap();
        assert_eq!(body, b"data: {}\n\ndata: [DONE]\n\n");
        server.join().unwrap();
    }
    #[test]
    fn tls_exchange_against_real_host_when_enabled() {
        if std::env::var("SKY_TEST_TLS").is_err() {
            return;
        }
        let url = parse_url("https://api.openai.com/v1/models").unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut response = exchange("GET", &url, &[], &[], deadline).expect("tls exchange");
        // Unauthenticated: expect a 401 with a small JSON body, proving the
        // handshake, request serialization and response decoding all work.
        assert_eq!(response.status, 401);
        // Non-200 bodies are not decoded: status classification is what
        // callers need, matching the worker-side decoder contract.
        let body = response.read_to_end(1 << 16).unwrap();
        assert!(body.is_empty());
    }
}

#[cfg(test)]
mod audit_transport_tests {
    use super::*;
    use std::{net::TcpListener, thread};

    #[test]
    fn http_proxy_uses_standard_connect_and_preserves_tunnel_data() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let peer = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let expected = b"CONNECT fixture.test:443 HTTP/1.1\r\nHost: fixture.test:443\r\n\r\n";
            let mut received = vec![0; expected.len()];
            socket.read_exact(&mut received).unwrap();
            assert_eq!(received, expected);
            socket
                .write_all(b"HTTP/1.1 200 Connection established\r\n\r\nok")
                .unwrap();
        });
        let mut stream = Transport::Plain {
            socket: TcpStream::connect(addr).unwrap(),
            deadline: Instant::now() + Duration::from_secs(3),
        };
        connect_tunnel(
            &mut stream,
            &parse_url("https://fixture.test").unwrap(),
            &parse_proxy("http://localhost").unwrap(),
        )
        .unwrap();
        let mut data = [0; 2];
        stream.read_exact(&mut data).unwrap();
        assert_eq!(&data, b"ok");
        peer.join().unwrap();
    }

    #[test]
    fn https_proxy_uses_tls_before_tunnelling() {
        assert_eq!(parse_proxy("https://localhost").unwrap().port, 443);
        assert_eq!(parse_proxy("http://localhost").unwrap().port, 80);
        assert!(parse_proxy("socks5://example.test").is_err());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let proxy = parse_proxy(&format!("https://{}", listener.local_addr().unwrap())).unwrap();
        let peer = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut record = [0u8; 3];
            socket.read_exact(&mut record).unwrap();
            assert_eq!(&record[..2], &[0x16, 0x03]);
        });
        assert!(
            connect_via(
                &parse_url("https://fixture.test").unwrap(),
                Instant::now() + Duration::from_secs(3),
                Some(&proxy)
            )
            .is_err()
        );
        peer.join().unwrap();
    }

    #[test]
    fn negotiates_gzip_and_limits_decoded_bytes() {
        use flate2::{Compression, write::GzEncoder};
        let payload = b"data: fragment\n\n".repeat(256);
        let mut gzip = GzEncoder::new(Vec::new(), Compression::default());
        gzip.write_all(&payload).unwrap();
        let encoded = gzip.finish().unwrap();
        for (limit, trim, succeeds) in [
            (payload.len(), 0, true),
            (512, 0, false),
            (payload.len(), 3, false),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = parse_url(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
            let bytes = encoded[..encoded.len() - trim].to_vec();
            let peer =
                thread::spawn(move || {
                    let (mut socket, _) = listener.accept().unwrap();
                    let request = read_request_head(&mut socket, 8192).unwrap();
                    assert!(request.headers.iter().any(
                        |(name, value)| name == "accept-encoding" && value == b"gzip, identity"
                    ));
                    write!(
                        socket,
                        "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\n\r\n",
                        bytes.len()
                    )
                    .unwrap();
                    for chunk in bytes.chunks(7) {
                        if socket.write_all(chunk).is_err() {
                            break;
                        }
                    }
                });
            let deadline = Instant::now() + Duration::from_secs(3);
            let mut response = exchange_with_limit("GET", &url, &[], &[], deadline, limit).unwrap();
            let decoded = response.read_to_end(payload.len());
            if succeeds {
                assert_eq!(decoded.unwrap(), payload);
            } else {
                assert!(decoded.is_err());
            }
            peer.join().unwrap();
        }
    }

    #[test]
    fn distinguishes_header_and_body_timeout_from_invalid_response() {
        for (wire, code) in [
            ("", 504),
            ("HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\n", 504),
            ("invalid\r\n\r\n", 502),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = parse_url(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
            let peer = thread::spawn(move || {
                let (mut socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                read_request_head(&mut socket, 8192).unwrap();
                socket.write_all(wire.as_bytes()).unwrap();
                if code == 504 {
                    thread::sleep(Duration::from_millis(220));
                }
            });
            let deadline = Instant::now() + Duration::from_millis(120);
            let error = match exchange("GET", &url, &[], &[], deadline) {
                Ok(mut response) => classify(&response.read_to_end(40).unwrap_err()),
                Err(error) => error,
            };
            assert_eq!(error.status(), code);
            peer.join().unwrap();
        }
    }
}
