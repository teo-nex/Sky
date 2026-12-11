// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

//! Bounded diagnostic capture for worker processes.
use super::JOB_STDERR_CAPTURE_BYTES;
use crate::json::{JsonValue, parse_control as parse_json};
use std::{
    fs,
    io::{self, Read, Write},
    path::Path,
    thread,
};

/// Collects the secret values that must never appear in diagnostics.
pub fn redaction_secrets(key_env: &str) -> Vec<String> {
    let mut secrets = Vec::new();
    for name in [key_env, "SKY_EPHEMERAL_KEY", "SKY_WORKER_ROUTE_TOKEN"] {
        if name.is_empty() {
            continue;
        }
        if let Ok(secret) = std::env::var(name) {
            if !secret.is_empty() {
                secrets.push(secret);
            }
        }
    }
    secrets.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(&b)));
    secrets.dedup();
    secrets
}

/// Bounds and redacts one diagnostic string for a parent-facing receipt.
pub fn diagnostic_text(mut text: String, key_env: &str) -> String {
    for secret in redaction_secrets(key_env) {
        text = text.replace(&secret, "[redacted]");
    }
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(1200)
        .collect()
}

pub(super) struct RedactingWriter<W: Write> {
    inner: W,
    secrets: Vec<Vec<u8>>,
    pending: Vec<u8>,
    written: usize,
    max_output: usize,
    saturated: bool,
}

impl<W: Write> RedactingWriter<W> {
    pub(super) fn new(inner: W, secrets: Vec<Vec<u8>>, max_output: usize) -> Self {
        Self {
            inner,
            secrets,
            pending: Vec::new(),
            written: 0,
            max_output,
            saturated: max_output == 0,
        }
    }

    fn emit(&mut self, bytes: &[u8]) -> io::Result<()> {
        if self.saturated {
            return Ok(());
        }
        let available = self.max_output.saturating_sub(self.written);
        let count = available.min(bytes.len());
        if count > 0 {
            self.inner.write_all(&bytes[..count])?;
            self.written += count;
        }
        if self.written >= self.max_output {
            self.saturated = true;
        }
        Ok(())
    }

    fn earliest_secret(&self) -> Option<(usize, usize)> {
        let mut best: Option<(usize, usize)> = None;
        for secret in &self.secrets {
            if secret.is_empty() || secret.len() > self.pending.len() {
                continue;
            }
            let found = self
                .pending
                .windows(secret.len())
                .position(|window| window == secret.as_slice());
            if let Some(position) = found {
                let candidate = (position, secret.len());
                if best.is_none_or(|(old_position, old_len)| {
                    position < old_position || (position == old_position && secret.len() > old_len)
                }) {
                    best = Some(candidate);
                }
            }
        }
        best
    }

    fn suffix_secret_prefix_len(&self) -> usize {
        let max_secret = self.secrets.iter().map(Vec::len).max().unwrap_or(0);
        let upper = self.pending.len().min(max_secret.saturating_sub(1));
        (1..=upper)
            .rev()
            .find(|&length| {
                let suffix = &self.pending[self.pending.len() - length..];
                self.secrets
                    .iter()
                    .any(|secret| secret.len() > length && secret.starts_with(suffix))
            })
            .unwrap_or(0)
    }

    pub(super) fn append(&mut self, chunk: &[u8]) -> io::Result<()> {
        if self.saturated {
            return Ok(());
        }
        self.pending.extend_from_slice(chunk);
        loop {
            if self.saturated {
                return Ok(());
            }
            if let Some((position, length)) = self.earliest_secret() {
                if position > 0 {
                    let plain = self.pending[..position].to_vec();
                    self.emit(&plain)?;
                }
                if self.saturated {
                    return Ok(());
                }
                self.emit(b"[redacted]")?;
                if self.saturated {
                    return Ok(());
                }
                self.pending.drain(..position + length);
                continue;
            }
            let keep = self.suffix_secret_prefix_len();
            let emit_len = self.pending.len().saturating_sub(keep);
            if emit_len == 0 {
                return Ok(());
            }
            let plain = self.pending[..emit_len].to_vec();
            self.emit(&plain)?;
            self.pending.drain(..emit_len);
            return Ok(());
        }
    }

    pub(super) fn finish(mut self) -> io::Result<W> {
        if !self.saturated && !self.pending.is_empty() {
            let plain = std::mem::take(&mut self.pending);
            self.emit(&plain)?;
        }
        self.inner.flush()?;
        Ok(self.inner)
    }
}

pub(super) fn spawn_stderr_capture(
    mut input: impl Read + Send + 'static,
    output: fs::File,
    secrets: Vec<String>,
) -> thread::JoinHandle<io::Result<()>> {
    thread::spawn(move || {
        // Python beta/agent.py retains raw stderr. This port deliberately
        // improves on that behavior: exact key material redacted from terminal
        // diagnostics is also redacted before bytes reach job stderr.log. The
        // per-run bridge token is generated inside the child and is not knowable
        // here; an externally supplied SKY_WORKER_ROUTE_TOKEN is covered.
        let secrets: Vec<Vec<u8>> = secrets.into_iter().map(String::into_bytes).collect();
        let mut writer = RedactingWriter::new(output, secrets, JOB_STDERR_CAPTURE_BYTES);
        let mut buffer = [0u8; 8192];
        loop {
            match input.read(&mut buffer) {
                Ok(0) => break,
                Ok(count) => writer.append(&buffer[..count])?,
                Err(error) => return Err(error),
            }
        }
        writer.finish().map(|_| ())
    })
}

pub(super) fn join_stderr_capture(
    handle: thread::JoinHandle<io::Result<()>>,
) -> Result<(), String> {
    handle
        .join()
        .map_err(|_| "stderr capture thread failed".to_string())?
        .map_err(|error| format!("stderr capture failed: {error}"))
}

/// Reads the API-key environment variable name pinned by the installation.
pub fn installation_key_env(installation: &str) -> String {
    crate::contract::read_control_file(&Path::new(installation).join("config.json"))
        .ok()
        .and_then(|text| parse_json(&text).ok())
        .and_then(|config| {
            config
                .get("api_key_env")
                .and_then(JsonValue::as_str)
                .map(str::to_string)
        })
        .unwrap_or_default()
}
