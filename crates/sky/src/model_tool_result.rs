// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

const DIAGNOSTIC_STREAM_BYTES: usize = 2048;
const DIAGNOSTIC_TOTAL_BYTES: usize = 4096;
const DIAGNOSTIC_REDACTED: &str = "[redacted diagnostic line]";
const HP_CHK_DIAGNOSTIC_KEYS: &[&str] = &["exit_code", "id", "passed", "diagnostic"];
const HP_DIAGNOSTIC_KEYS: &[&str] = &["stdout", "stderr", "truncated", "redacted", "untrusted"];

// Command output is untrusted. Suppression is conservative, not a general
// secret detector; the client's exact gateway credential guard still applies.
fn diagnostic_sensitive_line(line: &str) -> bool {
    if line.chars().any(|c| {
        (c.is_control() && c != '\t')
            || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    }) {
        return true;
    }
    let lower = line.to_ascii_lowercase();
    if [
        "authorization",
        "bearer",
        "api_key",
        "api-key",
        "apikey",
        "password",
        "passwd",
        "secret",
        "credential",
        "cookie",
        "token",
        "private key",
        "sk-",
        "ghp_",
        "github_pat_",
        "akia",
        "-----begin",
    ]
    .iter()
    .any(|pattern| lower.contains(pattern))
    {
        return true;
    }
    // Split assignment and traceback punctuation as well as whitespace so
    // paths such as File "/Users/...", path=/private/... and C:\... are hidden.
    line.split(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '"' | '\'' | '=' | ':' | '(' | ')' | '[' | ']' | '{' | '}' | ','
            )
    })
    .any(|part| part.starts_with('/') || part.starts_with('\\') || part.starts_with("~/"))
}

fn diagnostic_tail(raw: &str, budget: &mut usize) -> (String, bool, bool) {
    let mut redacted = false;
    let cleaned = raw
        .split('\n')
        .map(|line| {
            if diagnostic_sensitive_line(line) {
                redacted = true;
                DIAGNOSTIC_REDACTED
            } else {
                line
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    let limit = DIAGNOSTIC_STREAM_BYTES.min(*budget);
    let mut start = cleaned.len().saturating_sub(limit);
    while !cleaned.is_char_boundary(start) {
        start += 1;
    }
    let tail = cleaned[start..].to_string();
    *budget -= tail.len();
    (tail, start != 0, redacted)
}

fn project_check_diagnostic(
    command: &crate::json::JsonValue,
    budget: &mut usize,
) -> Result<crate::json::JsonValue, &'static str> {
    use crate::json::JsonValue as J;
    let fields = pp_obj_fields(command)?;
    let stdout = pr_field(fields, "stdout")?.as_str().ok_or(PROTOCOL_ERROR)?;
    let stderr = pr_field(fields, "stderr")?.as_str().ok_or(PROTOCOL_ERROR)?;
    let native_truncated = pr_bool(pr_field(fields, "output_truncated")?)?;
    let (stdout, out_truncated, out_redacted) = diagnostic_tail(stdout, budget);
    let (stderr, err_truncated, err_redacted) = diagnostic_tail(stderr, budget);
    Ok(J::Object(vec![
        ("stdout".into(), J::String(stdout)),
        ("stderr".into(), J::String(stderr)),
        (
            "truncated".into(),
            J::Bool(native_truncated || out_truncated || err_truncated),
        ),
        ("redacted".into(), J::Bool(out_redacted || err_redacted)),
        ("untrusted".into(), J::Bool(true)),
    ]))
}

fn hp_check_fields(
    value: &crate::json::JsonValue,
    max: usize,
) -> Result<&[(String, crate::json::JsonValue)], &'static str> {
    let entries = value.as_object().ok_or(PROTOCOL_ERROR)?;
    if entries.len() == HP_CHK_KEYS.len() {
        return pr_object(value, HP_CHK_KEYS, max);
    }
    let fields = pr_object(value, HP_CHK_DIAGNOSTIC_KEYS, max)?;
    if pr_bool(pr_field(fields, "passed")?)? {
        return Err(PROTOCOL_ERROR);
    }
    let diagnostic = pr_object(pr_field(fields, "diagnostic")?, HP_DIAGNOSTIC_KEYS, max)?;
    if !pr_bool(pr_field(diagnostic, "untrusted")?)? {
        return Err(PROTOCOL_ERROR);
    }
    pr_bool(pr_field(diagnostic, "truncated")?)?;
    pr_bool(pr_field(diagnostic, "redacted")?)?;
    for name in ["stdout", "stderr"] {
        let text = pr_string(pr_field(diagnostic, name)?, DIAGNOSTIC_STREAM_BYTES, max)?;
        if text.split('\n').any(diagnostic_sensitive_line) {
            return Err(PROTOCOL_ERROR);
        }
    }
    Ok(fields)
}

fn hp_diagnostic_bytes(fields: &[(String, crate::json::JsonValue)]) -> usize {
    pr_field(fields, "diagnostic")
        .ok()
        .map(|d| {
            ["stdout", "stderr"]
                .iter()
                .filter_map(|name| d.get(name).and_then(crate::json::JsonValue::as_str))
                .map(str::len)
                .sum()
        })
        .unwrap_or(0)
}

pub const PROTOCOL_ERROR: &str = "PROTOCOL_ERROR";
pub const CONTEXT_LIMIT: &str = "CONTEXT_LIMIT";
const HARD_MAX_BYTES: usize = crate::sealed::MAX_CONTEXT_BUDGET as usize;
const MAX_DEPTH: usize = 64;
#[inline]
fn validate_budget(max_bytes: usize) -> Result<(), &'static str> {
    if (1..=HARD_MAX_BYTES).contains(&max_bytes) {
        Ok(())
    } else {
        Err(PROTOCOL_ERROR)
    }
}
#[inline]
fn admit_raw_len(len: usize, remaining: usize) -> Result<(), &'static str> {
    if len > remaining || len > HARD_MAX_BYTES {
        Err(CONTEXT_LIMIT)
    } else {
        Ok(())
    }
}
pub fn json_number(text: &str, max_bytes: usize) -> Result<(), &'static str> {
    validate_budget(max_bytes)?;
    admit_raw_len(text.len(), max_bytes)?;
    validate_number_grammar(text.as_bytes())
}
fn validate_number_grammar(bytes: &[u8]) -> Result<(), &'static str> {
    if bytes.is_empty() {
        return Err(PROTOCOL_ERROR);
    }
    let mut i = 0;
    if bytes[0] == b'-' {
        i += 1;
        if i >= bytes.len() {
            return Err(PROTOCOL_ERROR);
        }
    }
    if bytes[i] == b'0' {
        i += 1;
    } else if bytes[i].is_ascii_digit() {
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
    } else {
        return Err(PROTOCOL_ERROR);
    }
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        if i >= bytes.len() || !bytes[i].is_ascii_digit() {
            return Err(PROTOCOL_ERROR);
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
    }
    if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
        i += 1;
        if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
            i += 1;
        }
        if i >= bytes.len() || !bytes[i].is_ascii_digit() {
            return Err(PROTOCOL_ERROR);
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
    }
    if i == bytes.len() {
        Ok(())
    } else {
        Err(PROTOCOL_ERROR)
    }
}
pub fn i32_exit(
    value: &crate::json::JsonValue,
    max_bytes: usize,
) -> Result<Option<i32>, &'static str> {
    validate_budget(max_bytes)?;
    match value {
        crate::json::JsonValue::Null => Ok(None),
        crate::json::JsonValue::Number(s) => {
            admit_raw_len(s.len(), max_bytes)?;
            let bytes = s.as_bytes();
            if bytes.is_empty() {
                return Err(PROTOCOL_ERROR);
            }
            let (is_neg, digits) = if bytes[0] == b'-' {
                (true, &bytes[1..])
            } else {
                (false, bytes)
            };
            if digits.is_empty() {
                return Err(PROTOCOL_ERROR);
            }
            if digits[0] == b'0' {
                if digits.len() != 1 {
                    return Err(PROTOCOL_ERROR);
                }
                return Ok(Some(0));
            }
            if !digits[0].is_ascii_digit() {
                return Err(PROTOCOL_ERROR);
            }
            let mut acc: i32 = 0;
            for &b in digits {
                if !b.is_ascii_digit() {
                    return Err(PROTOCOL_ERROR);
                }
                let d = (b - b'0') as i32;
                if is_neg {
                    acc = acc
                        .checked_mul(10)
                        .and_then(|v| v.checked_sub(d))
                        .ok_or(PROTOCOL_ERROR)?;
                } else {
                    acc = acc
                        .checked_mul(10)
                        .and_then(|v| v.checked_add(d))
                        .ok_or(PROTOCOL_ERROR)?;
                }
            }
            Ok(Some(acc))
        }
        _ => Err(PROTOCOL_ERROR),
    }
}
pub fn counter(
    value: &crate::json::JsonValue,
    max: u64,
    max_bytes: usize,
) -> Result<u64, &'static str> {
    validate_budget(max_bytes)?;
    match value {
        crate::json::JsonValue::Number(s) => {
            admit_raw_len(s.len(), max_bytes)?;
            let bytes = s.as_bytes();
            if bytes.is_empty() {
                return Err(PROTOCOL_ERROR);
            }
            if bytes[0] == b'0' {
                if bytes.len() != 1 {
                    return Err(PROTOCOL_ERROR);
                }
                return Ok(0);
            }
            if !bytes[0].is_ascii_digit() {
                return Err(PROTOCOL_ERROR);
            }
            let mut acc: u64 = 0;
            for &b in bytes {
                if !b.is_ascii_digit() {
                    return Err(PROTOCOL_ERROR);
                }
                let d = (b - b'0') as u64;
                acc = acc
                    .checked_mul(10)
                    .and_then(|v| v.checked_add(d))
                    .ok_or(PROTOCOL_ERROR)?;
            }
            if acc <= max {
                Ok(acc)
            } else {
                Err(PROTOCOL_ERROR)
            }
        }
        _ => Err(PROTOCOL_ERROR),
    }
}
pub fn wall_seconds(value: &crate::json::JsonValue, max_bytes: usize) -> Result<(), &'static str> {
    validate_budget(max_bytes)?;
    match value {
        crate::json::JsonValue::Number(s) => {
            admit_raw_len(s.len(), max_bytes)?;
            validate_number_grammar(s.as_bytes())?;
            let v: f64 = s.parse().map_err(|_| PROTOCOL_ERROR)?;
            if v.is_finite() && !v.is_sign_negative() {
                Ok(())
            } else if v.is_finite() && v == 0.0 {
                Ok(())
            } else {
                Err(PROTOCOL_ERROR)
            }
        }
        _ => Err(PROTOCOL_ERROR),
    }
}
pub fn escaped_len(text: &str, max_bytes: usize) -> Result<usize, &'static str> {
    validate_budget(max_bytes)?;
    admit_raw_len(text.len(), max_bytes)?;
    compute_escaped_len(text, max_bytes)
}
fn compute_escaped_len(s: &str, remaining: usize) -> Result<usize, &'static str> {
    crate::json::escaped_len(s, remaining).ok_or(CONTEXT_LIMIT)
}

