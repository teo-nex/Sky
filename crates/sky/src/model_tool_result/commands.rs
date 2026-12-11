// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use super::budget::{
    CONTEXT_LIMIT, HARD_MAX_BYTES, PROTOCOL_ERROR, admit_raw_len, canonical_len, i32_exit,
    validate_budget, wall_seconds,
};
use super::fields::{pr_bool, pr_field, pr_object, pr_public_checks, pr_string};

use crate::json::JsonValue;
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
fn pc_argv_preflight(val: &JsonValue, max_bytes: usize) -> Result<&[JsonValue], &'static str> {
    let arr = match val {
        JsonValue::Array(a) => a.as_slice(),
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
            JsonValue::String(s) => s.as_str(),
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
pub(super) fn pc_command_shape(value: &JsonValue, max_bytes: usize) -> Result<(), &'static str> {
    let pairs = pr_object(value, &COMMAND_KEYS, max_bytes)?;
    let exit_val = pr_field(pairs, "exit_code")?;
    match exit_val {
        JsonValue::Null => {}
        JsonValue::Number(n) => {
            admit_raw_len(n.len(), max_bytes)?;
        }
        _ => return Err(PROTOCOL_ERROR),
    }
    let timed_out = pr_field(pairs, "timed_out")?;
    match timed_out {
        JsonValue::Bool(_) => {}
        _ => return Err(PROTOCOL_ERROR),
    }
    let wall_sec = pr_field(pairs, "wall_seconds")?;
    match wall_sec {
        JsonValue::Number(n) => {
            admit_raw_len(n.len(), max_bytes)?;
        }
        _ => return Err(PROTOCOL_ERROR),
    }
    let stdout_val = pr_field(pairs, "stdout")?;
    match stdout_val {
        JsonValue::String(s) => {
            admit_raw_len(s.len(), max_bytes)?;
        }
        _ => return Err(PROTOCOL_ERROR),
    }
    let stderr_val = pr_field(pairs, "stderr")?;
    match stderr_val {
        JsonValue::String(s) => {
            admit_raw_len(s.len(), max_bytes)?;
        }
        _ => return Err(PROTOCOL_ERROR),
    }
    let out_trunc = pr_field(pairs, "output_truncated")?;
    match out_trunc {
        JsonValue::Bool(_) => {}
        _ => return Err(PROTOCOL_ERROR),
    }
    Ok(())
}
pub(super) fn pc_receipt_shape(value: &JsonValue, max_bytes: usize) -> Result<(), &'static str> {
    let pairs = pr_object(value, &RECEIPT_KEYS, max_bytes)?;
    for &key in &["contract_digest", "operator_sha256", "revision"] {
        let f = pr_field(pairs, key)?;
        match f {
            JsonValue::String(s) => {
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
        JsonValue::String(s) => {
            admit_raw_len(s.len(), max_bytes)?;
            if s.is_empty() || s.len() > 128 {
                return Err(PROTOCOL_ERROR);
            }
        }
        _ => return Err(PROTOCOL_ERROR),
    }
    let cap_f = pr_field(pairs, "capability")?;
    match cap_f {
        JsonValue::String(s) => {
            admit_raw_len(s.len(), max_bytes)?;
        }
        _ => return Err(PROTOCOL_ERROR),
    }
    let passed_f = pr_field(pairs, "passed")?;
    match passed_f {
        JsonValue::Bool(_) => {}
        _ => return Err(PROTOCOL_ERROR),
    }
    let argv_f = pr_field(pairs, "effective_argv")?;
    let _ = pc_argv_preflight(argv_f, max_bytes)?;
    let cmd_f = pr_field(pairs, "command")?;
    pc_command_shape(cmd_f, max_bytes)?;
    Ok(())
}
fn pc_receipt_semantics(
    pairs: &[(String, JsonValue)],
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
        JsonValue::Array(a) => a.as_slice(),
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
        JsonValue::Object(p) => p.as_slice(),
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
pub fn pr_command(value: &JsonValue, max_bytes: usize) -> Result<Option<i32>, &'static str> {
    validate_budget(max_bytes)?;
    pc_command_shape(value, max_bytes)?;
    let clen = canonical_len(value, max_bytes)?;
    if clen > max_bytes {
        return Err(CONTEXT_LIMIT);
    }
    let pairs = match value {
        JsonValue::Object(p) => p.as_slice(),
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
    value: &JsonValue,
    public_checks: &[String],
    revision: &str,
    max_bytes: usize,
) -> Result<(), &'static str> {
    validate_budget(max_bytes)?;
    pr_public_checks(public_checks, max_bytes)?;
    admit_raw_len(revision.len(), max_bytes)?;
    pc_hex_str(revision)?;
    let arr = match value {
        JsonValue::Array(a) => a.as_slice(),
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
            JsonValue::Object(p) => p.as_slice(),
            _ => return Err(PROTOCOL_ERROR),
        };
        pc_receipt_semantics(pairs, public_checks[i].as_str(), revision, max_bytes)?;
    }
    Ok(())
}
