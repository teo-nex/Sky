// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use crate::json::JsonValue;
use crate::model_tool_result::{canonical_len, json_number};
use std::collections::HashSet;

const UI_BOUNDS_EXCEEDED: &str = "UI_BOUNDS_EXCEEDED";
const MAX_DEPTH: usize = 16;
const MAX_NODES: usize = 4096;
const MAX_BYTES: usize = 65536;
const MAX_KEYS: usize = 256;
const MAX_ITEMS: usize = 512;
const MAX_NUM_BYTES: usize = 65536;

struct Budget {
    nodes: usize,
    bytes: usize,
}

fn account_bytes(budget: &mut Budget, s: &str) -> Result<(), &'static str> {
    let len = s.len();
    budget.bytes = budget.bytes.checked_add(len).ok_or(UI_BOUNDS_EXCEEDED)?;
    if budget.bytes > MAX_BYTES {
        return Err(UI_BOUNDS_EXCEEDED);
    }
    Ok(())
}

fn is_dangerous_key(key: &str) -> bool {
    matches!(key, "__proto__" | "constructor" | "prototype" | "toJSON")
}

fn neutral_alias(key: &str) -> Option<&'static str> {
    match key {
        "app" | "app_name" => Some("[app]"),
        "window" | "window_title" => Some("[window]"),
        _ => None,
    }
}

fn lower(b: u8) -> u8 {
    if b >= b'A' && b <= b'Z' { b + 32 } else { b }
}

fn eq_ignore_ascii_case(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).all(|(x, y)| lower(*x) == lower(*y))
}

fn contains_private_key_header(s: &str) -> bool {
    let bytes = s.as_bytes();
    let begin = b"-----begin ";
    let pkm = b"private key-----";
    let mut i = 0;
    while i + begin.len() <= bytes.len() {
        if eq_ignore_ascii_case(&bytes[i..i + begin.len()], begin) {
            let mut j = i + begin.len();
            let mut matched = false;
            while j < bytes.len() && (bytes[j].is_ascii_alphabetic() || bytes[j] == b' ') {
                if j + pkm.len() <= bytes.len()
                    && eq_ignore_ascii_case(&bytes[j..j + pkm.len()], pkm)
                {
                    matched = true;
                }
                j += 1;
            }
            if matched {
                return true;
            }
        }
        i += 1;
    }
    false
}

