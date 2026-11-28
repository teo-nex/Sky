//! The remote side of Sky stdio v1. No API credentials travel in these frames.
use super::util;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::io::{self, BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use tokio::sync::oneshot;

type Reply = Result<(u16, Vec<u8>), String>;
type Turn = (Vec<u8>, oneshot::Sender<Reply>);
pub struct Relay(mpsc::SyncSender<Turn>);

fn next(input: &mut impl BufRead, n: u64) -> Result<Value, String> {
    let mut data = Vec::new();
    input
        .take(32769)
        .read_until(b'\n', &mut data)
        .map_err(|_| "RPC read failed")?;
    if data.len() > 32768 || data.last() != Some(&b'\n') {
        return Err("Invalid relay framing".into());
    }
    let value: Value = serde_json::from_slice(&data).map_err(|_| "Invalid relay JSON")?;
    if value["v"] != 1 || value["n"] != n {
        return Err("Mismatched relay frame".into());
    }
    Ok(value)
}

fn turn(root: &Path, n: u64, raw: &[u8], input: &mut impl BufRead) -> Reply {
    let stem = root.join(format!("{n:04}"));
    let write = |suffix: &str, b: &[u8]| util::write_new(&stem.with_extension(suffix), b, 0o600);
    let hash = sky::sha256::hex(raw);
    write("request.json", raw)?;
    write("intent.json",json!({"n":n,"request_sha256":hash,"request_bytes":raw.len(),"retry":false,"credential_scope":"none_in_rpc"}).to_string().as_bytes())?;
    let request =
        json!({"v":1,"type":"request","n":n,"body_b64":STANDARD.encode(raw),"sha256":hash});
    {
        let mut out = io::stdout().lock();
        writeln!(out, "{request}")
            .and_then(|_| out.flush())
            .map_err(|_| "RPC write failed")?;
    }
    let headers = next(input, n)?;
    let status = headers["status"]
        .as_u64()
        .filter(|n| (200..=599).contains(n))
        .ok_or("Invalid relay status")? as u16;
    if headers["type"] != "headers"
        || headers.as_object().is_none_or(|v| v.len() != 5)
        || !headers["headers"].as_object().is_some_and(|m| {
            m.iter().all(|(k, v)| {
                matches!(
                    k.as_str(),
                    "content-type" | "x-request-id" | "x-omniroute-request-id"
                ) && v
                    .as_str()
                    .is_some_and(|s| s.len() <= 1024 && !s.chars().any(char::is_control))
            })
        })
    {
        return Err("Invalid relay headers".into());
    }
    let mut body = Vec::new();
    let mut seq = 0;
    loop {
        let frame = next(input, n)?;
        if frame["type"] == "end" {
            let digest = sky::sha256::hex(&body);
            if frame.as_object().is_none_or(|v| v.len() != 5)
                || frame["bytes"] != body.len()
                || frame["sha256"] != digest
            {
                return Err("Relay response digest mismatch".into());
            }
            write("sse", &body)?;
            write("receipt.json",json!({"n":n,"http_status":status,"response_bytes":body.len(),"response_sha256":digest,
                "chunks":seq,"rpc_complete":true,"authoritative_usage":false}).to_string().as_bytes())?;
            return Ok((status, body));
        }
        if frame["type"] != "chunk"
            || frame["seq"] != seq
            || frame.as_object().is_none_or(|v| v.len() != 5)
        {
            return Err("Invalid chunk sequence".into());
        }
        let chunk = STANDARD
            .decode(frame["data_b64"].as_str().ok_or("Missing chunk")?)
            .map_err(|_| "Invalid relay base64")?;
        if chunk.is_empty() || chunk.len() > 8192 || body.len() + chunk.len() > 16 * 1024 * 1024 {
            return Err("Relay size limit".into());
        }
        body.extend(chunk);
        seq += 1;
    }
}

impl Relay {
    pub fn new(root: PathBuf) -> Result<Self, String> {
        util::ensure_dir(&root, 0o700)?;
        let (tx, rx) = mpsc::sync_channel::<Turn>(1);
        std::thread::spawn(move || {
            let mut input = io::stdin().lock();
            for (index, (data, reply)) in rx.into_iter().enumerate().take(32) {
                let n = index as u64 + 1;
                let outcome = turn(&root, n, &data, &mut input);
                let failed = outcome.is_err();
                let _ = reply.send(outcome);
                if failed {
                    break;
                }
            }
        });
        Ok(Self(tx))
    }

    pub async fn request(&self, body: Vec<u8>) -> Result<(u16, Vec<u8>), u16> {
        if body.len() > 256_000 {
            return Err(413);
        }
        let (tx, rx) = oneshot::channel();
        self.0.try_send((body, tx)).map_err(|_| 502u16)?;
        rx.await.map_err(|_| 502u16)?.map_err(|_| 502)
    }
}
