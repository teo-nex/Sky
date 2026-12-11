// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

const INVALID_ARGUMENT: &str = "INVALID_ARGUMENT";

pub struct Request<'a> {
    pub messages: &'a crate::json::JsonValue,
    pub limits: crate::model_loop::Limits,
    pub timeout_ms: u64,
    pub cancelled: bool,
    pub parent_feedback: bool,
    pub require_report: bool,
}

fn parse_canonical_u64(
    val: &crate::json::JsonValue,
    min: u64,
    max: u64,
) -> Result<u64, &'static str> {
    let s = match val {
        crate::json::JsonValue::Number(s) => s.as_str(),
        _ => return Err(INVALID_ARGUMENT),
    };
    if s.is_empty() || s.len() > 7 {
        return Err(INVALID_ARGUMENT);
    }
    let bytes = s.as_bytes();
    if bytes.len() > 1 && bytes[0] == b'0' {
        return Err(INVALID_ARGUMENT);
    }
    let mut num: u64 = 0;
    for &b in bytes {
        if !b.is_ascii_digit() {
            return Err(INVALID_ARGUMENT);
        }
        num = num * 10 + (b - b'0') as u64;
    }
    if num < min || num > max {
        return Err(INVALID_ARGUMENT);
    }
    Ok(num)
}

