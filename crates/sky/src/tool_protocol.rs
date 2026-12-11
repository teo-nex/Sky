// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use std::collections::HashSet;
use std::time::Instant;

use crate::json::{JsonValue, MAX_JSON_BYTES, parse};

#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    pub id: String,
    pub tool: String,
    pub arguments: JsonValue,
}

pub struct Gate {
    tool_limit: u64,
    tool_used: u64,
    duration_secs: u64,
    start_time: Instant,
    explicit_closed: bool,
    budget_exhausted: bool,
}

impl Gate {
    pub fn new(tool_limit: u64, seconds: u64) -> Result<Gate, String> {
        if !(1..=256).contains(&tool_limit) {
            return Err("tool_limit must be between 1 and 256".to_string());
        }
        if !(1..=1800).contains(&seconds) {
            return Err("seconds must be between 1 and 1800".to_string());
        }
        Self::from_budgets(tool_limit, seconds)
    }

    pub(crate) fn from_budgets(tool_limit: u64, seconds: u64) -> Result<Gate, String> {
        if tool_limit != u64::MAX && !(1..=256).contains(&tool_limit) {
            return Err("tool_limit must be between 1 and 256".to_string());
        }
        if seconds != 0 && !(1..=1800).contains(&seconds) {
            return Err("seconds must be between 1 and 1800".to_string());
        }

        Ok(Gate {
            tool_limit,
            tool_used: 0,
            duration_secs: seconds,
            start_time: Instant::now(),
            explicit_closed: false,
            budget_exhausted: false,
        })
    }

    pub fn close(&mut self) {
        self.explicit_closed = true;
    }

    pub fn is_terminal(&self) -> bool {
        self.explicit_closed || self.budget_exhausted
    }

    pub fn used(&self) -> u64 {
        self.tool_used
    }

    pub fn enter(&mut self, line: &str) -> Result<Request, JsonValue> {
        let elapsed_exhausted =
            self.duration_secs != 0 && self.start_time.elapsed().as_secs() >= self.duration_secs;
        let count_exhausted = self.tool_used >= self.tool_limit;

        if elapsed_exhausted || count_exhausted {
            self.budget_exhausted = true;
        }

        let is_budget_err = self.budget_exhausted;
        let is_explicit = self.explicit_closed;

        let parsed_id = if line.len() <= MAX_JSON_BYTES {
            if let Ok(JsonValue::Object(map)) = parse(line) {
                let mut found_id: Option<String> = None;
                for (k, v) in &map {
                    if k == "id" {
                        if let JsonValue::String(s) = v {
                            if is_valid_id(s) {
                                found_id = Some(s.clone());
                            }
                        }
                        break;
                    }
                }
                found_id
            } else {
                None
            }
        } else {
            None
        };

        // Malformed transport noise is not a model tool call and must not eat
        // the worker budget. A well-formed envelope is counted even when the
        // session is already terminal: its refusal is still the response to
        // one model-emitted call, which keeps checkpoint tool counts aligned.
        let validated = parse_request(line, parsed_id.as_deref());
        if validated.is_ok() {
            self.tool_used = self.tool_used.saturating_add(1);
        }

        if is_budget_err {
            return Err(error_response(parsed_id.as_deref(), "BUDGET_EXHAUSTED"));
        }

        if is_explicit {
            return Err(error_response(parsed_id.as_deref(), "SESSION_TERMINAL"));
        }

        validated
    }
}

