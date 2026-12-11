// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use super::*;
pub(super) fn validate_request_input(
    model: &str,
    messages: &JsonValue,
    tools: &JsonValue,
    max_output_tokens: u64,
    reasoning_effort: Option<&str>,
    api_key: &str,
) -> Result<usize, String> {
    let body_size =
        calculate_request_body_size(model, messages, tools, max_output_tokens, reasoning_effort)?;
    if model.contains(api_key) {
        return Err(ERR_SECRET_LEAK.to_string());
    }
    if let Some(effort) = reasoning_effort {
        if effort.contains(api_key) {
            return Err(ERR_SECRET_LEAK.to_string());
        }
    }
    check_for_credential(messages, api_key)?;
    check_for_credential(tools, api_key)?;
    Ok(body_size)
}

pub(super) fn calculate_request_body_size(
    model: &str,
    messages: &JsonValue,
    tools: &JsonValue,
    max_output_tokens: u64,
    reasoning_effort: Option<&str>,
) -> Result<usize, String> {
    let mut total_entries = 0usize;

    // Check bounded values
    fn check_bounds_and_size(
        v: &JsonValue,
        depth: usize,
        total_entries: &mut usize,
    ) -> Result<usize, String> {
        if depth > 64 {
            return Err(ERR_INVALID_ARGUMENT.to_string());
        }
        *total_entries += 1;
        if *total_entries > 10_000 {
            return Err(ERR_INVALID_ARGUMENT.to_string());
        }

        match v {
            JsonValue::Null => Ok(4),
            JsonValue::Bool(b) => Ok(if *b { 4 } else { 5 }),
            JsonValue::Number(n) => {
                if n.len() > 1024 {
                    return Err(ERR_INVALID_ARGUMENT.to_string());
                }
                validate_json_number(n)?;
                Ok(n.len())
            }
            JsonValue::String(s) => {
                if s.len() > MAX_REQUEST_BODY_BYTES {
                    return Err(ERR_INVALID_ARGUMENT.to_string());
                }
                let esc = escaped_string_size(s)?;
                if esc > MAX_REQUEST_BODY_BYTES {
                    return Err(ERR_REQUEST_OVERSIZE.to_string());
                }
                Ok(esc)
            }
            JsonValue::Array(arr) => {
                let mut sz: usize = 2; // '[' and ']'
                for (i, elem) in arr.iter().enumerate() {
                    if i > 0 {
                        sz = sz
                            .checked_add(1)
                            .ok_or_else(|| ERR_REQUEST_OVERSIZE.to_string())?;
                        if sz > MAX_REQUEST_BODY_BYTES {
                            return Err(ERR_REQUEST_OVERSIZE.to_string());
                        }
                    }
                    let elem_sz = check_bounds_and_size(elem, depth + 1, total_entries)?;
                    sz = sz
                        .checked_add(elem_sz)
                        .ok_or_else(|| ERR_REQUEST_OVERSIZE.to_string())?;
                    if sz > MAX_REQUEST_BODY_BYTES {
                        return Err(ERR_REQUEST_OVERSIZE.to_string());
                    }
                }
                Ok(sz)
            }
            JsonValue::Object(map) => {
                let mut sz: usize = 2; // '{' and '}'
                for (i, (k, val)) in map.iter().enumerate() {
                    if k.len() > 1024 {
                        return Err(ERR_INVALID_ARGUMENT.to_string());
                    }
                    if i > 0 {
                        sz = sz
                            .checked_add(1)
                            .ok_or_else(|| ERR_REQUEST_OVERSIZE.to_string())?;
                        if sz > MAX_REQUEST_BODY_BYTES {
                            return Err(ERR_REQUEST_OVERSIZE.to_string());
                        }
                    }
                    let k_esc = escaped_string_size(k)?;
                    sz = sz
                        .checked_add(k_esc)
                        .ok_or_else(|| ERR_REQUEST_OVERSIZE.to_string())?;
                    if sz > MAX_REQUEST_BODY_BYTES {
                        return Err(ERR_REQUEST_OVERSIZE.to_string());
                    }
                    sz = sz
                        .checked_add(1)
                        .ok_or_else(|| ERR_REQUEST_OVERSIZE.to_string())?; // ':'
                    if sz > MAX_REQUEST_BODY_BYTES {
                        return Err(ERR_REQUEST_OVERSIZE.to_string());
                    }
                    let val_sz = check_bounds_and_size(val, depth + 1, total_entries)?;
                    sz = sz
                        .checked_add(val_sz)
                        .ok_or_else(|| ERR_REQUEST_OVERSIZE.to_string())?;
                    if sz > MAX_REQUEST_BODY_BYTES {
                        return Err(ERR_REQUEST_OVERSIZE.to_string());
                    }
                }
                Ok(sz)
            }
        }
    }

    let msgs_size = check_bounds_and_size(messages, 1, &mut total_entries)?;
    let tools_size = check_bounds_and_size(tools, 1, &mut total_entries)?;

    // Root object is sorted by key:
    // "max_tokens": <len(str(max_output_tokens))>
    // "messages": <msgs_size>
    // "model": "<escaped_model>"
    // "reasoning_effort": "<effort>" (optional)
    // "stream": true (4)
    // "stream_options": {"include_usage":true} (25 bytes)
    // "tools": <tools_size>

    let mut root_size: usize = 2; // '{' and '}'
    let mut field_count = 0;

    let mut add_field = |key: &str, val_size: usize| -> Result<(), String> {
        if field_count > 0 {
            root_size = root_size
                .checked_add(1)
                .ok_or_else(|| ERR_REQUEST_OVERSIZE.to_string())?;
            if root_size > MAX_REQUEST_BODY_BYTES {
                return Err(ERR_REQUEST_OVERSIZE.to_string());
            }
        }
        field_count += 1;
        let k_esc = escaped_string_size(key)?;
        root_size = root_size
            .checked_add(k_esc)
            .ok_or_else(|| ERR_REQUEST_OVERSIZE.to_string())?;
        if root_size > MAX_REQUEST_BODY_BYTES {
            return Err(ERR_REQUEST_OVERSIZE.to_string());
        }
        root_size = root_size
            .checked_add(1)
            .ok_or_else(|| ERR_REQUEST_OVERSIZE.to_string())?; // ':'
        if root_size > MAX_REQUEST_BODY_BYTES {
            return Err(ERR_REQUEST_OVERSIZE.to_string());
        }
        root_size = root_size
            .checked_add(val_size)
            .ok_or_else(|| ERR_REQUEST_OVERSIZE.to_string())?;
        if root_size > MAX_REQUEST_BODY_BYTES {
            return Err(ERR_REQUEST_OVERSIZE.to_string());
        }
        Ok(())
    };

    let max_tokens_str = max_output_tokens.to_string();
    add_field("max_tokens", max_tokens_str.len())?;
    add_field("messages", msgs_size)?;
    add_field("model", escaped_string_size(model)?)?;
    if let Some(effort) = reasoning_effort {
        add_field("reasoning_effort", escaped_string_size(effort)?)?;
    }
    add_field("stream", 4)?;
    // {"include_usage":true}
    let stream_options_size = 2 + escaped_string_size("include_usage")? + 1 + 4;
    add_field("stream_options", stream_options_size)?;
    add_field("tools", tools_size)?;

    if root_size > MAX_REQUEST_BODY_BYTES {
        return Err(ERR_REQUEST_OVERSIZE.to_string());
    }

    Ok(root_size)
}