fn replace_pattern<F>(s: &str, placeholder: &str, mut try_match: F) -> String
where
    F: FnMut(&[u8], usize) -> Option<usize>,
{
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < bytes.len() {
        if let Some(end) = try_match(bytes, i) {
            out.push_str(placeholder);
            i = end;
        } else {
            let ch = s[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn try_match_rule1(bytes: &[u8], i: usize) -> Option<usize> {
    let begin = b"-----begin ";
    if i + begin.len() > bytes.len() {
        return None;
    }
    if !eq_ignore_ascii_case(&bytes[i..i + begin.len()], begin) {
        return None;
    }
    let pkm = b"private key-----";
    let mut j = i + begin.len();
    let mut end = None;
    while j < bytes.len() && (bytes[j].is_ascii_alphabetic() || bytes[j] == b' ') {
        if j + pkm.len() <= bytes.len() && eq_ignore_ascii_case(&bytes[j..j + pkm.len()], pkm) {
            end = Some(j + pkm.len());
        }
        j += 1;
    }
    end
}

fn try_match_rule2(bytes: &[u8], i: usize) -> Option<usize> {
    let prefix = b"github_pat_";
    if i + prefix.len() > bytes.len() {
        return None;
    }
    if !eq_ignore_ascii_case(&bytes[i..i + prefix.len()], prefix) {
        return None;
    }
    let mut j = i + prefix.len();
    let start = j;
    while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
        j += 1;
    }
    if j - start >= 40 { Some(j) } else { None }
}

fn try_match_rule3(bytes: &[u8], i: usize) -> Option<usize> {
    let prefix = b"ghp_";
    if i + prefix.len() > bytes.len() {
        return None;
    }
    if !eq_ignore_ascii_case(&bytes[i..i + prefix.len()], prefix) {
        return None;
    }
    let mut j = i + prefix.len();
    let start = j;
    while j < bytes.len() && bytes[j].is_ascii_alphanumeric() {
        j += 1;
    }
    if j - start >= 20 { Some(j) } else { None }
}

fn is_js_whitespace_at(bytes: &[u8], i: usize) -> Option<usize> {
    let b = *bytes.get(i)?;
    if b < 0x80 {
        return match b {
            b'\t' | b'\n' | 0x0B | 0x0C | b'\r' | b' ' => Some(1),
            _ => None,
        };
    }
    let len = match b {
        0xC2..=0xDF => 2,
        0xE0..=0xEF => 3,
        0xF0..=0xF4 => 4,
        _ => return None,
    };
    if i + len > bytes.len() {
        return None;
    }
    let s = std::str::from_utf8(&bytes[i..i + len]).ok()?;
    let ch = s.chars().next()?;
    match ch {
        '\u{00A0}'
        | '\u{1680}'
        | '\u{2000}'..='\u{200A}'
        | '\u{2028}'
        | '\u{2029}'
        | '\u{202F}'
        | '\u{205F}'
        | '\u{3000}'
        | '\u{FEFF}' => Some(len),
        _ => None,
    }
}

fn try_match_rule4(bytes: &[u8], i: usize) -> Option<usize> {
    let bearer = b"bearer";
    if i + bearer.len() > bytes.len() {
        return None;
    }
    if !eq_ignore_ascii_case(&bytes[i..i + bearer.len()], bearer) {
        return None;
    }
    let mut j = i + bearer.len();
    let mut ws_count = 0;
    while j < bytes.len() {
        if let Some(len) = is_js_whitespace_at(bytes, j) {
            j += len;
            ws_count += 1;
        } else {
            break;
        }
    }
    if ws_count == 0 {
        return None;
    }
    let start = j;
    while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || b"._~+/=-".contains(&bytes[j])) {
        j += 1;
    }
    if j > start { Some(j) } else { None }
}

fn try_match_rule5(bytes: &[u8], i: usize) -> Option<usize> {
    if i + 4 > bytes.len() {
        return None;
    }
    if !eq_ignore_ascii_case(&bytes[i..i + 3], b"xox") {
        return None;
    }
    let c = lower(bytes[i + 3]);
    if !(c == b'b' || c == b'a' || c == b'p' || c == b'r' || c == b's') {
        return None;
    }
    if i + 4 >= bytes.len() || bytes[i + 4] != b'-' {
        return None;
    }
    let mut j = i + 5;
    let start = j;
    while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'-') {
        j += 1;
    }
    if j > start { Some(j) } else { None }
}

fn try_match_rule6(bytes: &[u8], i: usize) -> Option<usize> {
    if i + 3 > bytes.len() {
        return None;
    }
    if !eq_ignore_ascii_case(&bytes[i..i + 3], b"sk-") {
        return None;
    }
    let mut j = i + 3;
    let start = j;
    while j < bytes.len()
        && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_' || bytes[j] == b'-')
    {
        j += 1;
    }
    if j - start >= 20 { Some(j) } else { None }
}

fn try_match_rule7(bytes: &[u8], i: usize) -> Option<usize> {
    if i + 4 > bytes.len() {
        return None;
    }
    if !eq_ignore_ascii_case(&bytes[i..i + 4], b"akia") {
        return None;
    }
    let mut j = i + 4;
    let mut count = 0;
    while j < bytes.len() && bytes[j].is_ascii_alphanumeric() && count < 16 {
        j += 1;
        count += 1;
    }
    if count == 16 { Some(j) } else { None }
}

fn try_match_rule8(bytes: &[u8], i: usize) -> Option<usize> {
    let prefix = b"apikey_";
    if i + prefix.len() > bytes.len() {
        return None;
    }
    if !eq_ignore_ascii_case(&bytes[i..i + prefix.len()], prefix) {
        return None;
    }
    let mut j = i + prefix.len();
    let start = j;
    while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
        j += 1;
    }
    if j - start >= 16 { Some(j) } else { None }
}