fn parse_request(line: &str, parsed_id: Option<&str>) -> Result<Request, JsonValue> {
    if line.len() > MAX_JSON_BYTES {
        return Err(error_response(None, "INVALID_REQUEST"));
    }

    let parsed_root = match parse(line) {
        Ok(val) => val,
        Err(_) => return Err(error_response(None, "INVALID_REQUEST")),
    };

    let map = match parsed_root {
        JsonValue::Object(map) => map,
        _ => return Err(error_response(None, "INVALID_REQUEST")),
    };

    let mut id_val: Option<String> = None;
    let mut tool_val: Option<String> = None;
    let mut args_val: Option<JsonValue> = None;
    let mut seen_keys = HashSet::new();

    for (k, v) in map {
        if !seen_keys.insert(k.clone()) {
            return Err(error_response(parsed_id, "INVALID_REQUEST"));
        }
        match k.as_str() {
            "id" => match v {
                JsonValue::String(s) => id_val = Some(s),
                _ => return Err(error_response(parsed_id, "INVALID_REQUEST")),
            },
            "tool" => match v {
                JsonValue::String(s) => tool_val = Some(s),
                _ => return Err(error_response(parsed_id, "INVALID_REQUEST")),
            },
            "arguments" => args_val = Some(v),
            _ => return Err(error_response(parsed_id, "INVALID_REQUEST")),
        }
    }

    let id_str = match id_val {
        Some(s) => {
            if is_valid_id(&s) {
                s
            } else {
                return Err(error_response(None, "INVALID_REQUEST"));
            }
        }
        _ => return Err(error_response(None, "INVALID_REQUEST")),
    };

    let tool_str = match tool_val {
        Some(s) => {
            let count = s.chars().count();
            if (1..=64).contains(&count) {
                s
            } else {
                return Err(error_response(Some(&id_str), "INVALID_REQUEST"));
            }
        }
        _ => return Err(error_response(Some(&id_str), "INVALID_REQUEST")),
    };

    let arguments = match args_val {
        Some(args @ JsonValue::Object(_)) => args,
        _ => return Err(error_response(Some(&id_str), "INVALID_REQUEST")),
    };

    Ok(Request {
        id: id_str,
        tool: tool_str,
        arguments,
    })
}

fn is_valid_id(s: &str) -> bool {
    let count = s.chars().count();
    (1..=64).contains(&count)
}

fn is_valid_code(code: &str) -> bool {
    let count = code.chars().count();
    if !(1..=48).contains(&count) {
        return false;
    }
    code.chars()
        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

fn static_message_for_code(code: &str) -> &'static str {
    match code {
        "BUDGET_EXHAUSTED" => "Budget exhausted",
        "SESSION_TERMINAL" => "Session is terminal",
        crate::checks::CHECK_EXECUTABLE_MISSING => {
            "The acceptance check executable is missing from the configured image"
        }
        "INVALID_REQUEST" => "Invalid request",
        "INVALID_ARGUMENTS" => "Invalid arguments",
        "INVALID_UTF8" => crate::tool_text::INVALID_UTF8_MESSAGE,
        "INTERNAL_ERROR" => "Internal error",
        "INTERNAL_RESPONSE" => "Internal response error",
        _ => "Request failed",
    }
}

pub fn error_response(id: Option<&str>, code: &str) -> JsonValue {
    error_response_with_message(id, code, None)
}

pub(crate) fn error_response_with_message(
    id: Option<&str>,
    code: &str,
    message: Option<&str>,
) -> JsonValue {
    let final_id = match id {
        Some(s) if is_valid_id(s) => JsonValue::String(s.to_string()),
        _ => JsonValue::Null,
    };

    let (final_code, final_message) = if is_valid_code(code) {
        (
            code,
            message.unwrap_or_else(|| static_message_for_code(code)),
        )
    } else {
        ("INTERNAL_ERROR", static_message_for_code("INTERNAL_ERROR"))
    };

    JsonValue::Object(vec![
        ("id".to_string(), final_id),
        ("ok".to_string(), JsonValue::Bool(false)),
        (
            "code".to_string(),
            JsonValue::String(final_code.to_string()),
        ),
        (
            "message".to_string(),
            JsonValue::String(final_message.to_string()),
        ),
    ])
}

