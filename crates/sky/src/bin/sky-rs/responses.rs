//! Translate a completed OpenAI Responses turn, never a provisional tool call.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use sky::json::{self, JsonValue};

const MAX_WIRE: usize = 4 * 1024 * 1024;
const MAX_REPLY: usize = 256_000;
const NAMESPACE: &str = "sky";
const MAX_TRANSIENT_RETRIES: usize = 2;
const MIN_RETRY_HEADROOM: Duration = Duration::from_secs(5);

enum AttemptError {
    Transient(u16),
    Terminal(u16),
}

impl AttemptError {
    fn status(self) -> u16 {
        match self {
            Self::Transient(code) | Self::Terminal(code) => code,
        }
    }
}

fn is_transient_http_status(status: u16) -> bool {
    matches!(status, 502 | 503 | 504)
}

pub struct Conversation {
    reasoning: BTreeMap<String, Vec<JsonValue>>,
    retained: usize,
    cache_key: Option<String>,
}

impl Default for Conversation {
    fn default() -> Self {
        let mut bytes = [0u8; 16];
        let cache_key = sky::secutil::fill_random(&mut bytes)
            .ok()
            .map(|()| format!("sky-{}", &sky::sha256::hex(&bytes)[..32]));
        Self {
            reasoning: BTreeMap::new(),
            retained: 0,
            cache_key,
        }
    }
}

fn object(fields: Vec<(&str, JsonValue)>) -> JsonValue {
    JsonValue::Object(fields.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

fn set(object: &mut JsonValue, key: &str, value: JsonValue) {
    if let JsonValue::Object(fields) = object {
        if let Some((_, slot)) = fields.iter_mut().find(|(name, _)| name == key) {
            *slot = value;
        } else {
            fields.push((key.to_string(), value));
        }
    }
}

fn field<'a>(value: &'a JsonValue, key: &str) -> Result<&'a JsonValue, u16> {
    value.get(key).ok_or(400)
}

fn text_field<'a>(value: &'a JsonValue, key: &str) -> Result<&'a str, u16> {
    value.get(key).and_then(JsonValue::as_str).ok_or(400)
}

fn is_null_missing(value: &JsonValue, key: &str) -> bool {
    value.get(key).is_none_or(|v| matches!(v, JsonValue::Null))
}