fn is_jwt_run_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

fn redact_jwt(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut copied = 0usize;
    let mut i = 0usize;
    let mut runs = [(0usize, 0usize); 3];
    let mut run_count = 0usize;
    while i < bytes.len() {
        while i < bytes.len() && !is_jwt_run_byte(bytes[i]) {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let start = i;
        i += 1;
        while i < bytes.len() && is_jwt_run_byte(bytes[i]) {
            i += 1;
        }
        let end = i;
        if run_count < 3 {
            runs[run_count] = (start, end);
            run_count += 1;
        } else {
            runs[0] = runs[1];
            runs[1] = runs[2];
            runs[2] = (start, end);
        }
        if run_count == 3 {
            let (r1s, r1e) = runs[0];
            let (r2s, r2e) = runs[1];
            let (r3s, r3e) = runs[2];
            if r1e + 1 == r2s && bytes[r1e] == b'.' && r2e + 1 == r3s && bytes[r2e] == b'.' {
                let mut ey_pos = r1s;
                let mut match_start = None;
                while ey_pos + 1 < r1e {
                    if lower(bytes[ey_pos]) == b'e' && lower(bytes[ey_pos + 1]) == b'y' {
                        if r1e - (ey_pos + 2) >= 10 {
                            match_start = Some(ey_pos);
                            break;
                        }
                    }
                    ey_pos += 1;
                }
                if let Some(match_start) = match_start {
                    if r2s + 2 <= r2e
                        && lower(bytes[r2s]) == b'e'
                        && lower(bytes[r2s + 1]) == b'y'
                        && r2e - (r2s + 2) >= 10
                        && r3e - r3s >= 10
                    {
                        out.push_str(&s[copied..match_start]);
                        out.push_str("[redacted-jwt]");
                        copied = r3e;
                        run_count = 0;
                        continue;
                    }
                }
            }
            runs[0] = runs[1];
            runs[1] = runs[2];
            run_count = 2;
        }
    }
    out.push_str(&s[copied..]);
    out
}

fn try_match_rule10(bytes: &[u8], i: usize) -> Option<usize> {
    if i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || b"._%+-".contains(&bytes[i - 1])) {
        return None;
    }
    if i >= bytes.len() {
        return None;
    }
    if !(bytes[i].is_ascii_alphanumeric() || b"._%+-".contains(&bytes[i])) {
        return None;
    }
    let mut j = i;
    while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || b"._%+-".contains(&bytes[j])) {
        j += 1;
    }
    if j >= bytes.len() || bytes[j] != b'@' {
        return None;
    }
    j += 1;
    let domain_start = j;
    while j < bytes.len()
        && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'.' || bytes[j] == b'-')
    {
        j += 1;
    }
    let domain_end = j;
    if domain_start == domain_end {
        return None;
    }
    let mut d = domain_end;
    while d > domain_start {
        d -= 1;
        if d > domain_start && bytes[d] == b'.' {
            let mut k = d + 1;
            while k < bytes.len() && bytes[k].is_ascii_alphabetic() {
                k += 1;
            }
            if k - (d + 1) >= 2 {
                return Some(k);
            }
        }
    }
    None
}

fn redact_string(s: &str) -> String {
    let mut out = s.to_string();
    out = replace_pattern(&out, "[redacted-private-key]", try_match_rule1);
    out = replace_pattern(&out, "[redacted-github-pat]", try_match_rule2);
    out = replace_pattern(&out, "[redacted-github-token]", try_match_rule3);
    out = replace_pattern(&out, "[redacted-bearer]", try_match_rule4);
    out = replace_pattern(&out, "[redacted-slack-token]", try_match_rule5);
    out = replace_pattern(&out, "[redacted-secret-key]", try_match_rule6);
    out = replace_pattern(&out, "[redacted-aws-key]", try_match_rule7);
    out = replace_pattern(&out, "[redacted-api-key]", try_match_rule8);
    out = redact_jwt(&out);
    out = replace_pattern(&out, "[redacted-email]", try_match_rule10);
    out
}

