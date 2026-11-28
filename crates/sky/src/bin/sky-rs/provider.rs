//! One authenticated loopback route per worker. Only this process holds the upstream key.

use std::net::{Ipv4Addr, TcpListener};
use std::path::PathBuf;
use std::time::Duration;

use reqwest::{Client, Url, header};
use sky::json::{self, JsonValue};
use subtle::ConstantTimeEq;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::runtime::{Builder, Runtime};
use tokio::time::timeout;

const MAX_HEADER: usize = 16 * 1024;
const MAX_REQUEST: usize = 512_000;
const MAX_RESPONSE: usize = 16 * 1024 * 1024;
const MAX_TURNS: usize = 32;
const TURN_TIMEOUT: Duration = Duration::from_secs(420);
const LOCAL_TIMEOUT: Duration = Duration::from_secs(10);

pub fn endpoint(base: &str) -> Result<Url, String> {
    let invalid = "Expected an HTTPS provider base URL without userinfo, query or fragment";
    if !base.starts_with("https://")
        || base.contains(['\\', '?', '#'])
        || base
            .bytes()
            .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
        || base[8..].split('/').next().unwrap_or("").contains('@')
    {
        return Err(invalid.into());
    }
    let url = Url::parse(&format!("{}/chat/completions", base.trim_end_matches('/')))
        .map_err(|_| invalid)?;
    if url.host_str().is_none() || !url.username().is_empty() || url.password().is_some() {
        return Err(invalid.into());
    }
    Ok(url)
}

pub struct Bridge {
    pub url: String,
    pub token: String,
    _runtime: Runtime,
}

impl Bridge {
    pub fn relay(root: PathBuf, model: &str) -> Result<Self, String> {
        Self::listen(
            None,
            None,
            Some(super::relay::Relay::new(root)?),
            model,
            Duration::from_secs(600),
        )
    }
    pub fn chatgpt(base: PathBuf, model: &str, seconds: u64) -> Result<Self, String> {
        Self::listen(None, Some(base), None, model, Duration::from_secs(seconds))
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
            Url::parse(&format!("http://127.0.0.1:{port}/v1/chat/completions"))
                .map_err(|_| "Invalid gateway URL")?
        } else {
            endpoint(base)?
        };
        let secret = std::env::var(key_env).map_err(|_| "Missing provider credential")?;
        if secret.is_empty() || secret.len() > 4096 || !secret.bytes().all(|b| b.is_ascii_graphic())
        {
            return Err("Invalid provider credential".into());
        }
        Self::listen(Some((upstream, secret)), None, None, model, TURN_TIMEOUT)
    }

    fn listen(
        remote: Option<(Url, String)>,
        session: Option<PathBuf>,
        relay: Option<super::relay::Relay>,
        model: &str,
        budget: Duration,
    ) -> Result<Self, String> {
        let mut bytes = [0; 32];
        getrandom::getrandom(&mut bytes).map_err(|_| "Cannot generate bridge credential")?;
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
        let runtime = Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .map_err(|_| "Cannot start provider runtime")?;
        let bearer = format!("Bearer {token}");
        let model = model.to_owned();
        let client = Client::builder()
            .https_only(!remote.as_ref().is_some_and(|(url, _)| {
                url.scheme() == "http" && url.host_str() == Some("127.0.0.1")
            }))
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(10))
            .timeout(budget)
            .build()
            .map_err(|_| "Cannot initialise TLS client")?;
        let listener = {
            let _entered = runtime.enter();
            tokio::net::TcpListener::from_std(listener).map_err(|_| "Cannot start worker route")?
        };
        runtime.spawn(async move {
            let mut turns = 0;
            let mut conversation = super::responses::Conversation::default();
            while let Ok((mut socket, _)) = listener.accept().await {
                let request = timeout(LOCAL_TIMEOUT, read_request(&mut socket, &bearer, &model)).await;
                let body = match request {
                    Ok(Ok(body)) if turns < MAX_TURNS => body,
                    Ok(Ok(_)) => { reject(&mut socket, 429).await; continue; }
                    Ok(Err(code)) => { reject(&mut socket, code).await; continue; }
                    Err(_) => continue,
                };
                turns += 1;
                // Once streaming starts, a failure must leave the message incomplete.
                // Never turn a truncated response into a successful zero-sized final chunk.
                if let Some((upstream,secret)) = &remote {
                    let _ = timeout(budget, forward(&client, upstream, secret, body, &mut socket)).await;
                } else {
                    let result = async {
                        if let Some(base) = &session {
                            conversation.turn(&client,base,&body).await.map(|v|(200,v))
                        } else if let Some(relay) = &relay {
                            relay.request(body).await
                        } else { Err(500) }
                    };
                    match timeout(budget,result).await {
                        Ok(Ok((status,wire))) => {
                            let header = format!("HTTP/1.1 {status} Response\r\nContent-Type: text/event-stream\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",wire.len());
                            let _ = timeout(LOCAL_TIMEOUT, async {
                                socket.write_all(header.as_bytes()).await?;
                                socket.write_all(&wire).await
                            }).await;
                        }
                        Ok(Err(code)) => reject(&mut socket,code).await,
                        Err(_) => reject(&mut socket,504).await,
                    }
                }
            }
        });
        Ok(Self {
            url: format!("http://127.0.0.1:{port}/v1"),
            token,
            _runtime: runtime,
        })
    }
}