pub fn canonical_len(
    value: &crate::json::JsonValue,
    max_bytes: usize,
) -> Result<usize, &'static str> {
    validate_budget(max_bytes)?;
    compute_canonical_len(value, 0, max_bytes)
}
fn compute_canonical_len(
    value: &crate::json::JsonValue,
    depth: usize,
    budget: usize,
) -> Result<usize, &'static str> {
    if depth > MAX_DEPTH {
        return Err(CONTEXT_LIMIT);
    }
    match value {
        crate::json::JsonValue::Null => {
            if budget < 4 {
                Err(CONTEXT_LIMIT)
            } else {
                Ok(4)
            }
        }
        crate::json::JsonValue::Bool(b) => {
            let cost = if *b { 4 } else { 5 };
            if budget < cost {
                Err(CONTEXT_LIMIT)
            } else {
                Ok(cost)
            }
        }
        crate::json::JsonValue::Number(s) => {
            admit_raw_len(s.len(), budget)?;
            validate_number_grammar(s.as_bytes())?;
            let cost = s.len();
            if budget < cost {
                Err(CONTEXT_LIMIT)
            } else {
                Ok(cost)
            }
        }
        crate::json::JsonValue::String(s) => {
            admit_raw_len(s.len(), budget)?;
            compute_escaped_len(s, budget)
        }
        crate::json::JsonValue::Array(items) => {
            let n = items.len();
            let min_cost = if n == 0 {
                2
            } else {
                2usize
                    .checked_add(2usize.checked_mul(n).ok_or(CONTEXT_LIMIT)?)
                    .and_then(|v| v.checked_sub(1))
                    .ok_or(CONTEXT_LIMIT)?
            };
            if min_cost > budget {
                return Err(CONTEXT_LIMIT);
            }
            if n == 0 {
                return Ok(2);
            }
            let mut total: usize = 1;
            let mut rem = budget.checked_sub(1).ok_or(CONTEXT_LIMIT)?;
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    total = total.checked_add(1).ok_or(CONTEXT_LIMIT)?;
                    rem = rem.checked_sub(1).ok_or(CONTEXT_LIMIT)?;
                }
                let cost = compute_canonical_len(item, depth + 1, rem)?;
                total = total.checked_add(cost).ok_or(CONTEXT_LIMIT)?;
                rem = rem.checked_sub(cost).ok_or(CONTEXT_LIMIT)?;
            }
            total = total.checked_add(1).ok_or(CONTEXT_LIMIT)?;
            if total > budget {
                Err(CONTEXT_LIMIT)
            } else {
                Ok(total)
            }
        }
        crate::json::JsonValue::Object(entries) => {
            let n = entries.len();
            let min_cost = if n == 0 {
                2
            } else {
                2usize
                    .checked_add(5usize.checked_mul(n).ok_or(CONTEXT_LIMIT)?)
                    .and_then(|v| v.checked_sub(1))
                    .ok_or(CONTEXT_LIMIT)?
            };
            if min_cost > budget {
                return Err(CONTEXT_LIMIT);
            }
            if n == 0 {
                return Ok(2);
            }
            let mut total: usize = 1;
            let mut rem = budget.checked_sub(1).ok_or(CONTEXT_LIMIT)?;
            for (idx, (key, val)) in entries.iter().enumerate() {
                if idx > 0 {
                    total = total.checked_add(1).ok_or(CONTEXT_LIMIT)?;
                    rem = rem.checked_sub(1).ok_or(CONTEXT_LIMIT)?;
                }
                admit_raw_len(key.len(), rem)?;
                let k_cost = compute_escaped_len(key, rem)?;
                total = total.checked_add(k_cost).ok_or(CONTEXT_LIMIT)?;
                rem = rem.checked_sub(k_cost).ok_or(CONTEXT_LIMIT)?;
                total = total.checked_add(1).ok_or(CONTEXT_LIMIT)?;
                rem = rem.checked_sub(1).ok_or(CONTEXT_LIMIT)?;
                let v_cost = compute_canonical_len(val, depth + 1, rem)?;
                total = total.checked_add(v_cost).ok_or(CONTEXT_LIMIT)?;
                rem = rem.checked_sub(v_cost).ok_or(CONTEXT_LIMIT)?;
            }
            total = total.checked_add(1).ok_or(CONTEXT_LIMIT)?;
            if total > budget {
                Err(CONTEXT_LIMIT)
            } else {
                Ok(total)
            }
        }
    }
}
type PRJValue = crate::json::JsonValue;
type PRJField<'a> = &'a [(String, PRJValue)];
fn pr_is_hex_lower(b: u8) -> bool {
    b.is_ascii_digit() || (b >= b'a' && b <= b'f')
}
fn pr_is_check_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'.' || b == b'-'
}
pub fn pr_object<'a>(
    value: &'a crate::json::JsonValue,
    fields: &[&str],
    max_bytes: usize,
) -> Result<&'a [(String, crate::json::JsonValue)], &'static str> {
    validate_budget(max_bytes)?;
    if fields.len() > 8 {
        return Err(PROTOCOL_ERROR);
    }
    for i in 0..fields.len() {
        for j in (i + 1)..fields.len() {
            if fields[i] == fields[j] {
                return Err(PROTOCOL_ERROR);
            }
        }
    }
    let entries = match value {
        PRJValue::Object(v) => v.as_slice(),
        _ => return Err(PROTOCOL_ERROR),
    };
    if entries.len() != fields.len() {
        return Err(PROTOCOL_ERROR);
    }
    for (k, _) in entries {
        admit_raw_len(k.len(), max_bytes)?;
    }
    for i in 0..entries.len() {
        let k1 = entries[i].0.as_str();
        let mut found = false;
        for &f in fields {
            if k1 == f {
                found = true;
                break;
            }
        }
        if !found {
            return Err(PROTOCOL_ERROR);
        }
        for j in (i + 1)..entries.len() {
            if k1 == entries[j].0.as_str() {
                return Err(PROTOCOL_ERROR);
            }
        }
    }
    for (_, v) in entries {
        match v {
            PRJValue::String(s) => admit_raw_len(s.len(), max_bytes)?,
            PRJValue::Number(n) => admit_raw_len(n.len(), max_bytes)?,
            _ => {}
        }
    }
    Ok(entries)
}
pub fn pr_field<'a>(
    object: &'a [(String, crate::json::JsonValue)],
    name: &str,
) -> Result<&'a crate::json::JsonValue, &'static str> {
    if object.len() > 8 {
        return Err(PROTOCOL_ERROR);
    }
    for (k, v) in object {
        if k.as_str() == name {
            return Ok(v);
        }
    }
    Err(PROTOCOL_ERROR)
}
pub fn pr_string<'a>(
    value: &'a crate::json::JsonValue,
    max_raw: usize,
    max_bytes: usize,
) -> Result<&'a str, &'static str> {
    validate_budget(max_bytes)?;
    let s = match value {
        PRJValue::String(s) => s.as_str(),
        _ => return Err(PROTOCOL_ERROR),
    };
    admit_raw_len(s.len(), max_bytes)?;
    if s.len() > max_raw {
        return Err(PROTOCOL_ERROR);
    }
    Ok(s)
}
pub fn pr_hex<'a>(
    value: &'a crate::json::JsonValue,
    max_bytes: usize,
) -> Result<&'a str, &'static str> {
    let s = pr_string(value, 64, max_bytes)?;
    if s.len() != 64 {
        return Err(PROTOCOL_ERROR);
    }
    for b in s.as_bytes() {
        if !pr_is_hex_lower(*b) {
            return Err(PROTOCOL_ERROR);
        }
    }
    Ok(s)
}
pub fn pr_id<'a>(
    value: &'a crate::json::JsonValue,
    max_bytes: usize,
) -> Result<&'a str, &'static str> {
    let s = pr_string(value, 256, max_bytes)?;
    match crate::tool_call_id::validate(s) {
        Ok(()) => Ok(s),
        Err(e) => {
            if e == CONTEXT_LIMIT {
                Err(CONTEXT_LIMIT)
            } else {
                Err(PROTOCOL_ERROR)
            }
        }
    }
}
pub fn pr_bool(value: &crate::json::JsonValue) -> Result<bool, &'static str> {
    match value {
        PRJValue::Bool(b) => Ok(*b),
        _ => Err(PROTOCOL_ERROR),
    }
}
pub fn pr_public_checks(public_checks: &[String], max_bytes: usize) -> Result<(), &'static str> {
    validate_budget(max_bytes)?;
    if public_checks.len() > 64 {
        return Err(PROTOCOL_ERROR);
    }
    for check in public_checks {
        let len = check.len();
        admit_raw_len(len, max_bytes)?;
        if len == 0 || len > 128 {
            return Err(PROTOCOL_ERROR);
        }
    }
    for i in 0..public_checks.len() {
        let c1 = public_checks[i].as_str();
        for b in c1.as_bytes() {
            if !pr_is_check_char(*b) {
                return Err(PROTOCOL_ERROR);
            }
        }
        for j in (i + 1)..public_checks.len() {
            if c1 == public_checks[j].as_str() {
                return Err(PROTOCOL_ERROR);
            }
        }
    }
    Ok(())
}
type PCJ = crate::json::JsonValue;
const COMMAND_KEYS: [&str; 6] = [
    "exit_code",
    "timed_out",
    "wall_seconds",
    "stdout",
    "stderr",
    "output_truncated",
];
const RECEIPT_KEYS: [&str; 8] = [
    "contract_digest",
    "operator_sha256",
    "id",
    "effective_argv",
    "revision",
    "capability",
    "command",
    "passed",
];
fn pc_hex_str(s: &str) -> Result<(), &'static str> {
    if s.len() != 64 {
        return Err(PROTOCOL_ERROR);
    }
    for &b in s.as_bytes() {
        let is_hex = (b >= b'0' && b <= b'9') || (b >= b'a' && b <= b'f');
        if !is_hex {
            return Err(PROTOCOL_ERROR);
        }
    }
    Ok(())
}
fn pc_argv_preflight(val: &PCJ, max_bytes: usize) -> Result<&[PCJ], &'static str> {
    let arr = match val {
        PCJ::Array(a) => a.as_slice(),
        _ => return Err(PROTOCOL_ERROR),
    };
    let n = arr.len();
    if n == 0 || n > 64 {
        return Err(PROTOCOL_ERROR);
    }
    let min_cost = 2usize
        .checked_add(n.checked_mul(2).ok_or(CONTEXT_LIMIT)?)
        .ok_or(CONTEXT_LIMIT)?
        .checked_sub(1)
        .ok_or(CONTEXT_LIMIT)?;
    if min_cost > max_bytes || min_cost > HARD_MAX_BYTES {
        return Err(CONTEXT_LIMIT);
    }
    for item in arr {
        let s = match item {
            PCJ::String(s) => s.as_str(),
            _ => return Err(PROTOCOL_ERROR),
        };
        let raw_len = s.len();
        admit_raw_len(raw_len, max_bytes)?;
        if raw_len == 0 || raw_len > 32000 {
            return Err(PROTOCOL_ERROR);
        }
    }
    Ok(arr)
}
fn pc_command_shape(value: &PCJ, max_bytes: usize) -> Result<(), &'static str> {
    let pairs = pr_object(value, &COMMAND_KEYS, max_bytes)?;
    let exit_val = pr_field(pairs, "exit_code")?;
    match exit_val {
        PCJ::Null => {}
        PCJ::Number(n) => {
            admit_raw_len(n.len(), max_bytes)?;
        }
        _ => return Err(PROTOCOL_ERROR),
    }
    let timed_out = pr_field(pairs, "timed_out")?;
    match timed_out {
        PCJ::Bool(_) => {}
        _ => return Err(PROTOCOL_ERROR),
    }
    let wall_sec = pr_field(pairs, "wall_seconds")?;
    match wall_sec {
        PCJ::Number(n) => {
            admit_raw_len(n.len(), max_bytes)?;
        }
        _ => return Err(PROTOCOL_ERROR),
    }
    let stdout_val = pr_field(pairs, "stdout")?;
    match stdout_val {
        PCJ::String(s) => {
            admit_raw_len(s.len(), max_bytes)?;
        }
        _ => return Err(PROTOCOL_ERROR),
    }
    let stderr_val = pr_field(pairs, "stderr")?;
    match stderr_val {
        PCJ::String(s) => {
            admit_raw_len(s.len(), max_bytes)?;
        }
        _ => return Err(PROTOCOL_ERROR),
    }
    let out_trunc = pr_field(pairs, "output_truncated")?;
    match out_trunc {
        PCJ::Bool(_) => {}
        _ => return Err(PROTOCOL_ERROR),
    }
    Ok(())
}
fn pc_receipt_shape(value: &PCJ, max_bytes: usize) -> Result<(), &'static str> {
    let pairs = pr_object(value, &RECEIPT_KEYS, max_bytes)?;
    for &key in &["contract_digest", "operator_sha256", "revision"] {
        let f = pr_field(pairs, key)?;
        match f {
            PCJ::String(s) => {
                admit_raw_len(s.len(), max_bytes)?;
                if s.len() != 64 {
                    return Err(PROTOCOL_ERROR);
                }
            }
            _ => return Err(PROTOCOL_ERROR),
        }
    }
    let id_f = pr_field(pairs, "id")?;
    match id_f {
        PCJ::String(s) => {
            admit_raw_len(s.len(), max_bytes)?;
            if s.is_empty() || s.len() > 128 {
                return Err(PROTOCOL_ERROR);
            }
        }
        _ => return Err(PROTOCOL_ERROR),
    }
    let cap_f = pr_field(pairs, "capability")?;
    match cap_f {
        PCJ::String(s) => {
            admit_raw_len(s.len(), max_bytes)?;
        }
        _ => return Err(PROTOCOL_ERROR),
    }
    let passed_f = pr_field(pairs, "passed")?;
    match passed_f {
        PCJ::Bool(_) => {}
        _ => return Err(PROTOCOL_ERROR),
    }
    let argv_f = pr_field(pairs, "effective_argv")?;
    let _ = pc_argv_preflight(argv_f, max_bytes)?;
    let cmd_f = pr_field(pairs, "command")?;
    pc_command_shape(cmd_f, max_bytes)?;
    Ok(())
}
fn pc_receipt_semantics(
    pairs: &[(String, PCJ)],
    expected_id: &str,
    outer_revision: &str,
    bound: usize,
) -> Result<(), &'static str> {
    let cd_f = pr_field(pairs, "contract_digest")?;
    pc_hex_str(pr_string(cd_f, 64, bound)?)?;
    let op_f = pr_field(pairs, "operator_sha256")?;
    pc_hex_str(pr_string(op_f, 64, bound)?)?;
    let rev_f = pr_field(pairs, "revision")?;
    let rev_s = pr_string(rev_f, 64, bound)?;
    if rev_s != outer_revision {
        return Err(PROTOCOL_ERROR);
    }
    let id_f = pr_field(pairs, "id")?;
    let id_s = pr_string(id_f, 128, bound)?;
    if id_s != expected_id {
        return Err(PROTOCOL_ERROR);
    }
    let cap_f = pr_field(pairs, "capability")?;
    let cap_s = pr_string(
        cap_f,
        crate::checks::LOCAL_CHECK_CAPABILITY.len().max(19),
        bound,
    )?;
    if cap_s != crate::checks::LOCAL_CHECK_CAPABILITY && cap_s != "native-rootless-oci" {
        return Err(PROTOCOL_ERROR);
    }
    let argv_f = pr_field(pairs, "effective_argv")?;
    let argv_slice = match argv_f {
        PCJ::Array(a) => a.as_slice(),
        _ => return Err(PROTOCOL_ERROR),
    };
    for arg in argv_slice {
        let s = pr_string(arg, 32000, bound)?;
        if s.as_bytes().contains(&0) {
            return Err(PROTOCOL_ERROR);
        }
    }
    let cmd_f = pr_field(pairs, "command")?;
    let cmd_exit = pr_command(cmd_f, bound)?;
    let cmd_pairs = match cmd_f {
        PCJ::Object(p) => p.as_slice(),
        _ => return Err(PROTOCOL_ERROR),
    };
    let timed_out = pr_bool(pr_field(cmd_pairs, "timed_out")?)?;
    let passed = pr_bool(pr_field(pairs, "passed")?)?;
    let capture_limited = pr_bool(pr_field(cmd_pairs, "output_truncated")?)?;
    let expected_passed = cmd_exit == Some(0) && !timed_out && !capture_limited;
    if passed != expected_passed {
        return Err(PROTOCOL_ERROR);
    }
    Ok(())
}
pub fn pr_command(value: &PCJ, max_bytes: usize) -> Result<Option<i32>, &'static str> {
    validate_budget(max_bytes)?;
    pc_command_shape(value, max_bytes)?;
    let clen = canonical_len(value, max_bytes)?;
    if clen > max_bytes {
        return Err(CONTEXT_LIMIT);
    }
    let pairs = match value {
        PCJ::Object(p) => p.as_slice(),
        _ => return Err(PROTOCOL_ERROR),
    };
    let exit_code = i32_exit(pr_field(pairs, "exit_code")?, max_bytes)?;
    let _ = pr_bool(pr_field(pairs, "timed_out")?)?;
    wall_seconds(pr_field(pairs, "wall_seconds")?, max_bytes)?;
    let _ = pr_string(pr_field(pairs, "stdout")?, HARD_MAX_BYTES, max_bytes)?;
    let _ = pr_string(pr_field(pairs, "stderr")?, HARD_MAX_BYTES, max_bytes)?;
    let _ = pr_bool(pr_field(pairs, "output_truncated")?)?;
    Ok(exit_code)
}
pub fn pr_receipts(
    value: &PCJ,
    public_checks: &[String],
    revision: &str,
    max_bytes: usize,
) -> Result<(), &'static str> {
    validate_budget(max_bytes)?;
    pr_public_checks(public_checks, max_bytes)?;
    admit_raw_len(revision.len(), max_bytes)?;
    pc_hex_str(revision)?;
    let arr = match value {
        PCJ::Array(a) => a.as_slice(),
        _ => return Err(PROTOCOL_ERROR),
    };
    let n = arr.len();
    if n != public_checks.len() || n > 64 {
        return Err(PROTOCOL_ERROR);
    }
    let preflight_min = if n == 0 {
        2usize
    } else {
        2usize
            .checked_add(n.checked_mul(2).ok_or(CONTEXT_LIMIT)?)
            .ok_or(CONTEXT_LIMIT)?
            .checked_sub(1)
            .ok_or(CONTEXT_LIMIT)?
    };
    if preflight_min > max_bytes || preflight_min > HARD_MAX_BYTES {
        return Err(CONTEXT_LIMIT);
    }
    let framing_cost = if n == 0 {
        2usize
    } else {
        2usize.checked_add(n - 1).ok_or(CONTEXT_LIMIT)?
    };
    if framing_cost > max_bytes {
        return Err(CONTEXT_LIMIT);
    }
    let mut remaining = max_bytes - framing_cost;
    for i in 0..n {
        let item = &arr[i];
        if remaining == 0 {
            return Err(CONTEXT_LIMIT);
        }
        pc_receipt_shape(item, remaining)?;
        let item_len = canonical_len(item, remaining)?;
        if item_len > remaining {
            return Err(CONTEXT_LIMIT);
        }
        remaining -= item_len;
        let pairs = match item {
            PCJ::Object(p) => p.as_slice(),
            _ => return Err(PROTOCOL_ERROR),
        };
        pc_receipt_semantics(pairs, public_checks[i].as_str(), revision, max_bytes)?;
    }
    Ok(())
}
fn tp_str_len(
    v: &crate::json::JsonValue,
    max_len: usize,
    max_bytes: usize,
) -> Result<&str, &'static str> {
    let s = pr_string(v, max_len, max_bytes)?;
    admit_raw_len(s.len(), max_bytes)?;
    Ok(s)
}
fn tp_hash_shape(v: &crate::json::JsonValue, max_bytes: usize) -> Result<(), &'static str> {
    match v {
        crate::json::JsonValue::Null => Ok(()),
        crate::json::JsonValue::String(s) => {
            admit_raw_len(s.len(), max_bytes)?;
            if s.len() == 64 {
                Ok(())
            } else {
                Err(PROTOCOL_ERROR)
            }
        }
        _ => Err(PROTOCOL_ERROR),
    }
}
fn tp_check_min_arr(len: usize, max_bytes: usize) -> Result<(), &'static str> {
    let min_b = if len == 0 { 2 } else { 2 + 2 * len - 1 };
    admit_raw_len(min_b, max_bytes)
}
fn tp_check_min_obj(len: usize, max_bytes: usize) -> Result<(), &'static str> {
    let min_b = if len == 0 { 2 } else { 2 + 5 * len - 1 };
    admit_raw_len(min_b, max_bytes)
}
pub fn rt_task_action(
    arguments: &crate::json::JsonValue,
    max_bytes: usize,
) -> Result<&str, &'static str> {
    validate_budget(max_bytes)?;
    let entries = match arguments {
        crate::json::JsonValue::Object(map) => map.as_slice(),
        _ => return Err(PROTOCOL_ERROR),
    };
    if entries.is_empty() || entries.len() > 3 {
        return Err(PROTOCOL_ERROR);
    }
    tp_check_min_obj(entries.len(), max_bytes)?;
    for (k, v) in entries {
        admit_raw_len(k.len(), max_bytes)?;
        match v {
            crate::json::JsonValue::String(s) => admit_raw_len(s.len(), max_bytes)?,
            crate::json::JsonValue::Number(n) => admit_raw_len(n.len(), max_bytes)?,
            _ => (),
        }
    }
    let mut has_act = false;
    let mut has_txt = false;
    let mut has_off = false;
    let mut act_val: Option<&crate::json::JsonValue> = None;
    let mut off_val: Option<&crate::json::JsonValue> = None;
    for (k, v) in entries {
        match k.as_str() {
            "action" => {
                if has_act {
                    return Err(PROTOCOL_ERROR);
                }
                has_act = true;
                act_val = Some(v);
            }
            "text" => {
                if has_txt {
                    return Err(PROTOCOL_ERROR);
                }
                has_txt = true;
                match v {
                    crate::json::JsonValue::String(_) => (),
                    _ => return Err(PROTOCOL_ERROR),
                }
            }
            "offset" => {
                if has_off {
                    return Err(PROTOCOL_ERROR);
                }
                has_off = true;
                off_val = Some(v);
            }
            _ => return Err(PROTOCOL_ERROR),
        }
    }
    let act_node = match act_val {
        Some(v) => v,
        None => return Err(PROTOCOL_ERROR),
    };
    let act_str = pr_string(act_node, 32, max_bytes)?;
    if let Some(o) = off_val {
        let _ = counter(o, u64::MAX, max_bytes)?;
    }
    match act_str {
        "status" | "diff" | "finish" | "request_context" | "blocked" => Ok(act_str),
        _ => Err(PROTOCOL_ERROR),
    }
}
fn tp_base_fields<'a>(
    fields: &'a [(String, crate::json::JsonValue)],
    max_bytes: usize,
) -> Result<(), &'static str> {
    let id = pr_field(fields, "id")?;
    let _ = tp_str_len(id, 256, max_bytes)?;
    let ok = pr_field(fields, "ok")?;
    if !pr_bool(ok)? {
        return Err(PROTOCOL_ERROR);
    }
    let rev = pr_field(fields, "revision")?;
    let rev_str = tp_str_len(rev, 64, max_bytes)?;
    if rev_str.len() != 64 {
        return Err(PROTOCOL_ERROR);
    }
    Ok(())
}
pub fn rt_task_shape(
    action: &str,
    result: &crate::json::JsonValue,
    max_bytes: usize,
) -> Result<(), &'static str> {
    validate_budget(max_bytes)?;
    match action {
        "status" => {
            const K: [&str; 6] = [
                "changed_files",
                "fresh_reads",
                "id",
                "ok",
                "revision",
                "tool_calls_used",
            ];
            let fields = pr_object(result, &K, max_bytes)?;
            tp_base_fields(fields, max_bytes)?;
            let fr = pr_field(fields, "fresh_reads")?;
            let fr_map = match fr {
                crate::json::JsonValue::Object(m) => m.as_slice(),
                _ => return Err(PROTOCOL_ERROR),
            };
            if fr_map.len() > 192 {
                return Err(PROTOCOL_ERROR);
            }
            tp_check_min_obj(fr_map.len(), max_bytes)?;
            for (p, h) in fr_map {
                admit_raw_len(p.len(), max_bytes)?;
                if p.len() > 240 {
                    return Err(PROTOCOL_ERROR);
                }
                match h {
                    crate::json::JsonValue::String(hs) => {
                        admit_raw_len(hs.len(), max_bytes)?;
                        if hs.len() != 64 {
                            return Err(PROTOCOL_ERROR);
                        }
                    }
                    _ => return Err(PROTOCOL_ERROR),
                }
            }
            for i in 0..fr_map.len() {
                for j in (i + 1)..fr_map.len() {
                    if fr_map[i].0 == fr_map[j].0 {
                        return Err(PROTOCOL_ERROR);
                    }
                }
            }
            let cf = pr_field(fields, "changed_files")?;
            let cf_arr = match cf {
                crate::json::JsonValue::Array(a) => a.as_slice(),
                _ => return Err(PROTOCOL_ERROR),
            };
            if cf_arr.len() > 192 {
                return Err(PROTOCOL_ERROR);
            }
            tp_check_min_arr(cf_arr.len(), max_bytes)?;
            for item in cf_arr {
                let _ = tp_str_len(item, 240, max_bytes)?;
            }
            let tcu = pr_field(fields, "tool_calls_used")?;
            match tcu {
                crate::json::JsonValue::Number(raw) => {
                    admit_raw_len(raw.len(), max_bytes)?;
                    Ok(())
                }
                _ => Err(PROTOCOL_ERROR),
            }
        }
        "diff" => {
            const K: [&str; 6] = ["diffs", "id", "ok", "revision", "text", "truncated"];
            let fields = pr_object(result, &K, max_bytes)?;
            tp_base_fields(fields, max_bytes)?;
            let text = pr_field(fields, "text")?;
            let _ = tp_str_len(text, 48000, max_bytes)?;
            let trunc = pr_field(fields, "truncated")?;
            let _ = pr_bool(trunc)?;
            let diffs = pr_field(fields, "diffs")?;
            let diffs_arr = match diffs {
                crate::json::JsonValue::Array(a) => a.as_slice(),
                _ => return Err(PROTOCOL_ERROR),
            };
            if diffs_arr.len() > 192 {
                return Err(PROTOCOL_ERROR);
            }
            tp_check_min_arr(diffs_arr.len(), max_bytes)?;
            const DK: [&str; 4] = ["action", "current", "original", "path"];
            for item in diffs_arr {
                let df = pr_object(item, &DK, max_bytes)?;
                let p = pr_field(df, "path")?;
                let _ = tp_str_len(p, 240, max_bytes)?;
                let act = pr_field(df, "action")?;
                let _ = tp_str_len(act, 16, max_bytes)?;
                let orig = pr_field(df, "original")?;
                tp_hash_shape(orig, max_bytes)?;
                let curr = pr_field(df, "current")?;
                tp_hash_shape(curr, max_bytes)?;
            }
            Ok(())
        }
        "finish" => {
            const K: [&str; 5] = ["acceptance", "id", "ok", "revision", "status"];
            let fields = pr_object(result, &K, max_bytes)?;
            tp_base_fields(fields, max_bytes)?;
            let status = pr_field(fields, "status")?;
            let _ = tp_str_len(status, 32, max_bytes)?;
            let acc = pr_field(fields, "acceptance")?;
            let _ = tp_str_len(acc, 32, max_bytes)?;
            Ok(())
        }
        "request_context" | "blocked" => {
            const K: [&str; 5] = ["id", "ok", "revision", "status", "text"];
            let fields = pr_object(result, &K, max_bytes)?;
            tp_base_fields(fields, max_bytes)?;
            let status = pr_field(fields, "status")?;
            let _ = tp_str_len(status, 32, max_bytes)?;
            let text = pr_field(fields, "text")?;
            let _ = tp_str_len(text, 16000, max_bytes)?;
            Ok(())
        }
        _ => Err(PROTOCOL_ERROR),
    }
}
type RVJ = crate::json::JsonValue;
#[derive(Copy, Clone, PartialEq, Eq)]
enum RvTool {
    CodeRead,
    CodeSearch,
    CodeChange,
    CodeWrite,
    CodeRun,
    CodeVerify,
    CodeTask,
    CodeUi,
    CodeTools,
    Compute,
}
fn rv_tool(name: &str) -> Result<RvTool, &'static str> {
    match name {
        "code_read" => Ok(RvTool::CodeRead),
        "code_search" => Ok(RvTool::CodeSearch),
        "code_change" => Ok(RvTool::CodeChange),
        "code_write" => Ok(RvTool::CodeWrite),
        "code_run" => Ok(RvTool::CodeRun),
        "code_verify" => Ok(RvTool::CodeVerify),
        "code_task" => Ok(RvTool::CodeTask),
        "code_ui" => Ok(RvTool::CodeUi),
        "code_tools" => Ok(RvTool::CodeTools),
        "code_compute" => Ok(RvTool::Compute),
        "code_browser" => Ok(RvTool::CodeUi),
        "code_computer" => Ok(RvTool::CodeUi),
        _ => Err(PROTOCOL_ERROR),
    }
}