pub(super) fn escaped_string_size(s: &str) -> Result<usize, String> {
    crate::json::escaped_len(s, usize::MAX).ok_or_else(|| ERR_REQUEST_OVERSIZE.to_string())
}

pub(super) fn validate_json_number(s: &str) -> Result<(), String> {
    let parsed = crate::json::parse(s).map_err(|_| ERR_INVALID_ARGUMENT.to_string())?;
    match parsed {
        JsonValue::Number(n) if n == s => Ok(()),
        _ => Err(ERR_INVALID_ARGUMENT.to_string()),
    }
}

pub(super) fn serialize_request(value: &JsonValue) -> String {
    let mut out = String::new();
    serialize_request_into(value, &mut out);
    out
}

use crate::json::{
    escape_str_into as escape_json_string_into, write_request as serialize_request_into,
};

// Serialize the chat-completions request body directly from borrowed inputs.
// serialize_request iterates object entries in insertion order, so this byte
// layout is identical to building a root JsonValue::Object with the fields
// inserted as model, messages, tools, stream, stream_options, max_tokens and
// optional reasoning_effort and serializing it with serialize_request. The
// messages and tools trees are serialized in place by reference instead of
// being deep-cloned into an intermediate object graph first.
pub(super) fn serialize_chat_body_into(
    out: &mut String,
    model: &str,
    messages: &JsonValue,
    tools: &JsonValue,
    max_output_tokens: u64,
    reasoning_effort: Option<&str>,
) {
    use std::fmt::Write;
    out.push('{');
    escape_json_string_into("model", out);
    out.push(':');
    escape_json_string_into(model, out);
    out.push(',');
    escape_json_string_into("messages", out);
    out.push(':');
    serialize_request_into(messages, out);
    out.push(',');
    escape_json_string_into("tools", out);
    out.push(':');
    serialize_request_into(tools, out);
    out.push(',');
    escape_json_string_into("stream", out);
    out.push(':');
    out.push_str("true");
    out.push(',');
    escape_json_string_into("stream_options", out);
    out.push(':');
    out.push('{');
    escape_json_string_into("include_usage", out);
    out.push(':');
    out.push_str("true");
    out.push('}');
    out.push(',');
    escape_json_string_into("max_tokens", out);
    out.push(':');
    let _ = write!(out, "{max_output_tokens}");
    if let Some(effort) = reasoning_effort {
        out.push(',');
        escape_json_string_into("reasoning_effort", out);
        out.push(':');
        escape_json_string_into(effort, out);
    }
    out.push('}');
}
