// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use std::collections::HashSet;
use std::fmt;

pub const MAX_DEPTH: usize = 64;
pub const MAX_JSON_BYTES: usize = 256_000;
pub const MAX_CONTROL_JSON_BYTES: usize = 1_048_576;

#[derive(Debug, Clone, PartialEq)]
pub enum JsonValue {
    Null,
    Bool(bool),
    Number(String),
    String(String),
    Array(Vec<JsonValue>),
    Object(Vec<(String, JsonValue)>),
}

impl JsonValue {
    pub fn as_object(&self) -> Option<&Vec<(String, JsonValue)>> {
        match self {
            JsonValue::Object(map) => Some(map),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&Vec<JsonValue>> {
        match self {
            JsonValue::Array(arr) => Some(arr),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            JsonValue::String(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            JsonValue::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_integer_lexeme(&self) -> Option<&str> {
        match self {
            JsonValue::Number(s) => {
                if !s.contains('.') && !s.contains('e') && !s.contains('E') {
                    Some(s.as_str())
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            JsonValue::Number(n) => n.parse::<f64>().ok(),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            JsonValue::Number(n) => {
                if !n.contains('.') && !n.contains('e') && !n.contains('E') {
                    n.parse::<i64>().ok()
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    pub fn as_u64(&self) -> Option<u64> {
        match self {
            JsonValue::Number(n) => {
                if !n.contains('.') && !n.contains('e') && !n.contains('E') {
                    n.parse::<u64>().ok()
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    pub fn get(&self, key: &str) -> Option<&JsonValue> {
        match self {
            JsonValue::Object(map) => {
                for (k, v) in map {
                    if k == key {
                        return Some(v);
                    }
                }
                None
            }
            _ => None,
        }
    }
}

fn escape_str_into(s: &str, out: &mut String) {
    use std::fmt::Write;
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\x08' => out.push_str("\\b"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\x0C' => out.push_str("\\f"),
            '\r' => out.push_str("\\r"),
            c if (c as u32) <= 0x1f => {
                let _ = write!(out, "\\u00{:02x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn stringify_into(value: &JsonValue, out: &mut String) {
    match value {
        JsonValue::Null => out.push_str("null"),
        JsonValue::Bool(b) => {
            if *b {
                out.push_str("true");
            } else {
                out.push_str("false");
            }
        }
        JsonValue::Number(n) => out.push_str(n),
        JsonValue::String(s) => escape_str_into(s, out),
        JsonValue::Array(arr) => {
            out.push('[');
            for (i, v) in arr.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                stringify_into(v, out);
            }
            out.push(']');
        }
        JsonValue::Object(map) => {
            out.push('{');
            let mut entries: Vec<&(String, JsonValue)> = map.iter().collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            for (i, (k, v)) in entries.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                escape_str_into(k, out);
                out.push(':');
                stringify_into(v, out);
            }
            out.push('}');
        }
    }
}

pub fn stringify(value: &JsonValue) -> String {
    let mut out = String::new();
    stringify_into(value, &mut out);
    out
}

impl fmt::Display for JsonValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&stringify(self))
    }
}

pub struct Parser<'a> {
    chars: &'a [u8],
    pos: usize,
    depth: usize,
}

impl<'a> Parser<'a> {
    pub fn new(input: &'a str) -> Result<Self, String> {
        Self::bounded(input, MAX_JSON_BYTES)
    }

    fn bounded(input: &'a str, limit: usize) -> Result<Self, String> {
        if input.len() > limit {
            return Err(format!(
                "JSON input exceeds maximum allowed size of {} bytes",
                limit
            ));
        }
        Ok(Parser {
            chars: input.as_bytes(),
            pos: 0,
            depth: 0,
        })
    }

    pub fn parse(&mut self) -> Result<JsonValue, String> {
        self.skip_whitespace();
        if self.pos >= self.chars.len() {
            return Err("empty JSON input".to_string());
        }
        let val = self.parse_value()?;
        self.skip_whitespace();
        if self.pos < self.chars.len() {
            return Err(format!(
                "unexpected trailing character '{}' at offset {}",
                self.chars[self.pos] as char, self.pos
            ));
        }
        Ok(val)
    }

    fn skip_whitespace(&mut self) {
        while self.pos < self.chars.len() {
            match self.chars[self.pos] {
                b' ' | b'\t' | b'\n' | b'\r' => self.pos += 1,
                _ => break,
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        if self.pos < self.chars.len() {
            Some(self.chars[self.pos])
        } else {
            None
        }
    }

    fn parse_value(&mut self) -> Result<JsonValue, String> {
        self.skip_whitespace();
        let b = match self.peek() {
            Some(b) => b,
            None => return Err("unexpected end of JSON input".to_string()),
        };

        match b {
            b'n' => self.parse_null(),
            b't' | b'f' => self.parse_bool(),
            b'"' => self.parse_string().map(JsonValue::String),
            b'[' => self.parse_array(),
            b'{' => self.parse_object(),
            b'-' | b'0'..=b'9' => self.parse_number(),
            _ => Err(format!(
                "unexpected character '{}' at offset {}",
                b as char, self.pos
            )),
        }
    }

    fn parse_null(&mut self) -> Result<JsonValue, String> {
        if self.chars[self.pos..].starts_with(b"null") {
            self.pos += 4;
            Ok(JsonValue::Null)
        } else {
            Err(format!("invalid literal at offset {}", self.pos))
        }
    }

    fn parse_bool(&mut self) -> Result<JsonValue, String> {
        if self.chars[self.pos..].starts_with(b"true") {
            self.pos += 4;
            Ok(JsonValue::Bool(true))
        } else if self.chars[self.pos..].starts_with(b"false") {
            self.pos += 5;
            Ok(JsonValue::Bool(false))
        } else {
            Err(format!("invalid boolean literal at offset {}", self.pos))
        }
    }

    fn parse_number(&mut self) -> Result<JsonValue, String> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }

        if self.pos >= self.chars.len() {
            return Err("incomplete number".to_string());
        }

        if self.chars[self.pos] == b'0' {
            self.pos += 1;
            if self.pos < self.chars.len() && self.chars[self.pos].is_ascii_digit() {
                return Err("leading zeros in numbers are not allowed".to_string());
            }
        } else if self.chars[self.pos].is_ascii_digit() {
            while self.pos < self.chars.len() && self.chars[self.pos].is_ascii_digit() {
                self.pos += 1;
            }
        } else {
            return Err(format!(
                "invalid digit in number at offset {}",
                self.pos
            ));
        }

        if self.pos < self.chars.len() && self.chars[self.pos] == b'.' {
            self.pos += 1;
            if self.pos >= self.chars.len() || !self.chars[self.pos].is_ascii_digit() {
                return Err("expected digit after decimal point".to_string());
            }
            while self.pos < self.chars.len() && self.chars[self.pos].is_ascii_digit() {
                self.pos += 1;
            }
        }

        if self.pos < self.chars.len() && (self.chars[self.pos] == b'e' || self.chars[self.pos] == b'E') {
            self.pos += 1;
            if self.pos < self.chars.len() && (self.chars[self.pos] == b'+' || self.chars[self.pos] == b'-') {
                self.pos += 1;
            }
            if self.pos >= self.chars.len() || !self.chars[self.pos].is_ascii_digit() {
                return Err("expected digit in exponent".to_string());
            }
            while self.pos < self.chars.len() && self.chars[self.pos].is_ascii_digit() {
                self.pos += 1;
            }
        }

        let slice_str = std::str::from_utf8(&self.chars[start..self.pos])
            .map_err(|e| format!("invalid UTF-8 in number: {e}"))?;
        let _n: f64 = slice_str
            .parse()
            .map_err(|e| format!("invalid float {}: {e}", slice_str))?;
        Ok(JsonValue::Number(slice_str.to_string()))
    }

    fn parse_string(&mut self) -> Result<String, String> {
        if self.peek() != Some(b'"') {
            return Err("expected '\"' at start of string".to_string());
        }
        self.pos += 1;

        let mut out = String::new();
        while self.pos < self.chars.len() {
            let b = self.chars[self.pos];
            if b == b'"' {
                self.pos += 1;
                return Ok(out);
            }
            if b == b'\\' {
                self.pos += 1;
                if self.pos >= self.chars.len() {
                    return Err("unexpected end of escape in string".to_string());
                }
                match self.chars[self.pos] {
                    b'"' => {
                        out.push('"');
                        self.pos += 1;
                    }
                    b'\\' => {
                        out.push('\\');
                        self.pos += 1;
                    }
                    b'/' => {
                        out.push('/');
                        self.pos += 1;
                    }
                    b'b' => {
                        out.push('\x08');
                        self.pos += 1;
                    }
                    b'f' => {
                        out.push('\x0C');
                        self.pos += 1;
                    }
                    b'n' => {
                        out.push('\n');
                        self.pos += 1;
                    }
                    b'r' => {
                        out.push('\r');
                        self.pos += 1;
                    }
                    b't' => {
                        out.push('\t');
                        self.pos += 1;
                    }
                    b'u' => {
                        self.pos += 1;
                        let codepoint = self.parse_u4()?;
                        if (0xD800..=0xDBFF).contains(&codepoint) {
                            if self.pos + 2 < self.chars.len()
                                && self.chars[self.pos] == b'\\'
                                && self.chars[self.pos + 1] == b'u'
                            {
                                self.pos += 2;
                                let low = self.parse_u4()?;
                                if (0xDC00..=0xDFFF).contains(&low) {
                                    let combined = 0x10000 + (((codepoint - 0xD800) << 10) | (low - 0xDC00));
                                    if let Some(ch) = char::from_u32(combined) {
                                        out.push(ch);
                                    } else {
                                        return Err(format!("invalid surrogate code point {:x}", combined));
                                    }
                                } else {
                                    return Err("high surrogate not followed by low surrogate".to_string());
                                }
                            } else {
                                return Err("lone high surrogate in string".to_string());
                            }
                        } else if (0xDC00..=0xDFFF).contains(&codepoint) {
                            return Err("lone low surrogate in string".to_string());
                        } else if let Some(ch) = char::from_u32(codepoint) {
                            out.push(ch);
                        } else {
                            return Err(format!("invalid unicode codepoint {:x}", codepoint));
                        }
                    }
                    other => {
                        return Err(format!(
                            "invalid escape character '{}' in string",
                            other as char
                        ));
                    }
                }
            } else if b < 0x20 {
                return Err(format!("unescaped control character {:02x} in string", b));
            } else {
                let start = self.pos;
                while let Some(&next) = self.chars.get(self.pos) {
                    if next < 0x20 || matches!(next, b'"' | b'\\') {
                        break;
                    }
                    self.pos += 1;
                }
                let text = std::str::from_utf8(&self.chars[start..self.pos])
                    .map_err(|e| format!("invalid UTF-8 sequence in string at offset {}", start + e.valid_up_to()))?;
                out.push_str(text);
            }
        }
        Err("unterminated string".to_string())
    }

    fn parse_u4(&mut self) -> Result<u32, String> {
        if self.pos + 4 > self.chars.len() {
            return Err("truncated unicode escape".to_string());
        }
        let hex_slice = &self.chars[self.pos..self.pos + 4];
        let mut val = 0u32;
        for &b in hex_slice {
            let digit = match b {
                b'0'..=b'9' => (b - b'0') as u32,
                b'a'..=b'f' => (b - b'a' + 10) as u32,
                b'A'..=b'F' => (b - b'A' + 10) as u32,
                _ => return Err(format!("invalid hex character in unicode escape: '{}'", b as char)),
            };
            val = (val << 4) | digit;
        }
        self.pos += 4;
        Ok(val)
    }

    fn parse_array(&mut self) -> Result<JsonValue, String> {
        if self.depth >= MAX_DEPTH {
            return Err(format!("exceeded maximum nesting depth of {}", MAX_DEPTH));
        }
        self.depth += 1;
        self.pos += 1; // skip '['

        let mut items = Vec::new();
        self.skip_whitespace();
        if self.peek() == Some(b']') {
            self.pos += 1;
            self.depth -= 1;
            return Ok(JsonValue::Array(items));
        }

        loop {
            self.skip_whitespace();
            let val = self.parse_value()?;
            items.push(val);
            self.skip_whitespace();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b']') => {
                    self.pos += 1;
                    break;
                }
                Some(other) => {
                    return Err(format!("expected ',' or ']' in array, got '{}'", other as char));
                }
                None => return Err("unterminated array".to_string()),
            }
        }

        self.depth -= 1;
        Ok(JsonValue::Array(items))
    }

    fn parse_object(&mut self) -> Result<JsonValue, String> {
        if self.depth >= MAX_DEPTH {
            return Err(format!("exceeded maximum nesting depth of {}", MAX_DEPTH));
        }
        self.depth += 1;
        self.pos += 1; // skip '{'

        let mut items = Vec::new();
        let mut seen_keys = HashSet::new();

        self.skip_whitespace();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            self.depth -= 1;
            return Ok(JsonValue::Object(items));
        }

        loop {
            self.skip_whitespace();
            if self.peek() != Some(b'"') {
                return Err("expected string key in object".to_string());
            }
            let key = self.parse_string()?;
            if !seen_keys.insert(key.clone()) {
                return Err(format!("duplicate key '{}' in JSON object", key));
            }

            self.skip_whitespace();
            if self.peek() != Some(b':') {
                return Err(format!("expected ':' after key '{}' in object", key));
            }
            self.pos += 1; // skip ':'

            let val = self.parse_value()?;
            items.push((key, val));

            self.skip_whitespace();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b'}') => {
                    self.pos += 1;
                    break;
                }
                Some(other) => {
                    return Err(format!("expected ',' or '}}' in object, got '{}'", other as char));
                }
                None => return Err("unterminated object".to_string()),
            }
        }

        self.depth -= 1;
        Ok(JsonValue::Object(items))
    }
}

pub(crate) fn parse_project_file(input: &str) -> Result<JsonValue, String> {
    Parser::bounded(input, crate::patch_text::MAX_BYTES)?.parse()
}

pub fn parse(input: &str) -> Result<JsonValue, String> {
    Parser::new(input)?.parse()
}

/// Only opaque provider metadata may use the extra space in a chat event.
pub fn parse_model_event(input: &str) -> Result<JsonValue, String> {
    if input.len() <= MAX_JSON_BYTES {
        return parse(input);
    }
    let event = Parser::bounded(input, crate::sse::MAX_MODEL_EVENT_BYTES)?.parse()?;
    let mut ordinary_bytes = input.len();
    if let Some(choices) = event.get("choices").and_then(JsonValue::as_array) {
        for choice in choices {
            let Some(details) = choice
                .get("delta")
                .and_then(|delta| delta.get("reasoning_details"))
                .and_then(JsonValue::as_array)
            else {
                continue;
            };
            for detail in details {
                if detail.get("type").and_then(JsonValue::as_str) == Some("reasoning.encrypted")
                    && let Some(data) = detail.get("data").and_then(JsonValue::as_str)
                {
                    // A decoded JSON string occupies at most its original wire bytes.
                    ordinary_bytes -= data.len();
                }
            }
        }
    }
    if ordinary_bytes > MAX_JSON_BYTES {
        return Err("model event exceeds the ordinary JSON size limit".into());
    }
    Ok(event)
}

/// Larger operator-authored contracts and sealed envelopes only. Model output
/// and tool arguments must continue to use `parse` and its smaller limit.
pub fn parse_control(input: &str) -> Result<JsonValue, String> {
    Parser::bounded(input, MAX_CONTROL_JSON_BYTES)?.parse()
}

/// Maximum JSONL record size accepted from the benchmark parent Codex CLI.
pub const MAX_CODEX_EVENT_BYTES: usize = 2_000_000;
pub fn parse_codex_event(input: &str) -> Result<JsonValue, String> {
    Parser::bounded(input, MAX_CODEX_EVENT_BYTES)?.parse()
}

/// Local project integration receipts contain base64 backups of two 1 MiB inputs.
pub const MAX_INTEGRATION_RECEIPT_BYTES: usize = 4 * 1024 * 1024;
pub fn parse_integration_receipt(input: &str) -> Result<JsonValue, String> {
    Parser::bounded(input, MAX_INTEGRATION_RECEIPT_BYTES)?.parse()
}

/// Terminal worker responses only. The worker-side emit contract caps its own
/// output at 4 MiB (model_cli encode budget); the runner must be able to parse
/// up to that exact boundary — everything the worker can legally emit.
/// Raw model output and tool arguments must still use `parse`.
pub const MAX_WORKER_OUTPUT_JSON_BYTES: usize = 4_194_304 + 2;
pub fn parse_worker_output(input: &str) -> Result<JsonValue, String> {
    Parser::bounded(input, MAX_WORKER_OUTPUT_JSON_BYTES)?.parse()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encrypted_event_allowance_is_bounded_and_excludes_ordinary_fields() {
        let event = |opaque: &str, content: &str| format!(
            r#"{{"choices":[{{"delta":{{"content":"{content}","reasoning_details":[{{"type":"reasoning.encrypted","data":"{opaque}"}}]}}}}]}}"#
        );
        let overhead = event("", "").len();
        let opaque = "a".repeat(crate::sse::MAX_MODEL_EVENT_BYTES - overhead);
        let at_limit = event(&opaque, "");
        assert!(parse_model_event(&at_limit).is_ok());
        assert!(parse(&at_limit).is_err());
        assert!(parse_model_event(&event(&opaque, "x")).is_err());
        let ordinary = "b".repeat(MAX_JSON_BYTES - overhead);
        assert!(parse_model_event(&event("abc", &ordinary)).is_ok());
        assert!(parse_model_event(&event("abc", &(ordinary + "x"))).is_err());
        assert!(parse_model_event(&at_limit.replace("reasoning.encrypted", "reasoning.plaintext")).is_err());
    }

    #[test]
    fn control_capacity_does_not_expand_model_json_budget() {
        let large = format!("\"{}\"", "a".repeat(MAX_JSON_BYTES));
        assert!(parse(&large).is_err());
        assert!(parse_control(&large).is_ok());
        let oversized = format!("\"{}\"", "a".repeat(MAX_CONTROL_JSON_BYTES));
        assert!(parse_control(&oversized).is_err());
    }

    #[test]
    fn test_valid_json() {
        let json = r#"{"name": "sky", "version": 1, "nested": {"ok": true, "list": [1, 2, 3]}}"#;
        let parsed = parse(json).expect("should parse valid JSON");
        assert_eq!(parsed.get("name").and_then(|v| v.as_str()), Some("sky"));
        assert_eq!(parsed.get("version").and_then(|v| v.as_i64()), Some(1));
    }

    #[test]
    fn test_malformed_json() {
        assert!(parse(r#"{"name": "sky""#).is_err());
        assert!(parse(r#"[1, 2,]"#).is_err());
        assert!(parse(r#"{"a": 01}"#).is_err());
        assert!(parse(r#"true unexpected"#).is_err());
    }

    #[test]
    fn test_duplicate_keys() {
        let json = r#"{"a": 1, "b": 2, "a": 3}"#;
        let err = parse(json).unwrap_err();
        assert!(err.contains("duplicate key 'a'"));
    }

    #[test]
    fn test_surrogates() {
        // Valid surrogate pair for smiley face U+1F600
        let valid = r#"{"emoji": "\uD83D\uDE00"}"#;
        let parsed = parse(valid).expect("surrogate pair should parse");
        assert_eq!(parsed.get("emoji").and_then(|v| v.as_str()), Some("😀"));

        // Lone high surrogate
        let lone_high = r#"{"bad": "\uD800"}"#;
        assert!(parse(lone_high).is_err());

        // Lone low surrogate
        let lone_low = r#"{"bad": "\uDC00"}"#;
        assert!(parse(lone_low).is_err());
    }

    #[test]
    fn test_recursion_depth_limit() {
        // Construct deeply nested arrays > 64
        let mut deep = String::new();
        for _ in 0..70 {
            deep.push('[');
        }
        for _ in 0..70 {
            deep.push(']');
        }
        let err = parse(&deep).unwrap_err();
        assert!(err.contains("depth"));
    }

    #[test]
    fn test_stringify_nested_ordering() {
        let val = JsonValue::Object(vec![
            (
                "z".to_string(),
                JsonValue::Object(vec![
                    ("b".to_string(), JsonValue::Bool(false)),
                    ("a".to_string(), JsonValue::Bool(true)),
                ]),
            ),
            (
                "a".to_string(),
                JsonValue::Array(vec![
                    JsonValue::Object(vec![
                        ("y".to_string(), JsonValue::Number("2".to_string())),
                        ("x".to_string(), JsonValue::Number("1".to_string())),
                    ]),
                ]),
            ),
        ]);
        assert_eq!(
            stringify(&val),
            r#"{"a":[{"x":1,"y":2}],"z":{"a":true,"b":false}}"#
        );
    }

    #[test]
    fn parses_literal_utf8_across_escape_boundaries() {
        assert_eq!(
            parse(r#""До\u0020🌍\\後\"конец""#).unwrap(),
            JsonValue::String("До 🌍\\後\"конец".into()),
        );
        assert!(parse("\"до\nпосле\"").unwrap_err().contains("unescaped control"));
    }

    #[test]
    fn test_stringify_unicode_and_controls() {
        // Unicode UTF-8 literal, slash literal, C1 literal U+0085
        let s = "Hello / 世界 🌍 \u{0085}";
        let val = JsonValue::String(s.to_string());
        assert_eq!(stringify(&val), format!("\"{}\"", s));

        // Short escapes: \b, \t, \n, \f, \r, \", \\
        let controls_short = JsonValue::String("quote: \" backslash: \\ b:\x08 t:\t n:\n f:\x0C r:\r".to_string());
        assert_eq!(
            stringify(&controls_short),
            r#""quote: \" backslash: \\ b:\b t:\t n:\n f:\f r:\r""#
        );

        // Remaining C0 lowerhex \u00xx
        let c0 = JsonValue::String("\x00\x01\x1b\x1f".to_string());
        assert_eq!(
            stringify(&c0),
            r#""\u0000\u0001\u001b\u001f""#
        );
    }

    #[test]
    fn test_stringify_raw_numbers_and_arrays() {
        let val = JsonValue::Array(vec![
            JsonValue::Number("1.000".to_string()),
            JsonValue::Number("-0".to_string()),
            JsonValue::Number("1e+10".to_string()),
            JsonValue::Number("99999999999999999999999999999999".to_string()),
            JsonValue::Null,
        ]);
        assert_eq!(
            stringify(&val),
            r#"[1.000,-0,1e+10,99999999999999999999999999999999,null]"#
        );
    }
}