fn rv_ui_kind(name: &str) -> Option<crate::ui_guard::UiKind> {
    match name {
        "code_browser" => Some(crate::ui_guard::UiKind::Browser),
        "code_computer" => Some(crate::ui_guard::UiKind::Computer),
        _ => None,
    }
}
pub(crate) fn rv_code(code: &str) -> bool {
    matches!(
        code,
        "INVALID_REQUEST"
            | "INVALID_ARGUMENTS"
            | "BUDGET_EXHAUSTED"
            | "SESSION_TERMINAL"
            | "INTEGRITY_ERROR"
            | "TOOL_UNAVAILABLE"
            | "FILE_NOT_FOUND"
            | "FILE_EXISTS"
            | "MUTATION_ERROR"
            | "SIZE_LIMIT"
            | "INVALID_UTF8"
            | "PATCH_NOT_UNIQUE"
            | "DENIED"
            | "PATH_DENIED"
            | "READ_FAILED"
            | "STALE_READ"
            | "SOURCE_CHANGED"
            | "WRITE_DENIED"
            | "CHANGE_FAILED"
            | "COMMAND_DENIED"
            | "COMMAND_FAILED"
            | crate::checks::CHECK_BACKEND_FAILED
            | crate::checks::CHECK_EXECUTABLE_MISSING
            | "UNSUPPORTED_COMMAND_CAPABILITY"
            | "CANCELLED"
            | "INTERNAL_ERROR"
            | "INTERNAL_RESPONSE"
    )
}
fn rv_chars_at_most(s: &str, limit: usize) -> bool {
    let mut count = 0usize;
    for _ in s.chars() {
        count += 1;
        if count > limit {
            return false;
        }
    }
    true
}
fn rv_str_len(v: &RVJ) -> Result<usize, &'static str> {
    match v {
        RVJ::String(s) => Ok(s.len()),
        _ => Err(PROTOCOL_ERROR),
    }
}
fn rv_tool_call_id(id: &str) -> Result<(), &'static str> {
    match crate::tool_call_id::validate(id) {
        Ok(()) => Ok(()),
        Err(e) if e == CONTEXT_LIMIT => Err(CONTEXT_LIMIT),
        Err(_) => Err(PROTOCOL_ERROR),
    }
}
const RV_F_READ: &[&str] = &[
    "id",
    "ok",
    "path",
    "sha256",
    "text",
    "truncated",
    "revision",
];
const RV_F_READ_PAGE: &[&str] = &[
    "id",
    "ok",
    "path",
    "sha256",
    "text",
    "truncated",
    "revision",
    "next",
];
const RV_F_SEARCH_SKIPPED: &[&str] = &[
    "id",
    "ok",
    "text",
    "truncated",
    "revision",
    "skipped_non_utf8",
];
const RV_F_SEARCH: &[&str] = &["id", "ok", "text", "truncated", "revision"];
const RV_F_CHANGE: &[&str] = &[
    "id",
    "ok",
    "path",
    "action",
    "write_verified",
    "sha256",
    "revision",
];
const RV_F_RUN: &[&str] = &["id", "ok", "command", "revision", "capability"];
const RV_F_VERIFY: &[&str] = &["id", "ok", "checks", "revision", "capability"];
const RV_F_ERR4: &[&str] = &["id", "ok", "code", "message"];
const RV_F_RUN_ERR7: &[&str] = &[
    "id",
    "ok",
    "code",
    "message",
    "command",
    "revision",
    "capability",
];
const RV_F_T_STATUS: &[&str] = &[
    "id",
    "ok",
    "revision",
    "fresh_reads",
    "changed_files",
    "tool_calls_used",
];
const RV_F_T_DIFF: &[&str] = &["id", "ok", "diffs", "text", "truncated", "revision"];
const RV_F_T_FINISH: &[&str] = &["id", "ok", "status", "acceptance", "revision"];
const RV_F_T_REQ_CTX: &[&str] = &["id", "ok", "status", "text", "revision"];
const RV_F_T_BLOCKED: &[&str] = &["id", "ok", "status", "text", "revision"];
pub fn validate(
    call: &crate::stream_turn::ToolCall,
    result: &RVJ,
    public_checks: &[String],
    max_bytes: usize,
) -> Result<(), &'static str> {
    validate_budget(max_bytes)?;
    if call.name == "code_compute" && result.get("ok").and_then(RVJ::as_bool) == Some(true) {
        rv_tool_call_id(&call.id)?;
        pr_public_checks(public_checks, max_bytes)?;
        canonical_len(result, max_bytes)?;
        return crate::model_compute::validate_success(call, result);
    }
    if call.name == "code_tools" {
        validate_budget(max_bytes)?;
        rv_tool_call_id(&call.id)?;
        pr_public_checks(public_checks, max_bytes)?;
        return crate::model_economy::validate_load(call, result, max_bytes);
    }
    let tool = rv_tool(&call.name)?;
    admit_raw_len(call.id.len(), max_bytes)?;
    if call.id.len() > 256 {
        return Err(PROTOCOL_ERROR);
    }
    rv_tool_call_id(&call.id)?;
    pr_public_checks(public_checks, max_bytes)?;
    let root_kvs = match result {
        RVJ::Object(entries) => {
            let len = entries.len();
            if !(4..=7).contains(&len) && !(call.name == "code_read" && len == 8) {
                return Err(PROTOCOL_ERROR);
            }
            for (k, v) in entries.iter() {
                admit_raw_len(k.len(), max_bytes)?;
                match v {
                    RVJ::String(s) => admit_raw_len(s.len(), max_bytes)?,
                    RVJ::Number(n) => admit_raw_len(n.len(), max_bytes)?,
                    _ => {}
                }
            }
            entries.as_slice()
        }
        _ => return Err(PROTOCOL_ERROR),
    };
    let is_ok = pr_bool(pr_field(root_kvs, "ok")?)?;
    if let Some(kind) = rv_ui_kind(&call.name) {
        let code_str = pr_field(root_kvs, "code").ok().and_then(|v| v.as_str());
        let is_compact_error =
            !is_ok && code_str.map_or(false, |c| c.starts_with("UI_") || c == "INVALID_ARGUMENTS");
        if is_ok || is_compact_error {
            canonical_len(result, max_bytes)?;
            return crate::ui_guard::validate_tool_result(&call.id, kind, result)
                .map_err(|_| PROTOCOL_ERROR);
        }
    }
    let mut task_act: Option<&str> = None;
    if is_ok {
        match tool {
            RvTool::CodeRead => {
                let fields = if result.get("next").is_some() {
                    RV_F_READ_PAGE
                } else {
                    RV_F_READ
                };
                let kvs = pr_object(result, fields, max_bytes)?;
                let id_len = rv_str_len(pr_field(kvs, "id")?)?;
                admit_raw_len(id_len, max_bytes)?;
                if id_len > 256 {
                    return Err(PROTOCOL_ERROR);
                }
                let p_len = rv_str_len(pr_field(kvs, "path")?)?;
                admit_raw_len(p_len, max_bytes)?;
                if p_len > 240 {
                    return Err(PROTOCOL_ERROR);
                }
                let sha_len = rv_str_len(pr_field(kvs, "sha256")?)?;
                admit_raw_len(sha_len, max_bytes)?;
                if sha_len != 64 {
                    return Err(PROTOCOL_ERROR);
                }
                let t_len = rv_str_len(pr_field(kvs, "text")?)?;
                admit_raw_len(t_len, max_bytes)?;
                if t_len > 48000 {
                    return Err(PROTOCOL_ERROR);
                }
                let _ = pr_bool(pr_field(kvs, "truncated")?)?;
                let rev_len = rv_str_len(pr_field(kvs, "revision")?)?;
                admit_raw_len(rev_len, max_bytes)?;
                if rev_len != 64 {
                    return Err(PROTOCOL_ERROR);
                }
            }
            RvTool::CodeSearch => {
                let fields = if let Some(skipped) = result.get("skipped_non_utf8") {
                    let count = skipped.as_u64().ok_or(PROTOCOL_ERROR)?;
                    if count == 0 || count > crate::candidate_delivery::MAX_FILES as u64 {
                        return Err(PROTOCOL_ERROR);
                    }
                    RV_F_SEARCH_SKIPPED
                } else {
                    RV_F_SEARCH
                };
                let kvs = pr_object(result, fields, max_bytes)?;
                let id_len = rv_str_len(pr_field(kvs, "id")?)?;
                admit_raw_len(id_len, max_bytes)?;
                if id_len > 256 {
                    return Err(PROTOCOL_ERROR);
                }
                let t_len = rv_str_len(pr_field(kvs, "text")?)?;
                admit_raw_len(t_len, max_bytes)?;
                if t_len > 48000 {
                    return Err(PROTOCOL_ERROR);
                }
                let _ = pr_bool(pr_field(kvs, "truncated")?)?;
                let rev_len = rv_str_len(pr_field(kvs, "revision")?)?;
                admit_raw_len(rev_len, max_bytes)?;
                if rev_len != 64 {
                    return Err(PROTOCOL_ERROR);
                }
            }
            RvTool::CodeChange | RvTool::CodeWrite => {
                let kvs = pr_object(result, RV_F_CHANGE, max_bytes)?;
                let id_len = rv_str_len(pr_field(kvs, "id")?)?;
                admit_raw_len(id_len, max_bytes)?;
                if id_len > 256 {
                    return Err(PROTOCOL_ERROR);
                }
                let p_len = rv_str_len(pr_field(kvs, "path")?)?;
                admit_raw_len(p_len, max_bytes)?;
                if p_len > 240 {
                    return Err(PROTOCOL_ERROR);
                }
                let act_len = rv_str_len(pr_field(kvs, "action")?)?;
                admit_raw_len(act_len, max_bytes)?;
                let _ = pr_bool(pr_field(kvs, "write_verified")?)?;
                match pr_field(kvs, "sha256")? {
                    RVJ::Null => {}
                    RVJ::String(s) => {
                        admit_raw_len(s.len(), max_bytes)?;
                        if s.len() != 64 {
                            return Err(PROTOCOL_ERROR);
                        }
                    }
                    _ => return Err(PROTOCOL_ERROR),
                }
                let rev_len = rv_str_len(pr_field(kvs, "revision")?)?;
                admit_raw_len(rev_len, max_bytes)?;
                if rev_len != 64 {
                    return Err(PROTOCOL_ERROR);
                }
            }
            RvTool::CodeRun => {
                let kvs = pr_object(result, RV_F_RUN, max_bytes)?;
                let id_len = rv_str_len(pr_field(kvs, "id")?)?;
                admit_raw_len(id_len, max_bytes)?;
                if id_len > 256 {
                    return Err(PROTOCOL_ERROR);
                }
                let cmd = pr_field(kvs, "command")?;
                let _ = pc_command_shape(cmd, max_bytes)?;
                let rev_len = rv_str_len(pr_field(kvs, "revision")?)?;
                admit_raw_len(rev_len, max_bytes)?;
                if rev_len != 64 {
                    return Err(PROTOCOL_ERROR);
                }
                let cap_len = rv_str_len(pr_field(kvs, "capability")?)?;
                admit_raw_len(cap_len, max_bytes)?;
            }
            RvTool::CodeVerify => {
                let kvs = pr_object(result, RV_F_VERIFY, max_bytes)?;
                let id_len = rv_str_len(pr_field(kvs, "id")?)?;
                admit_raw_len(id_len, max_bytes)?;
                if id_len > 256 {
                    return Err(PROTOCOL_ERROR);
                }
                let chk_arr = match pr_field(kvs, "checks")? {
                    RVJ::Array(a) => a.as_slice(),
                    _ => return Err(PROTOCOL_ERROR),
                };
                let n = chk_arr.len();
                if n != public_checks.len() {
                    return Err(PROTOCOL_ERROR);
                }
                let min_canon = if n == 0 {
                    2usize
                } else {
                    2usize.checked_add(2 * n - 1).ok_or(CONTEXT_LIMIT)?
                };
                if min_canon > max_bytes {
                    return Err(CONTEXT_LIMIT);
                }
                for item in chk_arr {
                    let _ = pc_receipt_shape(item, max_bytes)?;
                }
                let rev_len = rv_str_len(pr_field(kvs, "revision")?)?;
                admit_raw_len(rev_len, max_bytes)?;
                if rev_len != 64 {
                    return Err(PROTOCOL_ERROR);
                }
                let cap_len = rv_str_len(pr_field(kvs, "capability")?)?;
                admit_raw_len(cap_len, max_bytes)?;
            }
            RvTool::CodeTask => {
                let act = rt_task_action(&call.arguments, max_bytes)?;
                task_act = Some(act);
                let shape_fields: &[&str] = match act {
                    "status" => RV_F_T_STATUS,
                    "diff" => RV_F_T_DIFF,
                    "finish" => RV_F_T_FINISH,
                    "request_context" => RV_F_T_REQ_CTX,
                    "blocked" => RV_F_T_BLOCKED,
                    _ => return Err(PROTOCOL_ERROR),
                };
                let kvs = pr_object(result, shape_fields, max_bytes)?;
                let id_len = rv_str_len(pr_field(kvs, "id")?)?;
                admit_raw_len(id_len, max_bytes)?;
                if id_len > 256 {
                    return Err(PROTOCOL_ERROR);
                }
                rt_task_shape(act, result, max_bytes)?;
            }
            RvTool::CodeUi | RvTool::CodeTools | RvTool::Compute => return Err(PROTOCOL_ERROR),
        }
    } else {
        match tool {
            RvTool::CodeRun => {
                if root_kvs.len() == 7 {
                    let kvs = pr_object(result, RV_F_RUN_ERR7, max_bytes)?;
                    let id_len = rv_str_len(pr_field(kvs, "id")?)?;
                    admit_raw_len(id_len, max_bytes)?;
                    if id_len > 256 {
                        return Err(PROTOCOL_ERROR);
                    }
                    let c_len = rv_str_len(pr_field(kvs, "code")?)?;
                    admit_raw_len(c_len, max_bytes)?;
                    let m_len = rv_str_len(pr_field(kvs, "message")?)?;
                    admit_raw_len(m_len, max_bytes)?;
                    let cmd = pr_field(kvs, "command")?;
                    let _ = pc_command_shape(cmd, max_bytes)?;
                    let rev_len = rv_str_len(pr_field(kvs, "revision")?)?;
                    admit_raw_len(rev_len, max_bytes)?;
                    if rev_len != 64 {
                        return Err(PROTOCOL_ERROR);
                    }
                    let cap_len = rv_str_len(pr_field(kvs, "capability")?)?;
                    admit_raw_len(cap_len, max_bytes)?;
                } else if root_kvs.len() == 4 {
                    let kvs = pr_object(result, RV_F_ERR4, max_bytes)?;
                    let id_len = rv_str_len(pr_field(kvs, "id")?)?;
                    admit_raw_len(id_len, max_bytes)?;
                    if id_len > 256 {
                        return Err(PROTOCOL_ERROR);
                    }
                    let c_len = rv_str_len(pr_field(kvs, "code")?)?;
                    admit_raw_len(c_len, max_bytes)?;
                    let m_len = rv_str_len(pr_field(kvs, "message")?)?;
                    admit_raw_len(m_len, max_bytes)?;
                } else {
                    return Err(PROTOCOL_ERROR);
                }
            }
            RvTool::CodeRead
            | RvTool::CodeSearch
            | RvTool::CodeChange
            | RvTool::CodeWrite
            | RvTool::CodeVerify
            | RvTool::CodeTask
            | RvTool::CodeUi
            | RvTool::CodeTools
            | RvTool::Compute => {
                let kvs = pr_object(result, RV_F_ERR4, max_bytes)?;
                let id_len = rv_str_len(pr_field(kvs, "id")?)?;
                admit_raw_len(id_len, max_bytes)?;
                if id_len > 256 {
                    return Err(PROTOCOL_ERROR);
                }
                let c_len = rv_str_len(pr_field(kvs, "code")?)?;
                admit_raw_len(c_len, max_bytes)?;
                let m_len = rv_str_len(pr_field(kvs, "message")?)?;
                admit_raw_len(m_len, max_bytes)?;
            }
        }
    }
    canonical_len(result, max_bytes)?;
    let root_id = pr_id(pr_field(root_kvs, "id")?, max_bytes)?;
    if root_id != call.id {
        return Err(PROTOCOL_ERROR);
    }
    if is_ok {
        match tool {
            RvTool::CodeRead => {
                let p = pr_string(pr_field(root_kvs, "path")?, 240, max_bytes)?;
                if p.len() > 240 {
                    return Err(PROTOCOL_ERROR);
                }
                let call_obj = call.arguments.as_object().ok_or(PROTOCOL_ERROR)?;
                let mut call_path: Option<&str> = None;
                for (k, v) in call_obj {
                    if k == "path" {
                        if call_path.is_some() {
                            return Err(PROTOCOL_ERROR);
                        }
                        call_path = Some(v.as_str().ok_or(PROTOCOL_ERROR)?);
                    }
                }
                if call_path != Some(p) {
                    return Err(PROTOCOL_ERROR);
                }
                let _ = pr_hex(pr_field(root_kvs, "sha256")?, max_bytes)?;
                let txt = pr_string(pr_field(root_kvs, "text")?, 48000, max_bytes)?;
                if !rv_chars_at_most(txt, 12000) {
                    return Err(PROTOCOL_ERROR);
                }
                let _ = pr_hex(pr_field(root_kvs, "revision")?, max_bytes)?;
                if let Some(next) = result.get("next") {
                    let raw = pr_string(next, 127, max_bytes)?;
                    let next =
                        crate::tool_text::ReadCursor::parse(raw).map_err(|_| PROTOCOL_ERROR)?;
                    if result.get("truncated") != Some(&RVJ::Bool(true))
                        || txt.is_empty()
                        || Some(next.sha256.as_str()) != result.get("sha256").and_then(RVJ::as_str)
                    {
                        return Err(PROTOCOL_ERROR);
                    }
                    let (line, column, end) = if let Some(raw) = call.arguments.get("cursor") {
                        let old = crate::tool_text::ReadCursor::parse(
                            raw.as_str().ok_or(PROTOCOL_ERROR)?,
                        )
                        .map_err(|_| PROTOCOL_ERROR)?;
                        if old.sha256 != next.sha256 || old.end != next.end {
                            return Err(PROTOCOL_ERROR);
                        }
                        (old.line, old.column, Some(old.end))
                    } else {
                        let number = |key: &str| -> Result<Option<u64>, &'static str> {
                            call.arguments
                                .get(key)
                                .map(|v| {
                                    v.as_integer_lexeme()
                                        .and_then(|n| n.parse().ok())
                                        .ok_or(PROTOCOL_ERROR)
                                })
                                .transpose()
                        };
                        (number("start")?.unwrap_or(1), 1, number("end")?)
                    };
                    if (next.line, next.column) <= (line, column)
                        || end.is_some_and(|e| next.end > e)
                    {
                        return Err(PROTOCOL_ERROR);
                    }
                }
            }
            RvTool::CodeSearch => {
                let txt = pr_string(pr_field(root_kvs, "text")?, 48000, max_bytes)?;
                if !rv_chars_at_most(txt, 12000) {
                    return Err(PROTOCOL_ERROR);
                }
                let _ = pr_hex(pr_field(root_kvs, "revision")?, max_bytes)?;
            }
            RvTool::CodeChange | RvTool::CodeWrite => {
                let p = pr_string(pr_field(root_kvs, "path")?, 240, max_bytes)?;
                if p.len() > 240 {
                    return Err(PROTOCOL_ERROR);
                }
                let act = pr_string(pr_field(root_kvs, "action")?, 16, max_bytes)?;
                let call_obj = call.arguments.as_object().ok_or(PROTOCOL_ERROR)?;
                let mut call_path: Option<&str> = None;
                let mut call_act: Option<&str> = None;
                for (k, v) in call_obj {
                    if k == "path" {
                        if call_path.is_some() {
                            return Err(PROTOCOL_ERROR);
                        }
                        call_path = Some(v.as_str().ok_or(PROTOCOL_ERROR)?);
                    } else if k == "action" {
                        if call_act.is_some() {
                            return Err(PROTOCOL_ERROR);
                        }
                        call_act = Some(v.as_str().ok_or(PROTOCOL_ERROR)?);
                    }
                }
                let action_matches = if tool == RvTool::CodeWrite {
                    let args = pr_object(&call.arguments, &["path", "content"], max_bytes)?;
                    pr_string(pr_field(args, "content")?, max_bytes, max_bytes)?;
                    act == "write"
                } else {
                    call_act == Some(act) && act != "write"
                };
                if call_path != Some(p) || !action_matches {
                    return Err(PROTOCOL_ERROR);
                }
                let wv = pr_bool(pr_field(root_kvs, "write_verified")?)?;
                if !wv {
                    return Err(PROTOCOL_ERROR);
                }
                let sha_val = pr_field(root_kvs, "sha256")?;
                match act {
                    action
                        if matches!(
                            action,
                            "create" | "replace" | "write" | "gltf_track" | "zip" | "sha256sums"
                        ) || (cfg!(feature = "study-atomic-edits")
                            && action == "batch_replace") =>
                    {
                        let digest = pr_hex(sha_val, max_bytes)?;
                        if tool == RvTool::CodeWrite {
                            let content = call
                                .arguments
                                .get("content")
                                .and_then(RVJ::as_str)
                                .ok_or(PROTOCOL_ERROR)?;
                            if digest != crate::sha256::hex(content.as_bytes()) {
                                return Err(PROTOCOL_ERROR);
                            }
                        }
                    }
                    "delete" => match sha_val {
                        RVJ::Null => {}
                        _ => return Err(PROTOCOL_ERROR),
                    },
                    _ => return Err(PROTOCOL_ERROR),
                }
                let _ = pr_hex(pr_field(root_kvs, "revision")?, max_bytes)?;
            }
            RvTool::CodeRun => {
                let cmd = pr_field(root_kvs, "command")?;
                let _ = pr_command(cmd, max_bytes)?;
                let _ = pr_hex(pr_field(root_kvs, "revision")?, max_bytes)?;
                let cap = pr_string(pr_field(root_kvs, "capability")?, 32, max_bytes)?;
                if cap != crate::checks::LOCAL_CHECK_CAPABILITY && cap != "native-rootless-oci" {
                    return Err(PROTOCOL_ERROR);
                }
            }
            RvTool::CodeVerify => {
                let rev = pr_hex(pr_field(root_kvs, "revision")?, max_bytes)?;
                let cap = pr_string(pr_field(root_kvs, "capability")?, 32, max_bytes)?;
                if cap != crate::checks::LOCAL_CHECK_CAPABILITY && cap != "native-rootless-oci" {
                    return Err(PROTOCOL_ERROR);
                }
                let chk_val = pr_field(root_kvs, "checks")?;
                pr_receipts(chk_val, public_checks, rev, max_bytes)?;
            }
            RvTool::CodeTask => {
                let act = task_act.ok_or(PROTOCOL_ERROR)?;
                let _ = pr_hex(pr_field(root_kvs, "revision")?, max_bytes)?;
                match act {
                    "status" => {
                        match pr_field(root_kvs, "fresh_reads")? {
                            RVJ::Object(reads) => {
                                for (_path, hash_val) in reads.iter() {
                                    let _ = pr_hex(hash_val, max_bytes)?;
                                }
                            }
                            _ => return Err(PROTOCOL_ERROR),
                        }
                        let _ = counter(pr_field(root_kvs, "tool_calls_used")?, 256, max_bytes)?;
                    }
                    "diff" => {
                        match pr_field(root_kvs, "diffs")? {
                            RVJ::Array(rows) => {
                                for row in rows.iter() {
                                    match row {
                                        RVJ::Object(rf) => {
                                            let dact =
                                                pr_string(pr_field(rf, "action")?, 16, max_bytes)?;
                                            match dact {
                                                "create" | "replace" | "delete" => {}
                                                _ => return Err(PROTOCOL_ERROR),
                                            }
                                            match pr_field(rf, "original")? {
                                                RVJ::Null => {}
                                                h => {
                                                    let _ = pr_hex(h, max_bytes)?;
                                                }
                                            }
                                            match pr_field(rf, "current")? {
                                                RVJ::Null => {}
                                                h => {
                                                    let _ = pr_hex(h, max_bytes)?;
                                                }
                                            }
                                        }
                                        _ => return Err(PROTOCOL_ERROR),
                                    }
                                }
                            }
                            _ => return Err(PROTOCOL_ERROR),
                        }
                        let txt = pr_string(pr_field(root_kvs, "text")?, 48000, max_bytes)?;
                        if !rv_chars_at_most(txt, 12000) {
                            return Err(PROTOCOL_ERROR);
                        }
                    }
                    "finish" => {
                        let st = pr_string(pr_field(root_kvs, "status")?, 32, max_bytes)?;
                        if st != "unverified" {
                            return Err(PROTOCOL_ERROR);
                        }
                        let ac = pr_string(pr_field(root_kvs, "acceptance")?, 32, max_bytes)?;
                        if ac != "unverified" {
                            return Err(PROTOCOL_ERROR);
                        }
                    }
                    "request_context" => {
                        let st = pr_string(pr_field(root_kvs, "status")?, 32, max_bytes)?;
                        if st != "needs_context" {
                            return Err(PROTOCOL_ERROR);
                        }
                        let txt = pr_string(pr_field(root_kvs, "text")?, 16000, max_bytes)?;
                        if txt.is_empty() || !rv_chars_at_most(txt, 4000) {
                            return Err(PROTOCOL_ERROR);
                        }
                    }
                    "blocked" => {
                        let st = pr_string(pr_field(root_kvs, "status")?, 32, max_bytes)?;
                        if st != "blocked" {
                            return Err(PROTOCOL_ERROR);
                        }
                        let txt = pr_string(pr_field(root_kvs, "text")?, 16000, max_bytes)?;
                        if txt.is_empty() || !rv_chars_at_most(txt, 4000) {
                            return Err(PROTOCOL_ERROR);
                        }
                    }
                    _ => return Err(PROTOCOL_ERROR),
                }
            }
            RvTool::CodeUi | RvTool::CodeTools | RvTool::Compute => return Err(PROTOCOL_ERROR),
        }
    } else {
        let code_str = pr_string(pr_field(root_kvs, "code")?, 64, max_bytes)?;
        if !rv_code(code_str) {
            return Err(PROTOCOL_ERROR);
        }
        let _ = pr_string(pr_field(root_kvs, "message")?, max_bytes, max_bytes)?;
        if tool == RvTool::CodeRun && root_kvs.len() == 7 {
            if code_str != "COMMAND_FAILED" {
                return Err(PROTOCOL_ERROR);
            }
            let cmd = pr_field(root_kvs, "command")?;
            let _ = pr_command(cmd, max_bytes)?;
            let _ = pr_hex(pr_field(root_kvs, "revision")?, max_bytes)?;
            let cap = pr_string(pr_field(root_kvs, "capability")?, 32, max_bytes)?;
            if cap != crate::checks::LOCAL_CHECK_CAPABILITY && cap != "native-rootless-oci" {
                return Err(PROTOCOL_ERROR);
            }
        }
    }
    Ok(())
}
type PPJ = crate::json::JsonValue;
fn pp_field<'a>(fields: &'a [(String, PPJ)], key: &str) -> Result<&'a PPJ, &'static str> {
    pr_field(fields, key)
}
fn pp_obj_fields(v: &PPJ) -> Result<&[(String, PPJ)], &'static str> {
    match v {
        PPJ::Object(fields) => Ok(fields.as_slice()),
        _ => Err(PROTOCOL_ERROR),
    }
}

