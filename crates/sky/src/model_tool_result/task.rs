// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use super::budget::{PROTOCOL_ERROR, admit_raw_len, counter, validate_budget};
use super::fields::{pr_bool, pr_field, pr_object, pr_string};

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
pub(super) fn tp_check_min_arr(len: usize, max_bytes: usize) -> Result<(), &'static str> {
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