impl Conversation {
    fn request(&self, worker: &JsonValue) -> Result<JsonValue, u16> {
        let mut input = Vec::new();
        for message in field(worker, "messages")?.as_array().ok_or(400u16)? {
            let role = text_field(message, "role")?;
            if role == "tool" {
                input.push(object(vec![
                    ("type", JsonValue::String("function_call_output".into())),
                    ("call_id", JsonValue::String(text_field(message, "tool_call_id")?.into())),
                    ("output", JsonValue::String(text_field(message, "content")?.into())),
                ]));
                continue;
            }
            if !matches!(role, "user" | "assistant" | "developer" | "system") {
                return Err(400);
            }
            let empty = Vec::new();
            let calls = message
                .get("tool_calls")
                .and_then(JsonValue::as_array)
                .unwrap_or(&empty);
            if let Some(items) = calls
                .first()
                .and_then(|v| v.get("id").and_then(JsonValue::as_str))
                .and_then(|id| self.reasoning.get(id))
            {
                input.extend(items.iter().cloned());
            }
            if let Some(content) = message
                .get("content")
                .and_then(JsonValue::as_str)
                .filter(|s| !s.is_empty())
            {
                input.push(object(vec![
                    (
                        "role",
                        JsonValue::String(if role == "system" { "developer" } else { role }.into()),
                    ),
                    ("content", JsonValue::String(content.into())),
                ]));
            }
            for call in calls {
                let function = field(call, "function")?;
                input.push(object(vec![
                    ("type", JsonValue::String("function_call".into())),
                    ("call_id", JsonValue::String(text_field(call, "id")?.into())),
                    ("namespace", JsonValue::String(NAMESPACE.into())),
                    ("name", JsonValue::String(text_field(function, "name")?.into())),
                    ("arguments", JsonValue::String(text_field(function, "arguments")?.into())),
                ]));
            }
        }
        let mut request = object(vec![
            ("model", JsonValue::String(text_field(worker, "model")?.into())),
            ("input", JsonValue::Array(input)),
            ("stream", JsonValue::Bool(true)),
            ("store", JsonValue::Bool(false)),
            (
                "include",
                JsonValue::Array(vec![JsonValue::String("reasoning.encrypted_content".into())]),
            ),
        ]);
        if let Some(cache_key) = &self.cache_key {
            set(
                &mut request,
                "prompt_cache_key",
                JsonValue::String(cache_key.clone()),
            );
        }
        if let Some(limit) = worker.get("max_tokens") {
            if limit.as_u64().filter(|n| *n > 0).is_none() {
                return Err(400);
            }
            set(&mut request, "max_output_tokens", limit.clone());
        }
        let mut tools = Vec::new();
        for tool in field(worker, "tools")?.as_array().ok_or(400u16)? {
            if tool.get("type").and_then(JsonValue::as_str) != Some("function") {
                return Err(400);
            }
            let function = field(tool, "function")?;
            let JsonValue::Object(rows) = function.clone() else {
                return Err(400);
            };
            let mut rows: Vec<(String, JsonValue)> = rows;
            rows.retain(|(key, _)| key != "type" && key != "strict");
            rows.push(("type".into(), JsonValue::String("function".into())));
            rows.push(("strict".into(), JsonValue::Bool(false)));
            tools.push(JsonValue::Object(rows));
        }
        if !tools.is_empty() {
            set(
                &mut request,
                "tools",
                JsonValue::Array(vec![object(vec![
                    ("type", JsonValue::String("namespace".into())),
                    ("name", JsonValue::String(NAMESPACE.into())),
                    (
                        "description",
                        JsonValue::String("Tools governed by the Sky task contract.".into()),
                    ),
                    ("tools", JsonValue::Array(tools)),
                ])]),
            );
        }
        if let Some(effort) = worker.get("reasoning_effort").and_then(JsonValue::as_str) {
            set(
                &mut request,
                "reasoning",
                object(vec![("effort", JsonValue::String(effort.into()))]),
            );
        }
        Ok(request)
    }