fn clone_value(
    value: &JsonValue,
    depth: usize,
    budget: &mut Budget,
) -> Result<JsonValue, &'static str> {
    if depth > MAX_DEPTH {
        return Err(UI_BOUNDS_EXCEEDED);
    }
    budget.nodes = budget.nodes.checked_add(1).ok_or(UI_BOUNDS_EXCEEDED)?;
    if budget.nodes > MAX_NODES {
        return Err(UI_BOUNDS_EXCEEDED);
    }

    match value {
        JsonValue::Null => Ok(JsonValue::Null),
        JsonValue::Bool(b) => Ok(JsonValue::Bool(*b)),
        JsonValue::Number(n) => {
            let lexeme = n;
            if lexeme.len() > MAX_NUM_BYTES {
                return Err(UI_BOUNDS_EXCEEDED);
            }
            account_bytes(budget, lexeme)?;
            json_number(lexeme, MAX_NUM_BYTES).map_err(|_| UI_BOUNDS_EXCEEDED)?;
            let val = lexeme.parse::<f64>().map_err(|_| UI_BOUNDS_EXCEEDED)?;
            if !val.is_finite() {
                return Err(UI_BOUNDS_EXCEEDED);
            }
            Ok(JsonValue::Number(lexeme.clone()))
        }
        JsonValue::String(s) => {
            account_bytes(budget, s)?;
            if contains_private_key_header(s) {
                return Err(UI_BOUNDS_EXCEEDED);
            }
            let redacted = redact_string(s);
            Ok(JsonValue::String(redacted))
        }
        JsonValue::Array(arr) => {
            if arr.len() > MAX_ITEMS {
                return Err(UI_BOUNDS_EXCEEDED);
            }
            for i in 0..arr.len() {
                let idx_str = i.to_string();
                account_bytes(budget, &idx_str)?;
            }
            let mut out = Vec::with_capacity(arr.len());
            for v in arr {
                let cloned = clone_value(v, depth + 1, budget)?;
                out.push(cloned);
            }
            Ok(JsonValue::Array(out))
        }
        JsonValue::Object(map) => {
            if map.len() > MAX_KEYS {
                return Err(UI_BOUNDS_EXCEEDED);
            }
            let mut seen = HashSet::with_capacity(map.len());
            let mut out = Vec::with_capacity(map.len());
            for (key, value) in map {
                if is_dangerous_key(key) {
                    return Err(UI_BOUNDS_EXCEEDED);
                }
                account_bytes(budget, key)?;
                if !seen.insert(key.clone()) {
                    return Err(UI_BOUNDS_EXCEEDED);
                }
                if redact_string(key) != *key {
                    return Err(UI_BOUNDS_EXCEEDED);
                }
                let cloned = clone_value(value, depth + 1, budget)?;
                let final_val = if let JsonValue::String(_) = cloned {
                    if let Some(alias) = neutral_alias(key) {
                        JsonValue::String(alias.to_string())
                    } else {
                        cloned
                    }
                } else {
                    cloned
                };
                out.push((key.clone(), final_val));
            }
            Ok(JsonValue::Object(out))
        }
    }
}

pub fn sanitize_jev_payload(
    state: &JsonValue,
    questions: &JsonValue,
) -> Result<JsonValue, &'static str> {
    match (state, questions) {
        (JsonValue::Object(_), JsonValue::Object(_)) => {}
        _ => return Err(UI_BOUNDS_EXCEEDED),
    }
    let mut budget = Budget { nodes: 0, bytes: 0 };
    let clean_state = clone_value(state, 1, &mut budget)?;
    let clean_questions = clone_value(questions, 1, &mut budget)?;
    let result = JsonValue::Object(vec![
        ("state".to_string(), clean_state),
        ("questions".to_string(), clean_questions),
    ]);
    canonical_len(&result, MAX_BYTES).map_err(|_| UI_BOUNDS_EXCEEDED)?;
    Ok(result)
}
