// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use super::budget::PROTOCOL_ERROR;
use super::fields::{pr_bool, pr_field, pr_object, pr_string};

const HP_CHK_KEYS: &[&str] = &["exit_code", "id", "passed"];

const DIAGNOSTIC_STREAM_BYTES: usize = 2048;
pub(super) const DIAGNOSTIC_TOTAL_BYTES: usize = 4096;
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

pub(super) fn project_check_diagnostic(
    command: &crate::json::JsonValue,
    budget: &mut usize,
) -> Result<crate::json::JsonValue, &'static str> {
    use crate::json::JsonValue as J;
    let fields = command.as_object().ok_or(PROTOCOL_ERROR)?;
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

pub(super) fn hp_check_fields(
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

pub(super) fn hp_diagnostic_bytes(fields: &[(String, crate::json::JsonValue)]) -> usize {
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