pub fn validate<'a>(
    value: &'a crate::json::JsonValue,
    draft: &crate::sealed::Budgets,
    policy: &crate::sealed::Budgets,
) -> Result<Request<'a>, &'static str> {
    let root_obj = match value {
        crate::json::JsonValue::Object(entries) => entries,
        _ => return Err(INVALID_ARGUMENT),
    };

    if root_obj.len() < 3
        || root_obj.len()
            > if cfg!(feature = "study-parent-feedback") {
                6
            } else {
                5
            }
    {
        return Err(INVALID_ARGUMENT);
    }

    let mut messages_val: Option<&'a crate::json::JsonValue> = None;
    let mut limits_val: Option<&'a crate::json::JsonValue> = None;
    let mut timeout_ms_val: Option<&'a crate::json::JsonValue> = None;
    let mut require_report = None;
    let mut parent_feedback_val = None;
    let mut cancelled_val: Option<&'a crate::json::JsonValue> = None;

    for (k, v) in root_obj {
        match k.as_str() {
            "messages" => {
                if messages_val.is_some() {
                    return Err(INVALID_ARGUMENT);
                }
                messages_val = Some(v);
            }
            "limits" => {
                if limits_val.is_some() {
                    return Err(INVALID_ARGUMENT);
                }
                limits_val = Some(v);
            }
            "timeout_ms" => {
                if timeout_ms_val.is_some() {
                    return Err(INVALID_ARGUMENT);
                }
                timeout_ms_val = Some(v);
            }
            "cancelled" => {
                if cancelled_val.is_some() {
                    return Err(INVALID_ARGUMENT);
                }
                cancelled_val = Some(v);
            }
            "require_report" => match v {
                crate::json::JsonValue::Bool(b) if require_report.is_none() => {
                    require_report = Some(*b)
                }
                _ => return Err(INVALID_ARGUMENT),
            },
            "parent_feedback" if cfg!(feature = "study-parent-feedback") => {
                if parent_feedback_val.is_some() {
                    return Err(INVALID_ARGUMENT);
                }
                parent_feedback_val = Some(v);
            }
            _ => return Err(INVALID_ARGUMENT),
        }
    }
    let parent_feedback = match parent_feedback_val {
        None => false,
        Some(crate::json::JsonValue::Bool(b)) => *b,
        _ => return Err(INVALID_ARGUMENT),
    };

    let messages = match messages_val {
        Some(m) => m,
        None => return Err(INVALID_ARGUMENT),
    };
    let limits_raw = match limits_val {
        Some(l) => l,
        None => return Err(INVALID_ARGUMENT),
    };
    let timeout_ms_raw = match timeout_ms_val {
        Some(t) => t,
        None => return Err(INVALID_ARGUMENT),
    };

    let cancelled = match cancelled_val {
        Some(crate::json::JsonValue::Bool(b)) => *b,
        Some(_) => return Err(INVALID_ARGUMENT),
        None => false,
    };

    let limits_obj = match limits_raw {
        crate::json::JsonValue::Object(entries) => entries,
        _ => return Err(INVALID_ARGUMENT),
    };

    if limits_obj.len() != 3 {
        return Err(INVALID_ARGUMENT);
    }

    let mut max_turns_val: Option<&'a crate::json::JsonValue> = None;
    let mut max_tool_calls_val: Option<&'a crate::json::JsonValue> = None;
    let mut max_context_bytes_val: Option<&'a crate::json::JsonValue> = None;

    for (k, v) in limits_obj {
        match k.as_str() {
            "max_turns" => {
                if max_turns_val.is_some() {
                    return Err(INVALID_ARGUMENT);
                }
                max_turns_val = Some(v);
            }
            "max_tool_calls" => {
                if max_tool_calls_val.is_some() {
                    return Err(INVALID_ARGUMENT);
                }
                max_tool_calls_val = Some(v);
            }
            "max_context_bytes" => {
                if max_context_bytes_val.is_some() {
                    return Err(INVALID_ARGUMENT);
                }
                max_context_bytes_val = Some(v);
            }
            _ => return Err(INVALID_ARGUMENT),
        }
    }

    let max_turns_raw = match max_turns_val {
        Some(v) => v,
        None => return Err(INVALID_ARGUMENT),
    };
    let max_tool_calls_raw = match max_tool_calls_val {
        Some(v) => v,
        None => return Err(INVALID_ARGUMENT),
    };
    let max_context_bytes_raw = match max_context_bytes_val {
        Some(v) => v,
        None => return Err(INVALID_ARGUMENT),
    };

    let turns = if matches!(max_turns_raw, crate::json::JsonValue::Null) {
        0
    } else {
        parse_canonical_u64(max_turns_raw, 1, 40)? as usize
    };
    let tools = if matches!(max_tool_calls_raw, crate::json::JsonValue::Null) {
        usize::MAX
    } else {
        parse_canonical_u64(max_tool_calls_raw, 0, 128)? as usize
    };
    let context =
        parse_canonical_u64(max_context_bytes_raw, 1, crate::sealed::MAX_CONTEXT_BUDGET)? as usize;
    let timeout_ms = if matches!(timeout_ms_raw, crate::json::JsonValue::Null) {
        0
    } else {
        parse_canonical_u64(timeout_ms_raw, 1, 1800000)?
    };

    let turns_u64 = turns as u64;
    if turns_u64 == 0 {
        if draft.model_calls != 0 || policy.model_calls != 0 {
            return Err(INVALID_ARGUMENT);
        }
    } else {
        if draft.model_calls != 0 && turns_u64 > draft.model_calls {
            return Err(INVALID_ARGUMENT);
        }
        if policy.model_calls != 0 && turns_u64 > policy.model_calls {
            return Err(INVALID_ARGUMENT);
        }
    }

    let tools_u64 = tools as u64;
    if tools_u64 == u64::MAX {
        if draft.tool_calls != u64::MAX || policy.tool_calls != u64::MAX {
            return Err(INVALID_ARGUMENT);
        }
    } else {
        if draft.tool_calls != u64::MAX && tools_u64 > draft.tool_calls {
            return Err(INVALID_ARGUMENT);
        }
        if policy.tool_calls != u64::MAX && tools_u64 > policy.tool_calls {
            return Err(INVALID_ARGUMENT);
        }
    }

    let context_u64 = context as u64;
    if context_u64 > draft.context_chars || context_u64 > policy.context_chars {
        return Err(INVALID_ARGUMENT);
    }

    if timeout_ms == 0 {
        if draft.seconds != 0 || policy.seconds != 0 {
            return Err(INVALID_ARGUMENT);
        }
    } else {
        if draft.seconds != 0 {
            let draft_ms = draft.seconds.checked_mul(1000).ok_or(INVALID_ARGUMENT)?;
            if timeout_ms > draft_ms {
                return Err(INVALID_ARGUMENT);
            }
        }
        if policy.seconds != 0 {
            let policy_ms = policy.seconds.checked_mul(1000).ok_or(INVALID_ARGUMENT)?;
            if timeout_ms > policy_ms {
                return Err(INVALID_ARGUMENT);
            }
        }
    }

    crate::model_history::validate_initial(messages, context)?;

    Ok(Request {
        messages,
        limits: crate::model_loop::Limits {
            max_turns: turns,
            max_tool_calls: tools,
            max_context_bytes: context,
        },
        timeout_ms,
        cancelled,
        parent_feedback,
        require_report: require_report.unwrap_or(false),
    })
}