    fn completion(&mut self, result: &JsonValue, length: bool) -> Result<Vec<u8>, u16> {
        let mut content = String::new();
        let mut calls = Vec::new();
        let mut items = Vec::new();
        if !length {
            for item in field(result, "output")?.as_array().ok_or(502u16)? {
                match item.get("type").and_then(JsonValue::as_str) {
                    Some("reasoning") => {
                        if item.get("encrypted_content").is_some_and(|v| v.as_str().is_some()) {
                            items.push(item.clone());
                        }
                    }
                    Some("message") => {
                        for part in field(item, "content")?.as_array().ok_or(502u16)? {
                            match part.get("type").and_then(JsonValue::as_str) {
                                Some("refusal") => return Err(422),
                                Some("output_text") => {
                                    content.push_str(
                                        part.get("text").and_then(JsonValue::as_str).ok_or(502u16)?,
                                    );
                                }
                                _ => return Err(502),
                            }
                        }
                    }
                    Some("function_call") => {
                        if !is_null_missing(item, "namespace")
                            && item.get("namespace").and_then(JsonValue::as_str) != Some(NAMESPACE)
                        {
                            return Err(502);
                        }
                        let index = calls.len();
                        calls.push(object(vec![
                            ("index", JsonValue::Number(index.to_string())),
                            ("id", JsonValue::String(text_field(item, "call_id").map_err(|_| 502u16)?.into())),
                            ("type", JsonValue::String("function".into())),
                            (
                                "function",
                                object(vec![
                                    ("name", JsonValue::String(text_field(item, "name").map_err(|_| 502u16)?.into())),
                                    (
                                        "arguments",
                                        JsonValue::String(text_field(item, "arguments").map_err(|_| 502u16)?.into()),
                                    ),
                                ]),
                            ),
                        ]));
                    }
                    _ => return Err(502),
                }
            }
        }
        let finish = if length {
            "length"
        } else if calls.is_empty() {
            "stop"
        } else {
            "tool_calls"
        };
        let mut delta = object(vec![
            ("role", JsonValue::String("assistant".into())),
            ("content", JsonValue::String(content)),
        ]);
        if let Some(first) = calls.first() {
            if !items.is_empty() {
                let bytes = items.iter().map(|v| json::stringify(v).len()).sum::<usize>();
                if self.retained + bytes > MAX_WIRE {
                    return Err(502);
                }
                self.retained += bytes;
                let id = first
                    .get("id")
                    .and_then(JsonValue::as_str)
                    .ok_or(502u16)?
                    .to_owned();
                self.reasoning.insert(id, items);
            }
            set(&mut delta, "tool_calls", JsonValue::Array(calls));
        }
        let event = object(vec![(
            "choices",
            JsonValue::Array(vec![object(vec![
                ("index", JsonValue::Number("0".into())),
                ("delta", delta),
                ("finish_reason", JsonValue::String(finish.into())),
            ])]),
        )]);
        let mut wire = format!("data: {}\n\n", json::stringify(&event));
        if let Some(usage) = result.get("usage").filter(|v| v.as_object().is_some()) {
            let row = object(vec![
                ("choices", JsonValue::Array(vec![])),
                ("usage", usage.clone()),
            ]);
            wire.push_str(&format!("data: {}\n\n", json::stringify(&row)));
        }
        wire.push_str("data: [DONE]\n\n");
        if wire.len() > MAX_REPLY {
            return Err(502);
        }
        Ok(wire.into_bytes())
    }

    pub fn turn(
        &mut self,
        base: &Path,
        body: &[u8],
        deadline: Instant,
    ) -> Result<(u16, Vec<u8>), u16> {
        let worker: JsonValue = json::parse_control(std::str::from_utf8(body).map_err(|_| 400u16)?)
            .map_err(|_| 400u16)?;
        let request = self.request(&worker)?;
        let data = json::stringify(&request).into_bytes();
        if data.len() > MAX_WIRE {
            return Err(400);
        }
        let key = super::oauth::access_token_sync(base).map_err(|error| error.status)?;
        let url = super::net::parse_url("https://api.openai.com/v1/responses").map_err(|_| 500u16)?;
        for attempt in 0..=MAX_TRANSIENT_RETRIES {
            match self.turn_once(&url, &key, &data, deadline) {
                Ok(reply) => return Ok(reply),
                Err(AttemptError::Transient(status)) if attempt < MAX_TRANSIENT_RETRIES => {
                    let backoff = Duration::from_secs(1u64 << attempt);
                    if deadline.saturating_duration_since(Instant::now())
                        <= backoff + MIN_RETRY_HEADROOM
                    {
                        return Err(status);
                    }
                    std::thread::sleep(backoff);
                }
                Err(error) => return Err(error.status()),
            }
        }
        Err(503)
    }

