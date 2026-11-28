//! Translate a completed OpenAI Responses turn, never a provisional tool call.

use std::collections::BTreeMap;
use std::path::Path;

use reqwest::Client;
use serde_json::{Value, json};

const MAX_WIRE: usize = 4 * 1024 * 1024;
const MAX_REPLY: usize = 256_000;
const NAMESPACE: &str = "sky";

#[derive(Default)]
pub struct Conversation {
    reasoning: BTreeMap<String, Vec<Value>>,
    retained: usize,
}

fn text<'a>(value: &'a Value, key: &str) -> Result<&'a str, u16> {
    value[key].as_str().ok_or(400)
}

impl Conversation {
    fn request(&self, worker: &Value) -> Result<Value, u16> {
        let mut input = Vec::new();
        for message in worker["messages"].as_array().ok_or(400u16)? {
            let role = text(message, "role")?;
            if role == "tool" {
                input.push(
                    json!({"type":"function_call_output","call_id":text(message,"tool_call_id")?,
                    "output":text(message,"content")?}),
                );
                continue;
            }
            if !matches!(role, "user" | "assistant" | "developer" | "system") {
                return Err(400);
            }
            let calls = message["tool_calls"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            if let Some(items) = calls
                .first()
                .and_then(|v| v["id"].as_str())
                .and_then(|id| self.reasoning.get(id))
            {
                input.extend(items.iter().cloned());
            }
            if let Some(content) = message["content"].as_str().filter(|s| !s.is_empty()) {
                input.push(json!({"role":if role == "system" { "developer" } else { role }, "content":content}));
            }
            for call in calls {
                input.push(json!({"type":"function_call","call_id":text(call,"id")?, "namespace":NAMESPACE,
                    "name":text(&call["function"],"name")?, "arguments":text(&call["function"],"arguments")?}));
            }
        }
        let mut request = json!({"model":text(worker,"model")?,"input":input,"stream":true,"store":false,
            "include":["reasoning.encrypted_content"]});
        if let Some(limit) = worker
            .get("max_tokens")
            .or_else(|| worker.get("max_completion_tokens"))
        {
            request["max_output_tokens"] = json!(
                limit
                    .as_u64()
                    .filter(|v| *v > 0 && *v <= 12000)
                    .ok_or(400u16)?
            );
        }
        let mut tools = Vec::new();
        for tool in worker["tools"].as_array().ok_or(400u16)? {
            if tool["type"] != "function" {
                return Err(400);
            }
            let mut function = tool["function"].as_object().ok_or(400u16)?.clone();
            function.insert("type".into(), json!("function"));
            function.insert("strict".into(), json!(false));
            tools.push(function);
        }
        if !tools.is_empty() {
            request["tools"] = json!([{"type":"namespace","name":NAMESPACE,
                "description":"Tools governed by the Sky task contract.","tools":tools}]);
        }
        if let Some(effort) = worker["reasoning_effort"].as_str() {
            request["reasoning"] = json!({"effort":effort});
        }
        Ok(request)
    }

    fn completion(&mut self, result: &Value, length: bool) -> Result<Vec<u8>, u16> {
        let mut content = String::new();
        let mut calls = Vec::new();
        let mut items = Vec::new();
        if !length {
            for item in result["output"].as_array().ok_or(502u16)? {
                match item["type"].as_str() {
                    Some("reasoning") => {
                        if item["encrypted_content"].is_string() {
                            items.push(item.clone());
                        }
                    }
                    Some("message") => {
                        for part in item["content"].as_array().ok_or(502u16)? {
                            match part["type"].as_str() {
                                Some("refusal") => return Err(422),
                                Some("output_text") => {
                                    content.push_str(part["text"].as_str().ok_or(502u16)?)
                                }
                                _ => return Err(502),
                            }
                        }
                    }
                    Some("function_call") => {
                        if !item["namespace"].is_null() && item["namespace"] != NAMESPACE {
                            return Err(502);
                        }
                        calls.push(json!({"index":calls.len(),"id":text(item,"call_id")?,"type":"function",
                            "function":{"name":text(item,"name")?,"arguments":text(item,"arguments")?}}));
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
        let mut delta = json!({"role":"assistant","content":content});
        if let Some(first) = calls.first() {
            if !items.is_empty() {
                let bytes = serde_json::to_vec(&items).map_err(|_| 502u16)?.len();
                if self.retained + bytes > MAX_WIRE {
                    return Err(502);
                }
                self.retained += bytes;
                self.reasoning.insert(text(first, "id")?.to_owned(), items);
            }
            delta["tool_calls"] = json!(calls);
        }
        let event = json!({"choices":[{"index":0,"delta":delta,"finish_reason":finish}]});
        let mut wire = format!("data: {event}\n\n");
        if result["usage"].is_object() {
            let usage = json!({"choices":[],"usage":result["usage"]});
            wire.push_str(&format!("data: {usage}\n\n"));
        }
        wire.push_str("data: [DONE]\n\n");
        if wire.len() > MAX_REPLY {
            return Err(502);
        }
        Ok(wire.into_bytes())
    }

    pub async fn turn(&mut self, http: &Client, base: &Path, body: &[u8]) -> Result<Vec<u8>, u16> {
        let worker: Value = serde_json::from_slice(body).map_err(|_| 400u16)?;
        let data = serde_json::to_vec(&self.request(&worker)?).map_err(|_| 400u16)?;
        if data.len() > MAX_WIRE {
            return Err(400);
        }
        let key = super::oauth::access_token(base).await.map_err(|_| 401u16)?;
        let mut response = http
            .post("https://api.openai.com/v1/responses")
            .bearer_auth(&key)
            .header("Content-Type", "application/json")
            .header("Accept", "text/event-stream")
            .body(data)
            .send()
            .await
            .map_err(|_| 502u16)?;
        if !response.status().is_success() {
            return Err(response.status().as_u16());
        }
        let mut total = 0;
        let mut line = Vec::new();
        let mut event = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| 502u16)? {
            total += chunk.len();
            if total > MAX_WIRE {
                return Err(502);
            }
            for &b in &chunk {
                if b != b'\n' {
                    line.push(b);
                    continue;
                }
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                if let Some(data) = line.strip_prefix(b"data:") {
                    event.extend_from_slice(data);
                    event.push(b'\n');
                } else if line.is_empty() && !event.is_empty() {
                    let msg: Value = serde_json::from_slice(&event).map_err(|_| 502u16)?;
                    event.clear();
                    let result = &msg["response"];
                    let length = match msg["type"].as_str() {
                        Some("response.completed") if result["status"] == "completed" => false,
                        Some("response.incomplete")
                            if result["incomplete_details"]["reason"] == "max_output_tokens" =>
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
                            return Err(
                                match result["error"]["code"]
                                    .as_str()
                                    .or(msg["error"]["code"].as_str())
                                {
                                    Some("subscription_sharing_usage_limit_exceeded") => 429,
                                    Some("subscription_sharing_usage_unavailable") => 403,
                                    _ => 502,
                                },
                            );
                        }
                        _ => {
                            line.clear();
                            continue;
                        }
                    };
                    let out = self.completion(result, length)?;
                    if out.windows(key.len()).any(|w| w == key.as_bytes()) {
                        return Err(502);
                    }
                    return Ok(out);
                }
                line.clear();
            }
        }
        Err(502)
    }
}