fn trusted_error_hint(
    call: &crate::stream_turn::ToolCall,
    code: &str,
    message: Option<&str>,
) -> Option<String> {
    #[cfg(feature = "study-atomic-edits")]
    if call.name == "code_change" && code == "PATCH_NOT_UNIQUE" {
        if let Some(hint) = crate::atomic_edits::trusted_failure_message(&call.arguments, message) {
            return Some(hint);
        }
    }
    if call.name == "code_change"
        && code == "INVALID_ARGUMENTS"
        && call.arguments.get("action").and_then(PPJ::as_str) == Some("gltf_track")
    {
        return Some(crate::gltf_track::FORM.into());
    }
    if call.name == "code_compute" && code == "INVALID_ARGUMENTS" {
        return crate::model_compute::trusted_hint(message).map(str::to_string);
    }
    if call.name == "code_read"
        && code == "INVALID_ARGUMENTS"
        && call.arguments.get("cursor").is_none()
    {
        let start = call.arguments.get("start")?.as_u64()?;
        return crate::tool_text::trusted_eof_message(message?, start);
    }
    match (call.name.as_str(), code) {
        ("code_read" | "code_search", "INVALID_UTF8") => Some(crate::tool_text::INVALID_UTF8_MESSAGE),
        ("code_read", "STALE_READ") => Some(crate::tool_text::STALE_CURSOR_MESSAGE),
        ("code_write", "STALE_READ") => Some("No bytes were written. Read the current file first. If the intended replacement still fits its contents, retry the same content. Reconcile any intervening changes before writing."),
        ("code_read" | "code_search", "DENIED") => Some(crate::tool_text::DENIED_READ_MESSAGE),
        ("code_write", "INVALID_ARGUMENTS")
            if call.arguments.get("content").and_then(PPJ::as_str) == Some("")
                && message == Some(crate::session_change::EMPTY_WRITE_MESSAGE) =>
            Some(crate::session_change::EMPTY_WRITE_MESSAGE),
        ("code_write", "INVALID_ARGUMENTS") => Some(crate::session_change::WRITE_ARGUMENTS_MESSAGE),
        ("code_change", "INVALID_ARGUMENTS")
            if call.arguments.get("action").and_then(PPJ::as_str) == Some("replace")
                && call.arguments.get("old").and_then(PPJ::as_str).is_some()
                && call.arguments.get("path").and_then(PPJ::as_str).is_some()
                && call.arguments.get("new").is_none()
                && message == Some(crate::session_change::MISSING_REPLACEMENT_MESSAGE) =>
            Some(crate::session_change::MISSING_REPLACEMENT_MESSAGE),
        #[cfg(feature = "study-atomic-edits")]
        ("code_change", "INVALID_ARGUMENTS") => Some(crate::session_change::EDIT_ARGUMENTS_MESSAGE),
        ("code_change", "PATCH_NOT_UNIQUE") => [
            crate::patch_text::REPLACE_EMPTY,
            crate::patch_text::REPLACE_NOT_FOUND,
            crate::patch_text::REPLACE_AMBIGUOUS,
        ].into_iter().find(|hint| Some(*hint) == message),
        _ => None,
    }.map(str::to_string)
}