pub fn ok_response(id: &str, fields: Vec<(String, JsonValue)>) -> JsonValue {
    if !is_valid_id(id) {
        return error_response(None, "INTERNAL_RESPONSE");
    }

    let mut seen = HashSet::new();
    for (k, _) in &fields {
        if k == "id" || k == "ok" {
            return error_response(Some(id), "INTERNAL_RESPONSE");
        }
        if !seen.insert(k.as_str()) {
            return error_response(Some(id), "INTERNAL_RESPONSE");
        }
    }

    let mut obj = Vec::with_capacity(fields.len() + 2);
    obj.push(("id".to_string(), JsonValue::String(id.to_string())));
    obj.push(("ok".to_string(), JsonValue::Bool(true)));
    for (k, v) in fields {
        obj.push((k, v));
    }

    JsonValue::Object(obj)
}

pub fn reject_unknown(args: &JsonValue, allowed: &[&str]) -> Result<(), String> {
    let obj = match args {
        JsonValue::Object(map) => map,
        _ => return Err("INVALID_ARGUMENTS".to_string()),
    };

    let mut seen = HashSet::new();
    for (k, _) in obj {
        if !seen.insert(k.as_str()) {
            return Err("INVALID_ARGUMENTS".to_string());
        }
        if !allowed.contains(&k.as_str()) {
            return Err("INVALID_ARGUMENTS".to_string());
        }
    }

    Ok(())
}

pub fn required_str<'a>(args: &'a JsonValue, key: &str) -> Result<&'a str, String> {
    let obj = match args {
        JsonValue::Object(map) => map,
        _ => return Err("INVALID_ARGUMENTS".to_string()),
    };

    let mut found = None;
    for (k, v) in obj {
        if k == key {
            if found.is_some() {
                return Err("INVALID_ARGUMENTS".to_string());
            }
            found = Some(v);
        }
    }

    match found {
        Some(JsonValue::String(s)) => Ok(s.as_str()),
        _ => Err("INVALID_ARGUMENTS".to_string()),
    }
}

pub fn optional_str<'a>(args: &'a JsonValue, key: &str) -> Result<Option<&'a str>, String> {
    let obj = match args {
        JsonValue::Object(map) => map,
        _ => return Err("INVALID_ARGUMENTS".to_string()),
    };

    let mut found = None;
    for (k, v) in obj {
        if k == key {
            if found.is_some() {
                return Err("INVALID_ARGUMENTS".to_string());
            }
            found = Some(v);
        }
    }

    match found {
        None => Ok(None),
        Some(JsonValue::String(s)) => Ok(Some(s.as_str())),
        Some(_) => Err("INVALID_ARGUMENTS".to_string()),
    }
}

