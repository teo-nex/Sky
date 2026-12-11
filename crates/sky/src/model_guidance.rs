// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

pub const INVALID_ARGUMENTS: &str = "INVALID_ARGUMENTS";
pub const NO_DATA: &str = "NO_DATA";

pub fn dispatch(id: &str, args: &crate::json::JsonValue) -> crate::json::JsonValue {
    let id_bytes = id.as_bytes();
    if id_bytes.is_empty() || id_bytes.len() > 256 {
        return crate::tool_protocol::error_response(None, INVALID_ARGUMENTS);
    }
    let scalar_count = id.chars().count();
    if scalar_count == 0 || scalar_count > 64 {
        return crate::tool_protocol::error_response(None, INVALID_ARGUMENTS);
    }

    let obj = match args.as_object() {
        Some(map) => map,
        None => return crate::tool_protocol::error_response(Some(id), INVALID_ARGUMENTS),
    };

    if obj.len() != 1 && obj.len() != 2 {
        return crate::tool_protocol::error_response(Some(id), INVALID_ARGUMENTS);
    }

    let mut action_val: Option<&crate::json::JsonValue> = None;
    let mut second_key: Option<&str> = None;
    let mut second_val: Option<&crate::json::JsonValue> = None;

    for (k, v) in obj {
        if k == "action" {
            if action_val.is_some() {
                return crate::tool_protocol::error_response(Some(id), INVALID_ARGUMENTS);
            }
            action_val = Some(v);
        } else {
            if second_key.is_some() {
                return crate::tool_protocol::error_response(Some(id), INVALID_ARGUMENTS);
            }
            second_key = Some(k.as_str());
            second_val = Some(v);
        }
    }

    let action_str = match action_val {
        Some(crate::json::JsonValue::String(s)) => s.as_str(),
        _ => return crate::tool_protocol::error_response(Some(id), INVALID_ARGUMENTS),
    };

    if action_str.is_empty() || action_str.len() > 6 {
        return crate::tool_protocol::error_response(Some(id), INVALID_ARGUMENTS);
    }

    match action_str {
        "skills" => {
            if obj.len() != 1 || second_key.is_some() {
                return crate::tool_protocol::error_response(Some(id), INVALID_ARGUMENTS);
            }
            let families = vec![
                crate::json::JsonValue::String("feature".to_string()),
                crate::json::JsonValue::String("debug".to_string()),
                crate::json::JsonValue::String("data".to_string()),
                crate::json::JsonValue::String("api".to_string()),
                crate::json::JsonValue::String("state".to_string()),
                crate::json::JsonValue::String("compatibility".to_string()),
            ];
            let fields = vec![
                (
                    "source".to_string(),
                    crate::json::JsonValue::String("bundled".to_string()),
                ),
                ("advisory".to_string(), crate::json::JsonValue::Bool(true)),
                (
                    "skills".to_string(),
                    crate::json::JsonValue::Array(families),
                ),
            ];
            crate::tool_protocol::ok_response(id, fields)
        }
        "skill" => {
            if obj.len() != 2 || second_key != Some("family") {
                return crate::tool_protocol::error_response(Some(id), INVALID_ARGUMENTS);
            }
            let family_str = match second_val {
                Some(crate::json::JsonValue::String(s)) => s.as_str(),
                _ => return crate::tool_protocol::error_response(Some(id), INVALID_ARGUMENTS),
            };
            if family_str.is_empty() || family_str.len() > 32 {
                return crate::tool_protocol::error_response(Some(id), INVALID_ARGUMENTS);
            }

            let text = match family_str {
                "feature" => {
                    "Scoped acceptance procedure: read file via code_read and record sha256. Select unique old anchor within scope and execute code_change. Run code_verify using protected configured check IDs, obtain actual receipt; if context missing call request_context."
                }
                "debug" => {
                    "Minimal reproduction and root cause procedure: perform code_read to inspect scope and note sha256. Identify unique old context for a minimal code_change. Verify fix with code_verify against protected check IDs and preserve actual receipt; missing context requires request_context."
                }
                "data" => {
                    "Schema, units, and data checks procedure: invoke code_read to inspect scope and sha256. Prepare unique old target fragment and apply minimal code_change. Execute code_verify with protected checks to yield actual receipt; on missing context use request_context."
                }
                "api" => {
                    "API method, path, input, output, and error contract procedure: use code_read to inspect scope and capture sha256. Locate unique old anchor for bounded code_change. Validate via code_verify on protected checks to confirm actual receipt; missing info invokes request_context."
                }
                "state" => {
                    "State transitions, persistence, and invariants procedure: check scope via code_read and calculate sha256. Define unique old segment to perform exact code_change. Run code_verify with protected checks to secure actual receipt; escalate missing items with request_context."
                }
                "compatibility" => {
                    "Compatibility target and baseline behavior procedure: examine scope with code_read and record sha256. Target unique old snippet for scoped code_change. Confirm with code_verify on protected checks to ensure actual receipt; if anything missing query request_context."
                }
                _ => return crate::tool_protocol::error_response(Some(id), INVALID_ARGUMENTS),
            };

            let fields = vec![
                (
                    "source".to_string(),
                    crate::json::JsonValue::String("bundled".to_string()),
                ),
                ("advisory".to_string(), crate::json::JsonValue::Bool(true)),
                (
                    "family".to_string(),
                    crate::json::JsonValue::String(family_str.to_string()),
                ),
                (
                    "text".to_string(),
                    crate::json::JsonValue::String(text.to_string()),
                ),
            ];
            crate::tool_protocol::ok_response(id, fields)
        }
        "wiki" => {
            if obj.len() != 2 || second_key != Some("query") {
                return crate::tool_protocol::error_response(Some(id), INVALID_ARGUMENTS);
            }
            let query_str = match second_val {
                Some(crate::json::JsonValue::String(s)) => s.as_str(),
                _ => return crate::tool_protocol::error_response(Some(id), INVALID_ARGUMENTS),
            };
            if query_str.is_empty() || query_str.len() > 512 {
                return crate::tool_protocol::error_response(Some(id), INVALID_ARGUMENTS);
            }
            crate::tool_protocol::error_response(Some(id), NO_DATA)
        }
        _ => crate::tool_protocol::error_response(Some(id), INVALID_ARGUMENTS),
    }
}