    fn turn_once(
        &mut self,
        url: &super::net::Url,
        key: &str,
        data: &[u8],
        deadline: Instant,
    ) -> Result<(u16, Vec<u8>), AttemptError> {
        let headers = vec![
            ("authorization".to_string(), format!("Bearer {key}")),
            ("content-type".to_string(), "application/json".to_string()),
            ("accept".to_string(), "text/event-stream".to_string()),
        ];
        let mut response = super::net::exchange("POST", url, &headers, data, deadline)
            .map_err(|e| match e.fault {
                super::net::Fault::Timeout => AttemptError::Transient(504),
                super::net::Fault::Connect => AttemptError::Transient(503),
                super::net::Fault::Protocol => AttemptError::Transient(502),
            })?;
        if response.status != 200 {
            return Err(if is_transient_http_status(response.status) {
                AttemptError::Transient(response.status)
            } else {
                AttemptError::Terminal(response.status)
            });
        }
        let mut total = 0usize;
        let mut line = Vec::new();
        let mut event = Vec::new();
        while let Some(chunk) = response.read_chunk().map_err(|e| {
            let status = super::net::classify(&e).status();
            if is_transient_http_status(status) {
                AttemptError::Transient(status)
            } else {
                AttemptError::Terminal(status)
            }
        })? {
            total += chunk.len();
            if total > MAX_WIRE {
                return Err(AttemptError::Terminal(502));
            }
            let mut offset = 0usize;
            loop {
                let newline = chunk[offset..].iter().position(|b| *b == b'\n');
                let Some(pos) = newline else {
                    line.extend_from_slice(&chunk[offset..]);
                    break;
                };
                line.extend_from_slice(&chunk[offset..offset + pos]);
                offset += pos + 1;
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                if let Some(data) = line.strip_prefix(b"data:") {
                    event.extend_from_slice(data);
                    event.push(b'\n');
                } else if line.is_empty() && !event.is_empty() {
                    let msg: JsonValue = json::parse_control(
                        std::str::from_utf8(&event).map_err(|_| AttemptError::Terminal(502))?,
                    )
                    .map_err(|_| AttemptError::Terminal(502))?;
                    event.clear();
                    let result = msg.get("response").cloned().unwrap_or(JsonValue::Null);
                    let length = match msg.get("type").and_then(JsonValue::as_str) {
                        Some("response.completed")
                            if result.get("status").and_then(JsonValue::as_str) == Some("completed") =>
                        {
                            false
                        }
                        Some("response.incomplete")
                            if result
                                .get("incomplete_details")
                                .and_then(|v| v.get("reason"))
                                .and_then(JsonValue::as_str)
                                == Some("max_output_tokens") =>
                        {
                            true
                        }
                        Some(
                            "error"
                            | "response.failed"
                            | "response.cancelled"
                            | "response.incomplete"
                            | "response.completed",
                        ) => {
                            let code = result
                                .get("error")
                                .and_then(|v| v.get("code"))
                                .and_then(JsonValue::as_str)
                                .or_else(|| {
                                    msg.get("error")
                                        .and_then(|v| v.get("code"))
                                        .and_then(JsonValue::as_str)
                                })
                                .or_else(|| msg.get("code").and_then(JsonValue::as_str));
                            return Err(AttemptError::Terminal(match code {
                                Some("subscription_sharing_usage_limit_exceeded") => 429,
                                Some("subscription_sharing_usage_unavailable") => 403,
                                _ => 502,
                            }));
                        }
                        _ => {
                            line.clear();
                            continue;
                        }
                    };
                    let out = self.completion(&result, length).map_err(AttemptError::Terminal)?;
                    if !sky::secutil::SecretMatcher::new(key.as_bytes()).feed(&out) {
                        return Err(AttemptError::Terminal(502));
                    }
                    return Ok((200, out));
                }
                line.clear();
            }
        }
        Err(AttemptError::Transient(502))
    }
}

#[cfg(test)]
mod audit_request_tests {
    use super::*;
    #[test]
    fn chatgpt_preserves_output_budget_and_rejects_invalid_limits() {
        let mut req = json::parse_control(r#"{"model":"test","tools":[],"messages":[{"role":"user","content":"hello"}]}"#).unwrap();
        let adapter = Conversation::default();
        assert!(adapter.request(&req).unwrap().get("max_output_tokens").is_none());
        for limit in [1, 12000] {
            set(&mut req, "max_tokens", super::super::util::n(limit));
            let out = adapter.request(&req).unwrap();
            assert_eq!(out.get("max_output_tokens").unwrap().as_u64(), Some(limit));
        }
        set(&mut req, "max_tokens", super::super::util::n(0));
        assert_eq!(adapter.request(&req).unwrap_err(), 400);
    }
}