pub fn optional_u64(args: &JsonValue, key: &str, min: u64) -> Result<Option<u64>, String> {
    let obj = match args {
        JsonValue::Object(map) => map,
        _ => return Err("INVALID_ARGUMENTS".to_string()),
    };

    let mut found = None;
    for (k, v) in obj {
        if k == key {
            if found.is_some() {
                return Err("INVALID_ARGUMENTS".to_string());
            }
            found = Some(v);
        }
    }

    match found {
        None => Ok(None),
        Some(val) => match val {
            JsonValue::Number(_) => {
                if let Some(n) = val.as_u64() {
                    if n >= min {
                        Ok(Some(n))
                    } else {
                        Err("INVALID_ARGUMENTS".to_string())
                    }
                } else {
                    Err("INVALID_ARGUMENTS".to_string())
                }
            }
            _ => Err("INVALID_ARGUMENTS".to_string()),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_gate_and_limits() {
        assert!(Gate::new(0, 10).is_err());
        assert!(Gate::new(257, 10).is_err());
        assert!(Gate::new(10, 0).is_err());
        assert!(Gate::new(10, 1801).is_err());

        let mut gate = Gate::new(2, 60).unwrap();
        assert_eq!(gate.used(), 0);
        assert!(!gate.is_terminal());

        let req1 = gate.enter(r#"{"id":"1","tool":"test","arguments":{}}"#);
        assert!(req1.is_ok());
        assert_eq!(gate.used(), 1);
        assert!(!gate.is_terminal());

        let req2 = gate.enter(r#"{"id":"2","tool":"test","arguments":{}}"#);
        assert!(req2.is_ok());
        assert_eq!(gate.used(), 2);
        assert!(!gate.is_terminal());

        let req3 = gate.enter(r#"{"id":"3","tool":"test","arguments":{}}"#);
        assert!(req3.is_err());
        assert!(gate.is_terminal());
        assert_eq!(gate.used(), 3);
        let err = req3.unwrap_err();
        assert_eq!(err.get("code").unwrap().as_str(), Some("BUDGET_EXHAUSTED"));
        assert_eq!(err.get("id").unwrap().as_str(), Some("3"));
    }

    #[test]
    fn test_gate_explicit_close() {
        let mut gate = Gate::new(10, 60).unwrap();
        gate.close();
        assert!(gate.is_terminal());

        let req = gate.enter(r#"{"id":"1","tool":"test","arguments":{}}"#);
        assert!(req.is_err());
        let err = req.unwrap_err();
        assert_eq!(err.get("code").unwrap().as_str(), Some("SESSION_TERMINAL"));
        assert_eq!(err.get("id").unwrap().as_str(), Some("1"));
        assert_eq!(gate.used(), 1);
    }

    #[test]
    fn malformed_worker_input_does_not_consume_tool_budget() {
        let mut gate = Gate::new(1, 60).unwrap();
        for line in [
            "",
            "not json",
            r#"{"id":"bad","tool":"test"}"#,
            r#"{"id":"bad","tool":"test","arguments":[]}"#,
            r#"{"id":"bad","id":"bad","tool":"test","arguments":{}}"#,
        ] {
            let err = gate.enter(line).unwrap_err();
            assert_eq!(
                err.get("code").unwrap().as_str(),
                Some("INVALID_REQUEST"),
                "{line}"
            );
        }
        assert_eq!(gate.used(), 0);
        assert!(!gate.is_terminal());

        let first = gate.enter(r#"{"id":"1","tool":"test","arguments":{}}"#);
        assert!(first.is_ok());
        assert_eq!(gate.used(), 1);

        let second = gate
            .enter(r#"{"id":"2","tool":"test","arguments":{}}"#)
            .unwrap_err();
        assert_eq!(
            second.get("code").unwrap().as_str(),
            Some("BUDGET_EXHAUSTED")
        );
        assert_eq!(gate.used(), 2);

        let malformed_after_budget = gate.enter("not json").unwrap_err();
        assert_eq!(
            malformed_after_budget.get("code").unwrap().as_str(),
            Some("BUDGET_EXHAUSTED")
        );
        assert_eq!(gate.used(), 2);
    }

    #[test]
    fn test_error_response_and_ok_response() {
        let err = error_response(Some("req_1"), "INVALID_REQUEST");
        assert_eq!(err.get("id").unwrap().as_str(), Some("req_1"));
        assert_eq!(err.get("ok").unwrap().as_bool(), Some(false));
        assert_eq!(err.get("code").unwrap().as_str(), Some("INVALID_REQUEST"));
        assert_eq!(
            err.get("message").unwrap().as_str(),
            Some("Invalid request")
        );

        // Invalid code falls back to INTERNAL_ERROR
        let err_bad_code = error_response(Some("req_1"), "lowercase_bad");
        assert_eq!(
            err_bad_code.get("code").unwrap().as_str(),
            Some("INTERNAL_ERROR")
        );

        // ok_response
        let ok = ok_response(
            "req_1",
            vec![(
                "result".to_string(),
                JsonValue::String("success".to_string()),
            )],
        );
        assert_eq!(ok.get("id").unwrap().as_str(), Some("req_1"));
        assert_eq!(ok.get("ok").unwrap().as_bool(), Some(true));
        assert_eq!(ok.get("result").unwrap().as_str(), Some("success"));

        // ok_response rejects reserved id/ok
        let ok_reserved = ok_response(
            "req_1",
            vec![("id".to_string(), JsonValue::String("bad".to_string()))],
        );
        assert_eq!(
            ok_reserved.get("code").unwrap().as_str(),
            Some("INTERNAL_RESPONSE")
        );

        // ok_response rejects duplicates
        let ok_dup = ok_response(
            "req_1",
            vec![
                ("a".to_string(), JsonValue::Bool(true)),
                ("a".to_string(), JsonValue::Bool(false)),
            ],
        );
        assert_eq!(
            ok_dup.get("code").unwrap().as_str(),
            Some("INTERNAL_RESPONSE")
        );
    }

    #[test]
    fn test_arg_helpers() {
        let args = parse(r#"{"name":"foo","count":10}"#).unwrap();
        assert!(reject_unknown(&args, &["name", "count"]).is_ok());
        assert!(reject_unknown(&args, &["name"]).is_err());

        assert_eq!(required_str(&args, "name").unwrap(), "foo");
        assert!(required_str(&args, "count").is_err());
        assert!(required_str(&args, "missing").is_err());

        assert_eq!(optional_str(&args, "name").unwrap(), Some("foo"));
        assert_eq!(optional_str(&args, "missing").unwrap(), None);
        assert!(optional_str(&args, "count").is_err());

        assert_eq!(optional_u64(&args, "count", 5).unwrap(), Some(10));
        assert_eq!(optional_u64(&args, "count", 11).is_err(), true);
        assert_eq!(optional_u64(&args, "missing", 1).unwrap(), None);
        assert!(optional_u64(&args, "name", 1).is_err());
    }
}

fn ui_valid_id(s: &str) -> bool {
    if s.is_empty() || s.len() > 128 {
        return false;
    }
    s.bytes()
        .all(|b| matches!(b, b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-' | b'.' | b':'))
}

fn ui_parse_lexical_u64(s: &str) -> Result<u64, &'static str> {
    if s.is_empty() || s.len() > 20 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err("INVALID_ARGUMENTS");
    }
    if s.len() > 1 && s.starts_with('0') {
        return Err("INVALID_ARGUMENTS");
    }
    let val: u64 = s.parse().map_err(|_| "INVALID_ARGUMENTS")?;
    if val == 0 {
        return Err("INVALID_ARGUMENTS");
    }
    Ok(val)
}

fn ui_validate_browser_url(u: &str) -> Result<(), &'static str> {
    for b in u.bytes() {
        if b <= 0x20 || b == 0x7f || b == b'\\' || b == b'*' || b == b'?' || b == b'#' {
            return Err("INVALID_ARGUMENTS");
        }
    }
    let rest = if let Some(r) = u.strip_prefix("http://") {
        r
    } else if let Some(r) = u.strip_prefix("https://") {
        r
    } else {
        return Err("INVALID_ARGUMENTS");
    };
    let (authority, _path) = match rest.split_once('/') {
        Some((auth, path)) => (auth, Some(path)),
        None => match rest.split_once('?') {
            Some((auth, _)) => (auth, None),
            None => (rest, None),
        },
    };
    if authority.is_empty() || authority.contains('@') {
        return Err("INVALID_ARGUMENTS");
    }
    let (host_str, port_opt) = if authority.starts_with('[') {
        let close = authority.find(']').ok_or("INVALID_ARGUMENTS")?;
        let ip_inner = &authority[1..close];
        let after_bracket = &authority[close + 1..];
        if after_bracket.is_empty() {
            (ip_inner, None)
        } else if let Some(port_s) = after_bracket.strip_prefix(':') {
            (ip_inner, Some(port_s))
        } else {
            return Err("INVALID_ARGUMENTS");
        }
    } else {
        match authority.split_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (authority, None),
        }
    };
    if let Some(p) = port_opt {
        if p.is_empty() || p.len() > 10 || !p.bytes().all(|b| b.is_ascii_digit()) {
            return Err("INVALID_ARGUMENTS");
        }
        match p.parse::<u32>() {
            Ok(v) if (1..=65535).contains(&v) => {}
            _ => return Err("INVALID_ARGUMENTS"),
        }
    }
    if authority.starts_with('[') {
        if host_str.parse::<std::net::Ipv6Addr>().is_err() {
            return Err("INVALID_ARGUMENTS");
        }
    } else if host_str.parse::<std::net::Ipv4Addr>().is_ok() {
        // Valid IPv4
    } else {
        if host_str.is_empty() {
            return Err("INVALID_ARGUMENTS");
        }
        for label in host_str.split('.') {
            if label.is_empty() {
                return Err("INVALID_ARGUMENTS");
            }
            let bytes = label.as_bytes();
            if bytes.first() == Some(&b'-') || bytes.last() == Some(&b'-') {
                return Err("INVALID_ARGUMENTS");
            }
            if !bytes
                .iter()
                .all(|b| matches!(b, b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-'))
            {
                return Err("INVALID_ARGUMENTS");
            }
        }
    }
    Ok(())
}

fn ui_validate_destination(browser: bool, d: &str) -> Result<(), &'static str> {
    if d.is_empty() || d.len() > 2048 {
        return Err("INVALID_ARGUMENTS");
    }
    if browser {
        ui_validate_browser_url(d)
    } else {
        for b in d.bytes() {
            if b <= 0x20 || b == 0x7f || b == b'*' || b == b'?' || b == b'/' || b == b'\\' {
                return Err("INVALID_ARGUMENTS");
            }
        }
        if d.contains("://") {
            return Err("INVALID_ARGUMENTS");
        }
        Ok(())
    }
}

pub fn dispatch_ui_unavailable(id: &str, browser: bool, args: &JsonValue) -> JsonValue {
    let pairs = match args {
        JsonValue::Object(p) => p,
        _ => return error_response(Some(id), "INVALID_ARGUMENTS"),
    };
    if pairs.len() < 6 {
        return error_response(Some(id), "INVALID_ARGUMENTS");
    }
    if pairs.len() > 7 {
        return error_response(Some(id), "UI_BOUNDS_EXCEEDED");
    }

    let mut key_mask: u8 = 0;
    for (k, v) in pairs {
        if k.len() > 64 {
            return error_response(Some(id), "UI_BOUNDS_EXCEEDED");
        }
        match k.as_str() {
            "host" => {
                if (key_mask & 1) != 0 {
                    return error_response(Some(id), "INVALID_ARGUMENTS");
                }
                key_mask |= 1;
                match v {
                    JsonValue::String(s) => {
                        if s.len() > 128 {
                            return error_response(Some(id), "UI_BOUNDS_EXCEEDED");
                        }
                    }
                    _ => return error_response(Some(id), "INVALID_ARGUMENTS"),
                }
            }
            "surface" => {
                if (key_mask & 2) != 0 {
                    return error_response(Some(id), "INVALID_ARGUMENTS");
                }
                key_mask |= 2;
                match v {
                    JsonValue::String(s) => {
                        if s.len() > 128 {
                            return error_response(Some(id), "UI_BOUNDS_EXCEEDED");
                        }
                    }
                    _ => return error_response(Some(id), "INVALID_ARGUMENTS"),
                }
            }
            "revision" => {
                if (key_mask & 4) != 0 {
                    return error_response(Some(id), "INVALID_ARGUMENTS");
                }
                key_mask |= 4;
                match v {
                    JsonValue::Number(s) => {
                        if s.len() > 20 {
                            return error_response(Some(id), "UI_BOUNDS_EXCEEDED");
                        }
                    }
                    _ => return error_response(Some(id), "INVALID_ARGUMENTS"),
                }
            }
            "ref" => {
                if (key_mask & 8) != 0 {
                    return error_response(Some(id), "INVALID_ARGUMENTS");
                }
                key_mask |= 8;
                match v {
                    JsonValue::String(s) => {
                        if s.len() > 128 {
                            return error_response(Some(id), "UI_BOUNDS_EXCEEDED");
                        }
                    }
                    _ => return error_response(Some(id), "INVALID_ARGUMENTS"),
                }
            }
            "action" => {
                if (key_mask & 16) != 0 {
                    return error_response(Some(id), "INVALID_ARGUMENTS");
                }
                key_mask |= 16;
                match v {
                    JsonValue::String(s) => {
                        if s.len() > 64 {
                            return error_response(Some(id), "UI_BOUNDS_EXCEEDED");
                        }
                    }
                    _ => return error_response(Some(id), "INVALID_ARGUMENTS"),
                }
            }
            "destination" => {
                if (key_mask & 32) != 0 {
                    return error_response(Some(id), "INVALID_ARGUMENTS");
                }
                key_mask |= 32;
                match v {
                    JsonValue::String(s) => {
                        if s.len() > 2048 {
                            return error_response(Some(id), "UI_BOUNDS_EXCEEDED");
                        }
                    }
                    _ => return error_response(Some(id), "INVALID_ARGUMENTS"),
                }
            }
            "value" => {
                if (key_mask & 64) != 0 {
                    return error_response(Some(id), "INVALID_ARGUMENTS");
                }
                key_mask |= 64;
                match v {
                    JsonValue::String(s) => {
                        if s.len() > 4096 {
                            return error_response(Some(id), "UI_BOUNDS_EXCEEDED");
                        }
                    }
                    _ => return error_response(Some(id), "INVALID_ARGUMENTS"),
                }
            }
            _ => return error_response(Some(id), "INVALID_ARGUMENTS"),
        }
    }

    if (key_mask & 63) != 63 {
        return error_response(Some(id), "INVALID_ARGUMENTS");
    }

    let mut host = "";
    let mut surface = "";
    let mut rev_str = "";
    let mut reference = "";
    let mut action = "";
    let mut destination = "";
    let mut value = None;

    for (k, v) in pairs {
        match k.as_str() {
            "host" => {
                host = match v {
                    JsonValue::String(s) => s.as_str(),
                    _ => unreachable!(),
                }
            }
            "surface" => {
                surface = match v {
                    JsonValue::String(s) => s.as_str(),
                    _ => unreachable!(),
                }
            }
            "revision" => {
                rev_str = match v {
                    JsonValue::Number(s) => s.as_str(),
                    _ => unreachable!(),
                }
            }
            "ref" => {
                reference = match v {
                    JsonValue::String(s) => s.as_str(),
                    _ => unreachable!(),
                }
            }
            "action" => {
                action = match v {
                    JsonValue::String(s) => s.as_str(),
                    _ => unreachable!(),
                }
            }
            "destination" => {
                destination = match v {
                    JsonValue::String(s) => s.as_str(),
                    _ => unreachable!(),
                }
            }
            "value" => {
                value = Some(match v {
                    JsonValue::String(s) => s.as_str(),
                    _ => unreachable!(),
                })
            }
            _ => unreachable!(),
        }
    }

    if !ui_valid_id(host) || !ui_valid_id(surface) || !ui_valid_id(reference) {
        return error_response(Some(id), "INVALID_ARGUMENTS");
    }
    if ui_parse_lexical_u64(rev_str).is_err() {
        return error_response(Some(id), "INVALID_ARGUMENTS");
    }

    if action == "click" {
        if value.is_some() {
            return error_response(Some(id), "INVALID_ARGUMENTS");
        }
    } else if action == "set_value" {
        match value {
            Some(v) if !v.is_empty() => {}
            _ => return error_response(Some(id), "INVALID_ARGUMENTS"),
        }
    } else {
        return error_response(Some(id), "INVALID_ARGUMENTS");
    }

    if let Err(code) = ui_validate_destination(browser, destination) {
        return error_response(Some(id), code);
    }

    error_response(Some(id), "UI_BACKEND_UNAVAILABLE")
}