async fn read_request(socket: &mut TcpStream, bearer: &str, model: &str) -> Result<Vec<u8>, u16> {
    let mut data = Vec::new();
    let mut buf = [0; 2048];
    let (offset, length) = loop {
        let n = socket.read(&mut buf).await.map_err(|_| 400u16)?;
        if n == 0 {
            return Err(400);
        }
        data.extend_from_slice(&buf[..n]);
        let mut slots = [httparse::EMPTY_HEADER; 32];
        let mut req = httparse::Request::new(&mut slots);
        let parsed = req.parse(&data).map_err(|_| 400u16)?;
        if let httparse::Status::Complete(end) = parsed {
            if end > MAX_HEADER
                || req.method != Some("POST")
                || req.path != Some("/v1/chat/completions")
            {
                return Err(400);
            }
            let mut authorized = None;
            let mut length = None;
            for h in req.headers.iter() {
                if h.name.eq_ignore_ascii_case("authorization") {
                    if authorized.is_some() {
                        return Err(400);
                    }
                    authorized = Some(bool::from(bearer.as_bytes().ct_eq(h.value)));
                } else if h.name.eq_ignore_ascii_case("content-length") {
                    if length.is_some() || !h.value.iter().all(u8::is_ascii_digit) {
                        return Err(400);
                    }
                    length = Some(
                        std::str::from_utf8(h.value)
                            .ok()
                            .and_then(|s| s.parse::<usize>().ok())
                            .ok_or(400u16)?,
                    );
                } else if h.name.eq_ignore_ascii_case("transfer-encoding") {
                    return Err(400);
                }
            }
            if authorized != Some(true) {
                return Err(403);
            }
            break (
                end,
                length
                    .filter(|n| (1..=MAX_REQUEST).contains(n))
                    .ok_or(400u16)?,
            );
        }
        if data.len() >= MAX_HEADER {
            return Err(400);
        }
    };
    let mut body = data.split_off(offset);
    if body.len() > length {
        return Err(400);
    }
    let filled = body.len();
    body.resize(length, 0);
    socket
        .read_exact(&mut body[filled..])
        .await
        .map_err(|_| 400u16)?;
    let text = std::str::from_utf8(&body).map_err(|_| 400u16)?;
    let request = json::parse_control(text).map_err(|_| 400u16)?;
    if request.get("model").and_then(JsonValue::as_str) != Some(model)
        || request.get("stream").and_then(JsonValue::as_bool) != Some(true)
    {
        return Err(400);
    }
    if request.get("reasoning_effort").and_then(JsonValue::as_str) == Some("none") {
        let JsonValue::Object(mut fields) = request else {
            return Err(400);
        };
        fields.retain(|(key, _)| key != "reasoning_effort");
        return Ok(json::stringify(&JsonValue::Object(fields)).into_bytes());
    }
    Ok(body)
}

async fn reject(socket: &mut TcpStream, code: u16) {
    let headers =
        format!("HTTP/1.1 {code} Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    let _ = timeout(LOCAL_TIMEOUT, socket.write_all(headers.as_bytes())).await;
}

async fn forward(
    client: &Client,
    endpoint: &Url,
    key: &str,
    body: Vec<u8>,
    socket: &mut TcpStream,
) -> Result<(), ()> {
    let response = client
        .post(endpoint.clone())
        .bearer_auth(key)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "text/event-stream")
        .body(body)
        .send()
        .await;
    let mut response = match response {
        Ok(r) if r.status().as_u16() == 200 => r,
        Ok(r) => {
            reject(socket, r.status().as_u16()).await;
            return Err(());
        }
        Err(_) => {
            reject(socket, 502).await;
            return Err(());
        }
    };
    if response
        .content_length()
        .is_some_and(|n| n > MAX_RESPONSE as u64)
    {
        reject(socket, 502).await;
        return Err(());
    }
    socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n").await.map_err(|_| ())?;
    let mut received = 0;
    // Retain a suffix so an echoed upstream key cannot escape across chunk boundaries.
    let mut pending = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| ())? {
        received += chunk.len();
        if received > MAX_RESPONSE {
            return Err(());
        }
        pending.extend_from_slice(&chunk);
        if pending
            .windows(key.len())
            .any(|window| window == key.as_bytes())
        {
            return Err(());
        }
        let send = pending.len().saturating_sub(key.len() - 1);
        write_chunk(socket, &pending[..send]).await?;
        pending.drain(..send);
    }
    write_chunk(socket, &pending).await?;
    socket.write_all(b"0\r\n\r\n").await.map_err(|_| ())
}

async fn write_chunk(socket: &mut TcpStream, bytes: &[u8]) -> Result<(), ()> {
    if !bytes.is_empty() {
        socket
            .write_all(format!("{:x}\r\n", bytes.len()).as_bytes())
            .await
            .map_err(|_| ())?;
        socket.write_all(bytes).await.map_err(|_| ())?;
        socket.write_all(b"\r\n").await.map_err(|_| ())?;
    }
    Ok(())
}