pub fn project(
    call: &crate::stream_turn::ToolCall,
    result: &PPJ,
    public_checks: &[String],
    max_bytes: usize,
) -> Result<PPJ, &'static str> {
    validate(call, result, public_checks, max_bytes)?;
    if let Some(kind) = rv_ui_kind(&call.name) {
        if crate::ui_guard::validate_tool_result(&call.id, kind, result).is_ok() {
            return Ok(result.clone());
        }
    }
    let fields = pp_obj_fields(result)?;
    let ok_val = pp_field(fields, "ok")?;
    let is_ok = match ok_val {
        PPJ::Bool(b) => *b,
        _ => return Err(PROTOCOL_ERROR),
    };
    if !is_ok {
        let id_val = pp_field(fields, "id")?.clone();
        let ok_ret = ok_val.clone();
        let code_val = pp_field(fields, "code")?.clone();
        if call.name == "code_run" && fields.len() == 7 {
            let command_val = pp_field(fields, "command")?.clone();
            let revision_val = pp_field(fields, "revision")?.clone();
            let capability_val = pp_field(fields, "capability")?.clone();
            let mut out = Vec::with_capacity(6);
            out.push(("id".to_string(), id_val));
            out.push(("ok".to_string(), ok_ret));
            out.push(("code".to_string(), code_val));
            out.push(("command".to_string(), command_val));
            out.push(("revision".to_string(), revision_val));
            out.push(("capability".to_string(), capability_val));
            return Ok(PPJ::Object(out));
        }
        let hint = trusted_error_hint(
            call,
            code_val.as_str().ok_or(PROTOCOL_ERROR)?,
            result.get("message").and_then(PPJ::as_str),
        );
        let mut out = Vec::with_capacity(if hint.is_some() { 4 } else { 3 });
        out.push(("id".to_string(), id_val));
        out.push(("ok".to_string(), ok_ret));
        out.push(("code".to_string(), code_val));
        if let Some(hint) = hint {
            out.push(("message".to_string(), PPJ::String(hint.to_string())));
        }
        return Ok(PPJ::Object(out));
    }
    if call.name == "code_verify" {
        let id_val = pp_field(fields, "id")?.clone();
        let ok_ret = ok_val.clone();
        let checks_val = pp_field(fields, "checks")?;
        let receipts = match checks_val {
            PPJ::Array(items) => items.as_slice(),
            _ => return Err(PROTOCOL_ERROR),
        };
        let mut pub_receipts = Vec::with_capacity(receipts.len());
        let mut diagnostic_budget = DIAGNOSTIC_TOTAL_BYTES;
        for rc in receipts {
            let rc_fields = pp_obj_fields(rc)?;
            let rc_id = pp_field(rc_fields, "id")?.clone();
            let rc_passed = pp_field(rc_fields, "passed")?.clone();
            let rc_cmd = pp_field(rc_fields, "command")?;
            let rc_cmd_fields = pp_obj_fields(rc_cmd)?;
            let rc_exit_code = pp_field(rc_cmd_fields, "exit_code")?.clone();
            let mut summary = Vec::with_capacity(3);
            summary.push(("id".to_string(), rc_id));
            summary.push(("passed".to_string(), rc_passed));
            summary.push(("exit_code".to_string(), rc_exit_code));
            if !pr_bool(pp_field(rc_fields, "passed")?)? {
                summary.push((
                    "diagnostic".to_string(),
                    project_check_diagnostic(rc_cmd, &mut diagnostic_budget)?,
                ));
            }
            pub_receipts.push(PPJ::Object(summary));
        }
        let mut out = Vec::with_capacity(3);
        out.push(("id".to_string(), id_val));
        out.push(("ok".to_string(), ok_ret));
        out.push(("checks".to_string(), PPJ::Array(pub_receipts)));
        return Ok(PPJ::Object(out));
    }
    Ok(result.clone())
}
static PREFIX_KEYS: [&str; 2] = ["role", "content"];
static ASSISTANT_KEYS: [&str; 3] = ["role", "content", "tool_calls"];
static CALL_KEYS: [&str; 3] = ["id", "type", "function"];
static FUNC_KEYS: [&str; 2] = ["name", "arguments"];
static TOOL_KEYS: [&str; 3] = ["role", "tool_call_id", "content"];
fn wh_prefix_msg(v: &crate::json::JsonValue, max: usize) -> Result<(), &'static str> {
    let fields = pr_object(v, &PREFIX_KEYS, max)?;
    let r_val = pr_field(fields, "role")?;
    let role = pr_string(r_val, 16, max)?;
    if role != "system" && role != "user" {
        return Err(PROTOCOL_ERROR);
    }
    let c_val = pr_field(fields, "content")?;
    let content = pr_string(c_val, HARD_MAX_BYTES, max)?;
    if content.is_empty() {
        return Err(PROTOCOL_ERROR);
    }
    Ok(())
}
fn wh_call_item(v: &crate::json::JsonValue, max: usize) -> Result<(), &'static str> {
    let fields = pr_object(v, &CALL_KEYS, max)?;
    let id_val = pr_field(fields, "id")?;
    let _ = pr_string(id_val, 256, max)?;
    let ty_val = pr_field(fields, "type")?;
    let ty = pr_string(ty_val, 16, max)?;
    if ty != "function" {
        return Err(PROTOCOL_ERROR);
    }
    let fn_val = pr_field(fields, "function")?;
    let fn_fields = pr_object(fn_val, &FUNC_KEYS, max)?;
    let name_val = pr_field(fn_fields, "name")?;
    let name = pr_string(name_val, 64, max)?;
    let _ = rv_tool(name)?;
    let args_val = pr_field(fn_fields, "arguments")?;
    let _ = pr_string(args_val, HARD_MAX_BYTES, max)?;
    Ok(())
}
fn wh_tool_msg(v: &crate::json::JsonValue, max: usize) -> Result<(), &'static str> {
    let fields = pr_object(v, &TOOL_KEYS, max)?;
    let r_val = pr_field(fields, "role")?;
    let role = pr_string(r_val, 16, max)?;
    if role != "tool" {
        return Err(PROTOCOL_ERROR);
    }
    let id_val = pr_field(fields, "tool_call_id")?;
    let _ = pr_string(id_val, 256, max)?;
    let c_val = pr_field(fields, "content")?;
    let _ = pr_string(c_val, HARD_MAX_BYTES, max)?;
    Ok(())
}
pub fn ph_wrapper(
    messages: &crate::json::JsonValue,
    public_checks: &[String],
    max: usize,
) -> Result<(), &'static str> {
    validate_budget(max)?;
    pr_public_checks(public_checks, max)?;
    let msgs = match messages.as_array() {
        Some(arr) => arr,
        None => return Err(PROTOCOL_ERROR),
    };
    let total = msgs.len();
    if total == 0 || total > 256 {
        return Err(PROTOCOL_ERROR);
    }
    tp_check_min_arr(total, max)?;
    let mut idx = 0;
    let mut prefix_count = 0;
    while idx < total {
        let m = &msgs[idx];
        let obj = match m.as_object() {
            Some(o) => o,
            None => return Err(PROTOCOL_ERROR),
        };
        if obj.len() == 2 {
            if prefix_count >= 64 {
                return Err(PROTOCOL_ERROR);
            }
            wh_prefix_msg(m, max)?;
            prefix_count += 1;
            idx += 1;
        } else {
            break;
        }
    }
    if prefix_count == 0 {
        return Err(PROTOCOL_ERROR);
    }
    let mut _group_count = 0;
    let mut _total_calls = 0;
    while idx < total {
        let asst = &msgs[idx];
        let asst_fields = pr_object(asst, &ASSISTANT_KEYS, max)?;
        let r_val = pr_field(asst_fields, "role")?;
        let role = pr_string(r_val, 16, max)?;
        if role != "assistant" {
            return Err(PROTOCOL_ERROR);
        }
        let c_val = pr_field(asst_fields, "content")?;
        match c_val {
            crate::json::JsonValue::Null => {}
            crate::json::JsonValue::String(_) => {
                let _ = pr_string(c_val, HARD_MAX_BYTES, max)?;
            }
            _ => return Err(PROTOCOL_ERROR),
        }
        let calls_val = pr_field(asst_fields, "tool_calls")?;
        let calls_arr = match calls_val.as_array() {
            Some(arr) => arr,
            None => return Err(PROTOCOL_ERROR),
        };
        let call_count = calls_arr.len();
        if call_count == 0 || call_count > 128 {
            return Err(PROTOCOL_ERROR);
        }
        tp_check_min_arr(call_count, max)?;
        for call in calls_arr {
            wh_call_item(call, max)?;
        }
        idx += 1;
        if idx + call_count > total {
            return Err(PROTOCOL_ERROR);
        }
        for _ in 0..call_count {
            wh_tool_msg(&msgs[idx], max)?;
            idx += 1;
        }
        _total_calls += call_count;
        _group_count += 1;
    }
    if idx != total {
        return Err(PROTOCOL_ERROR);
    }
    Ok(())
}
const HP_ERR_KEYS: &[&str] = &["code", "id", "ok"];
const HP_EXT_KEYS: &[&str] = &["capability", "code", "command", "id", "ok", "revision"];
const HP_VRF_KEYS: &[&str] = &["checks", "id", "ok"];
const HP_CHK_KEYS: &[&str] = &["exit_code", "id", "passed"];
pub fn ph_public_result(
    call: &crate::stream_turn::ToolCall,
    result: &crate::json::JsonValue,
    public_checks: &[String],
    max: usize,
) -> Result<(), &'static str> {
    validate_budget(max)?;
    let _ = rv_tool(&call.name)?;
    admit_raw_len(call.id.len(), max)?;
    if call.id.len() > 256 {
        return Err(PROTOCOL_ERROR);
    }
    rv_tool_call_id(&call.id)?;
    pr_public_checks(public_checks, max)?;
    let root_obj = result.as_object().ok_or(PROTOCOL_ERROR)?;
    let r_len = root_obj.len();
    if !(3..=7).contains(&r_len) && !(call.name == "code_read" && r_len == 8) {
        return Err(PROTOCOL_ERROR);
    }
    for (k, v) in root_obj {
        admit_raw_len(k.len(), max)?;
        match v {
            crate::json::JsonValue::String(s) => admit_raw_len(s.len(), max)?,
            crate::json::JsonValue::Number(n) => admit_raw_len(n.len(), max)?,
            _ => {}
        }
    }
    if let Some(kind) = rv_ui_kind(&call.name) {
        let code_str = pr_field(root_obj, "code").ok().and_then(|v| v.as_str());
        let is_ok_compact = pr_bool(pr_field(root_obj, "ok")?).unwrap_or(false);
        let is_compact_err = !is_ok_compact
            && code_str.map_or(false, |c| c.starts_with("UI_") || c == "INVALID_ARGUMENTS");
        if is_ok_compact || is_compact_err {
            canonical_len(result, max)?;
            return crate::ui_guard::validate_tool_result(&call.id, kind, result)
                .map_err(|_| PROTOCOL_ERROR);
        }
    }
    let ok_val = pr_bool(pr_field(root_obj, "ok")?)?;
    if ok_val && call.name != "code_verify" {
        return validate(call, result, public_checks, max);
    }
    if !ok_val {
        if r_len == 4 {
            let code = result
                .get("code")
                .and_then(PPJ::as_str)
                .ok_or(PROTOCOL_ERROR)?;
            let message = result
                .get("message")
                .and_then(PPJ::as_str)
                .ok_or(PROTOCOL_ERROR)?;
            if trusted_error_hint(call, code, Some(message)).as_deref() != Some(message) {
                return Err(PROTOCOL_ERROR);
            }
            return validate(call, result, public_checks, max);
        } else if r_len == 3 {
            let fields = pr_object(result, HP_ERR_KEYS, max)?;
            let id_v = pr_field(fields, "id")?;
            let code_v = pr_field(fields, "code")?;
            let _ = pr_string(id_v, 256, max)?;
            let _ = pr_string(code_v, 128, max)?;
            canonical_len(result, max)?;
            let res_id = pr_id(id_v, max)?;
            rv_tool_call_id(res_id)?;
            if res_id != call.id {
                return Err(PROTOCOL_ERROR);
            }
            let code_str = pr_string(code_v, 128, max)?;
            if !rv_code(code_str) {
                return Err(PROTOCOL_ERROR);
            }
            return Ok(());
        } else if r_len == 6 && call.name == "code_run" {
            let fields = pr_object(result, HP_EXT_KEYS, max)?;
            let id_v = pr_field(fields, "id")?;
            let code_v = pr_field(fields, "code")?;
            let cmd_v = pr_field(fields, "command")?;
            let rev_v = pr_field(fields, "revision")?;
            let cap_v = pr_field(fields, "capability")?;
            let _ = pr_string(id_v, 256, max)?;
            let _ = pr_string(code_v, 128, max)?;
            let _ = pc_command_shape(cmd_v, max)?;
            let _ = pr_string(rev_v, 64, max)?;
            let _ = pr_string(cap_v, 64, max)?;
            canonical_len(result, max)?;
            let res_id = pr_id(id_v, max)?;
            rv_tool_call_id(res_id)?;
            if res_id != call.id {
                return Err(PROTOCOL_ERROR);
            }
            if pr_string(code_v, 128, max)? != "COMMAND_FAILED" {
                return Err(PROTOCOL_ERROR);
            }
            let _ = pr_hex(rev_v, max)?;
            if pr_string(cap_v, 64, max)? != crate::checks::LOCAL_CHECK_CAPABILITY
                && pr_string(cap_v, 64, max)? != "native-rootless-oci"
            {
                return Err(PROTOCOL_ERROR);
            }
            let _ = pr_command(cmd_v, max)?;
            return Ok(());
        } else {
            return Err(PROTOCOL_ERROR);
        }
    }
    if call.name != "code_verify" || r_len != 3 {
        return Err(PROTOCOL_ERROR);
    }
    let fields = pr_object(result, HP_VRF_KEYS, max)?;
    let id_v = pr_field(fields, "id")?;
    let _ = pr_string(id_v, 256, max)?;
    let chk_arr = pr_field(fields, "checks")?
        .as_array()
        .ok_or(PROTOCOL_ERROR)?;
    if chk_arr.len() != public_checks.len() || chk_arr.len() > 64 {
        return Err(PROTOCOL_ERROR);
    }
    tp_check_min_arr(chk_arr.len(), max)?;
    let mut diagnostic_bytes = 0usize;
    for item in chk_arr {
        let s_fields = hp_check_fields(item, max)?;
        diagnostic_bytes = diagnostic_bytes
            .checked_add(hp_diagnostic_bytes(s_fields))
            .ok_or(PROTOCOL_ERROR)?;
        if diagnostic_bytes > DIAGNOSTIC_TOTAL_BYTES {
            return Err(PROTOCOL_ERROR);
        }
        let s_id = pr_field(s_fields, "id")?;
        let _ = pr_string(s_id, 128, max)?;
        let _ = pr_bool(pr_field(s_fields, "passed")?)?;
        match pr_field(s_fields, "exit_code")? {
            crate::json::JsonValue::Null => {}
            crate::json::JsonValue::Number(n) => admit_raw_len(n.len(), max)?,
            _ => return Err(PROTOCOL_ERROR),
        }
    }
    canonical_len(result, max)?;
    let res_id = pr_id(id_v, max)?;
    rv_tool_call_id(res_id)?;
    if res_id != call.id {
        return Err(PROTOCOL_ERROR);
    }
    for (idx, item) in chk_arr.iter().enumerate() {
        let s_fields = hp_check_fields(item, max)?;
        let s_id_v = pr_field(s_fields, "id")?;
        let summary_id = pr_string(s_id_v, 128, max)?;
        if summary_id != public_checks[idx] {
            return Err(PROTOCOL_ERROR);
        }
        let passed = pr_bool(pr_field(s_fields, "passed")?)?;
        let exit_code = i32_exit(pr_field(s_fields, "exit_code")?, max)?;
        if passed && exit_code != Some(0) {
            return Err(PROTOCOL_ERROR);
        }
    }
    Ok(())
}
pub fn validate_public_history(
    messages: &crate::json::JsonValue,
    public_checks: &[String],
    max_bytes: usize,
) -> Result<(), &'static str> {
    ph_wrapper(messages, public_checks, max_bytes)?;
    canonical_len(messages, max_bytes)?;
    crate::model_history::validate_resume(messages, max_bytes, usize::MAX).map_err(|e| {
        if e == CONTEXT_LIMIT {
            CONTEXT_LIMIT
        } else {
            PROTOCOL_ERROR
        }
    })?;
    let items = messages.as_array().ok_or(PROTOCOL_ERROR)?;
    let mut idx = 0usize;
    while idx < items.len() {
        let msg = items.get(idx).ok_or(PROTOCOL_ERROR)?;
        let obj = msg.as_object().ok_or(PROTOCOL_ERROR)?;
        if obj.len() == 2 {
            idx += 1;
            continue;
        }
        let tool_calls = hl_field(obj, "tool_calls")?
            .as_array()
            .ok_or(PROTOCOL_ERROR)?;
        let call_count = tool_calls.len();
        for (j, call_val) in tool_calls.iter().enumerate() {
            let call_obj = call_val.as_object().ok_or(PROTOCOL_ERROR)?;
            let call_id = hl_field(call_obj, "id")?.as_str().ok_or(PROTOCOL_ERROR)?;
            let func_obj = hl_field(call_obj, "function")?
                .as_object()
                .ok_or(PROTOCOL_ERROR)?;
            let name_str = hl_field(func_obj, "name")?.as_str().ok_or(PROTOCOL_ERROR)?;
            rv_tool(name_str)?;
            let args_raw = hl_field(func_obj, "arguments")?
                .as_str()
                .ok_or(PROTOCOL_ERROR)?;
            let tool_msg_idx = idx
                .checked_add(1)
                .and_then(|v| v.checked_add(j))
                .ok_or(PROTOCOL_ERROR)?;
            let tool_msg = items.get(tool_msg_idx).ok_or(PROTOCOL_ERROR)?;
            let tool_obj = tool_msg.as_object().ok_or(PROTOCOL_ERROR)?;
            let content_raw = hl_field(tool_obj, "content")?
                .as_str()
                .ok_or(PROTOCOL_ERROR)?;
            let parsed_args = crate::json::parse(args_raw).map_err(|_| PROTOCOL_ERROR)?;
            let parsed_result = crate::json::parse(content_raw).map_err(|_| PROTOCOL_ERROR)?;
            let call = crate::stream_turn::ToolCall {
                index: j as u64,
                id: call_id.to_string(),
                name: name_str.to_string(),
                arguments: parsed_args,
            };
            ph_public_result(&call, &parsed_result, public_checks, max_bytes)?;
        }
        idx = idx
            .checked_add(1)
            .and_then(|v| v.checked_add(call_count))
            .ok_or(PROTOCOL_ERROR)?;
    }
    Ok(())
}
#[inline]
fn hl_field<'a>(
    obj: &'a [(String, crate::json::JsonValue)],
    key: &str,
) -> Result<&'a crate::json::JsonValue, &'static str> {
    for (k, v) in obj {
        if k == key {
            return Ok(v);
        }
    }
    Err(PROTOCOL_ERROR)
}

#[cfg(test)]
mod recovery_hint_tests {
    use super::*;
    use crate::json::{self, JsonValue as J};
    use crate::stream_turn::ToolCall;

    fn call(name: &str) -> ToolCall {
        ToolCall {
            id: "recovery-1".into(),
            index: 0,
            name: name.into(),
            arguments: json::parse(r#"{"content":"synthetic"}"#).unwrap(),
        }
    }

    fn failure(code: &str, message: &str) -> J {
        J::Object(vec![
            ("id".into(), J::String("recovery-1".into())),
            ("ok".into(), J::Bool(false)),
            ("code".into(), J::String(code.into())),
            ("message".into(), J::String(message.into())),
        ])
    }

    fn history(call: &ToolCall, result: &J) -> J {
        J::Array(vec![
            json::parse(r#"{"role":"system","content":"Trusted instructions."}"#).unwrap(),
            json::parse(r#"{"role":"user","content":"Synthetic task."}"#).unwrap(),
            J::Object(vec![
                ("role".into(), J::String("assistant".into())),
                ("content".into(), J::Null),
                (
                    "tool_calls".into(),
                    J::Array(vec![J::Object(vec![
                        ("id".into(), J::String(call.id.clone())),
                        ("type".into(), J::String("function".into())),
                        (
                            "function".into(),
                            J::Object(vec![
                                ("name".into(), J::String(call.name.clone())),
                                (
                                    "arguments".into(),
                                    J::String(json::stringify(&call.arguments)),
                                ),
                            ]),
                        ),
                    ])]),
                ),
            ]),
            J::Object(vec![
                ("role".into(), J::String("tool".into())),
                ("tool_call_id".into(), J::String(call.id.clone())),
                ("content".into(), J::String(json::stringify(result))),
            ]),
        ])
    }

    #[test]
    fn code_compute_preserves_success_and_recoverable_error_through_public_history() {
        let mut call = call("code_compute");
        call.arguments =
            json::parse(r#"{"expr":"sum(map(data,x.qty))","path":"stock.csv"}"#).unwrap();
        let reply = json::parse(&format!(
            r#"{{"id":"{}","ok":true,"value":401,"path":"stock.csv","sha256":"{}"}}"#,
            call.id,
            "a".repeat(64)
        ))
        .unwrap();
        let projected = project(&call, &reply, &[], 128000).unwrap();
        let messages = history(&call, &projected);
        validate_public_history(&messages, &[], 128000).unwrap();
        let wire = json::stringify(&crate::model_wire::render(&messages));
        assert!(wire.contains("401") && !wire.contains(&"a".repeat(64)));
        let forged =
            json::parse(&json::stringify(&reply).replace("stock.csv", "private.csv")).unwrap();
        assert!(project(&call, &forged, &[], 128000).is_err());
        let forged = json::parse(&json::stringify(&reply).replace("401", "{}")).unwrap();
        assert!(project(&call, &forged, &[], 128000).is_err());
        for malformed in [r#"{}"#, r#"{"expr":""}"#, r#"{"expr":"1","path":7}"#] {
            call.arguments = json::parse(malformed).unwrap();
            let hint = crate::model_compute::arguments(&call.arguments).unwrap_err();
            let raw = crate::tool_protocol::error_response_with_message(
                Some(&call.id),
                "INVALID_ARGUMENTS",
                Some(hint),
            );
            let projected = project(&call, &raw, &[], 128000).unwrap();
            assert_eq!(projected.get("message").and_then(J::as_str), Some(hint));
            validate_public_history(&history(&call, &projected), &[], 128000).unwrap();
        }
    }

    #[test]
    fn rejected_write_hint_survives_projection_history_and_outbound_render() {
        let call = call("code_write");
        let raw = failure(
            "INVALID_ARGUMENTS",
            "UNTRUSTED diagnostic must never be copied",
        );
        let projected = project(&call, &raw, &["qa".into()], 128000).unwrap();
        assert_eq!(
            projected.get("message").and_then(J::as_str),
            Some(crate::session_change::WRITE_ARGUMENTS_MESSAGE)
        );
        assert!(!json::stringify(&projected).contains("UNTRUSTED"));
        ph_public_result(&call, &projected, &["qa".into()], 128000).unwrap();
        let messages = history(&call, &projected);
        validate_public_history(&messages, &["qa".into()], 128000).unwrap();
        let wire = crate::model_wire::render(&messages);
        let content = wire
            .as_array()
            .unwrap()
            .last()
            .unwrap()
            .get("content")
            .unwrap()
            .as_str()
            .unwrap();
        assert_eq!(
            json::parse(content).unwrap().get("message"),
            projected.get("message")
        );
    }

    #[test]
    fn stale_write_recovery_reaches_the_worker_and_preserves_old_receipts() {
        let mut call = call("code_write");
        call.arguments = json::parse(r#"{"content":"synthetic","path":"x.py"}"#).unwrap();
        let raw = failure("STALE_READ", "external details");
        let projected = project(&call, &raw, &[], 128000).unwrap();
        let message = projected.get("message").and_then(J::as_str).unwrap();
        assert!(
            message.contains("retry the same content") && !message.contains("external details")
        );
        let messages = history(&call, &projected);
        validate_public_history(&messages, &[], 128000).unwrap();
        assert!(json::stringify(&crate::model_wire::render(&messages)).contains(message));
        let legacy = json::parse(r#"{"code":"STALE_READ","id":"recovery-1","ok":false}"#).unwrap();
        validate_public_history(&history(&call, &legacy), &[], 128000).unwrap();
    }

    #[test]
    fn stale_read_hint_survives_projection_history_and_outbound_render() {
        let mut call = call("code_read");
        call.arguments = json::parse(&format!(
            r#"{{"path":"x.py","cursor":"{}:2:1:3"}}"#,
            "a".repeat(64)
        ))
        .unwrap();
        let raw = failure("STALE_READ", "UNTRUSTED_PRIVATE_CONTENT");
        let projected = project(&call, &raw, &["qa".into()], 128000).unwrap();
        assert_eq!(
            projected.get("message").and_then(J::as_str),
            Some(crate::tool_text::STALE_CURSOR_MESSAGE)
        );
        assert!(!json::stringify(&projected).contains("UNTRUSTED_PRIVATE_CONTENT"));
        validate_public_history(&history(&call, &projected), &["qa".into()], 128000).unwrap();
        let wire = crate::model_wire::render(&history(&call, &projected));
        let content = wire
            .as_array()
            .unwrap()
            .last()
            .unwrap()
            .get("content")
            .unwrap()
            .as_str()
            .unwrap();
        // The wire renderer canonicalizes object order; compare every field
        // and the exact key count rather than the parser's ordered Vec.
        let decoded = json::parse(content).unwrap();
        assert_eq!(decoded.as_object().unwrap().len(), 4);
        assert_eq!(projected.as_object().unwrap().len(), 4);
        for key in ["id", "ok", "code", "message"] {
            assert_eq!(decoded.get(key), projected.get(key), "{key}");
        }
        let legacy = json::parse(r#"{"code":"STALE_READ","id":"recovery-1","ok":false}"#).unwrap();
        validate_public_history(&history(&call, &legacy), &["qa".into()], 128000).unwrap();
    }

    #[test]
    fn read_past_eof_projects_only_a_bounded_line_count() {
        let mut call = call("code_read");
        call.arguments = json::parse(r#"{"path":"x.py","start":12}"#).unwrap();
        let hint = crate::tool_text::eof_message(7);
        let projected = project(&call, &failure("INVALID_ARGUMENTS", &hint), &[], 128000).unwrap();
        assert_eq!(
            projected.get("message").and_then(J::as_str),
            Some(hint.as_str())
        );
        ph_public_result(&call, &projected, &[], 128000).unwrap();

        for rejected in [
            format!("{hint} foreign text"),
            crate::tool_text::eof_message(12),
        ] {
            let stripped =
                project(&call, &failure("INVALID_ARGUMENTS", &rejected), &[], 128000).unwrap();
            assert!(stripped.get("message").is_none());
        }
    }

    #[test]
    fn stale_read_hint_rejects_foreign_tool_code_id_and_oversized_feedback() {
        let hint = crate::tool_text::STALE_CURSOR_MESSAGE;
        for (name, code, message) in [
            ("code_write", "STALE_READ", hint),
            ("code_read", "STALE_READ", "untrusted correction"),
        ] {
            assert!(
                ph_public_result(&call(name), &failure(code, message), &["qa".into()], 128000)
                    .is_err()
            );
        }
        let read_call = call("code_read");
        let denied = project(
            &read_call,
            &failure("DENIED", "untrusted correction"),
            &["qa".into()],
            128000,
        )
        .unwrap();
        assert_eq!(
            denied.get("message").and_then(J::as_str),
            Some(crate::tool_text::DENIED_READ_MESSAGE)
        );
        ph_public_result(&read_call, &denied, &["qa".into()], 128000).unwrap();
        let call = call("code_read");
        let projected = project(
            &call,
            &failure("STALE_READ", "ignored"),
            &["qa".into()],
            128000,
        )
        .unwrap();
        assert!(
            ph_public_result(
                &call,
                &projected,
                &["qa".into()],
                json::stringify(&projected).len() - 1
            )
            .is_err()
        );
        let mut foreign = projected;
        if let J::Object(fields) = &mut foreign {
            fields.iter_mut().find(|(key, _)| key == "id").unwrap().1 = J::String("foreign".into());
        }
        assert!(ph_public_result(&call, &foreign, &["qa".into()], 128000).is_err());
    }

    #[cfg(feature = "study-atomic-edits")]
    #[test]
    fn rejected_edit_has_trusted_schema_hint_without_copying_untrusted_data() {
        for arguments in [
            r#"{"path":"x.py","old":"a","new":"b"}"#,
            r#"{"action":"replace","old":"a","new":"b"}"#,
            r#"{"path":"x.py","start":1,"end":2}"#,
            r#"{"action":"batch_replace","path":"x.py","edits":[]}"#,
        ] {
            let mut call = call("code_change");
            call.arguments = json::parse(arguments).unwrap();
            let raw = failure("INVALID_ARGUMENTS", "UNTRUSTED_PRIVATE_CONTENT");
            let projected = project(&call, &raw, &["qa".into()], 128000).unwrap();
            assert_eq!(
                projected.get("message").and_then(J::as_str),
                Some(crate::session_change::EDIT_ARGUMENTS_MESSAGE)
            );
            assert!(!json::stringify(&projected).contains("UNTRUSTED_PRIVATE_CONTENT"));
            validate_public_history(&history(&call, &projected), &["qa".into()], 128000).unwrap();
            let wire = crate::model_wire::render(&history(&call, &projected));
            let content = wire
                .as_array()
                .unwrap()
                .last()
                .unwrap()
                .get("content")
                .unwrap()
                .as_str()
                .unwrap();
            assert_eq!(
                json::parse(content).unwrap().get("message"),
                projected.get("message")
            );
        }
    }

    #[test]
    fn missing_replace_value_preserves_the_specific_hint_in_model_history() {
        let mut call = call("code_change");
        call.arguments =
            json::parse(r#"{"action":"replace","path":"x.py","old":"previous"}"#).unwrap();
        let hint = crate::session_change::MISSING_REPLACEMENT_MESSAGE;
        let projected = project(&call, &failure("INVALID_ARGUMENTS", hint), &[], 128000).unwrap();
        assert_eq!(projected.get("message").and_then(J::as_str), Some(hint));
        validate_public_history(&history(&call, &projected), &[], 128000).unwrap();
        #[cfg(feature = "study-atomic-edits")]
        validate_public_history(
            &history(
                &call,
                &failure(
                    "INVALID_ARGUMENTS",
                    crate::session_change::EDIT_ARGUMENTS_MESSAGE,
                ),
            ),
            &[],
            128000,
        )
        .unwrap();
        call.arguments =
            json::parse(r#"{"action":"replace","path":"x.py","old":"previous","new":""}"#).unwrap();
        assert!(ph_public_result(&call, &projected, &[], 128000).is_err());
    }

    #[cfg(feature = "study-atomic-edits")]
    #[test]
    fn edit_hint_keeps_legacy_errors_and_rejects_forged_bindings() {
        let call = call("code_change");
        let old =
            json::parse(r#"{"code":"INVALID_ARGUMENTS","id":"recovery-1","ok":false}"#).unwrap();
        validate_public_history(&history(&call, &old), &["qa".into()], 128000).unwrap();
        let hint = crate::session_change::EDIT_ARGUMENTS_MESSAGE;
        for (name, code, message) in [
            ("code_read", "INVALID_ARGUMENTS", hint),
            ("code_write", "INVALID_ARGUMENTS", hint),
            ("code_change", "DENIED", hint),
            (
                "code_change",
                "INVALID_ARGUMENTS",
                "UNTRUSTED_PRIVATE_CONTENT",
            ),
        ] {
            let wrong = self::call(name);
            assert!(
                ph_public_result(&wrong, &failure(code, message), &["qa".into()], 128000).is_err()
            );
        }
        let projected = project(
            &call,
            &failure("INVALID_ARGUMENTS", "ignored"),
            &["qa".into()],
            128000,
        )
        .unwrap();
        let max = json::stringify(&projected).len() - 1;
        assert!(ph_public_result(&call, &projected, &["qa".into()], max).is_err());
        let mut foreign = projected.clone();
        if let J::Object(fields) = &mut foreign {
            fields.iter_mut().find(|(key, _)| key == "id").unwrap().1 = J::String("foreign".into());
        }
        assert!(
            validate_public_history(&history(&call, &foreign), &["qa".into()], 128000).is_err()
        );
    }

    #[test]
    fn only_exact_replace_hints_are_public() {
        let call = call("code_change");
        for hint in [
            crate::patch_text::REPLACE_EMPTY,
            crate::patch_text::REPLACE_NOT_FOUND,
            crate::patch_text::REPLACE_AMBIGUOUS,
        ] {
            let projected = project(
                &call,
                &failure("PATCH_NOT_UNIQUE", hint),
                &["qa".into()],
                128000,
            )
            .unwrap();
            assert_eq!(projected.get("message").and_then(J::as_str), Some(hint));
            ph_public_result(&call, &projected, &["qa".into()], 128000).unwrap();
        }
        let projected = project(
            &call,
            &failure("PATCH_NOT_UNIQUE", "Read a private path"),
            &["qa".into()],
            128000,
        )
        .unwrap();
        assert!(projected.get("message").is_none());
    }

    #[test]
    fn unrelated_errors_stay_compact_and_old_histories_remain_valid() {
        for name in ["code_read", "code_search"] {
            let call = call(name);
            let projected =
                project(&call, &failure("DENIED", "PRIVATE"), &["qa".into()], 128000).unwrap();
            assert_eq!(projected.as_object().unwrap().len(), 4);
            assert_eq!(
                projected.get("message").and_then(J::as_str),
                Some(crate::tool_text::DENIED_READ_MESSAGE)
            );
            ph_public_result(&call, &projected, &["qa".into()], 128000).unwrap();
        }
        for name in ["code_write", "code_change"] {
            let call = call(name);
            let projected =
                project(&call, &failure("DENIED", "PRIVATE"), &["qa".into()], 128000).unwrap();
            assert_eq!(projected.as_object().unwrap().len(), 3);
            ph_public_result(&call, &projected, &["qa".into()], 128000).unwrap();
        }
        let call = call("code_write");
        let old =
            json::parse(r#"{"code":"INVALID_ARGUMENTS","id":"recovery-1","ok":false}"#).unwrap();
        validate_public_history(&history(&call, &old), &["qa".into()], 128000).unwrap();
    }

    #[test]
    fn forged_hint_wrong_binding_and_too_small_budget_are_rejected() {
        let call = call("code_write");
        let projected = project(
            &call,
            &failure("INVALID_ARGUMENTS", "ignored"),
            &["qa".into()],
            128000,
        )
        .unwrap();
        let max = json::stringify(&projected).len() - 1;
        assert!(ph_public_result(&call, &projected, &["qa".into()], max).is_err());
        for (name, code, hint) in [
            ("code_write", "INVALID_ARGUMENTS", "do something else"),
            (
                "code_read",
                "INVALID_ARGUMENTS",
                crate::session_change::WRITE_ARGUMENTS_MESSAGE,
            ),
            (
                "code_write",
                "DENIED",
                crate::session_change::WRITE_ARGUMENTS_MESSAGE,
            ),
            ("code_change", "PATCH_NOT_UNIQUE", "arbitrary text"),
        ] {
            let call = self::call(name);
            assert!(ph_public_result(&call, &failure(code, hint), &["qa".into()], 128000).is_err());
        }
    }

    #[test]
    fn rejected_write_history_does_not_admit_success_or_foreign_error_bindings() {
        let call = call("code_write");
        for result in [
            failure("DENIED", "irrelevant"),
            json::parse(r#"{"code":"INVALID_ARGUMENTS","id":"foreign","ok":false}"#).unwrap(),
            json::parse(r#"{"code":"INVALID_ARGUMENTS","id":"recovery-1","ok":true}"#).unwrap(),
        ] {
            assert!(
                validate_public_history(&history(&call, &result), &["qa".into()], 128000).is_err()
            );
        }
        let read = self::call("code_read");
        let failure =
            json::parse(r#"{"code":"INVALID_ARGUMENTS","id":"recovery-1","ok":false}"#).unwrap();
        assert!(
            validate_public_history(&history(&read, &failure), &["qa".into()], 128000).is_err()
        );
    }
}
