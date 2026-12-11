// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use super::budget::{
    CONTEXT_LIMIT, PROTOCOL_ERROR, admit_raw_len, canonical_len, counter, validate_budget,
};
use super::commands::{pc_command_shape, pc_receipt_shape, pr_command, pr_receipts};
use super::fields::{pr_bool, pr_field, pr_hex, pr_id, pr_object, pr_public_checks, pr_string};
use super::task::{rt_task_action, rt_task_shape};

use crate::json::JsonValue;
#[derive(Copy, Clone, PartialEq, Eq)]
pub(super) enum RvTool {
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
pub(super) fn rv_tool(name: &str) -> Result<RvTool, &'static str> {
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

pub(super) fn rv_ui_kind(name: &str) -> Option<crate::ui_guard::UiKind> {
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
fn rv_str_len(v: &JsonValue) -> Result<usize, &'static str> {
    match v {
        JsonValue::String(s) => Ok(s.len()),
        _ => Err(PROTOCOL_ERROR),
    }
}
pub(super) fn rv_tool_call_id(id: &str) -> Result<(), &'static str> {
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
    result: &JsonValue,
    public_checks: &[String],
    max_bytes: usize,
) -> Result<(), &'static str> {
    validate_budget(max_bytes)?;
    if call.name == "code_compute" && result.get("ok").and_then(JsonValue::as_bool) == Some(true) {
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
        JsonValue::Object(entries) => {
            let len = entries.len();
            if !(4..=7).contains(&len) && !(call.name == "code_read" && len == 8) {
                return Err(PROTOCOL_ERROR);
            }
            for (k, v) in entries.iter() {
                admit_raw_len(k.len(), max_bytes)?;
                match v {
                    JsonValue::String(s) => admit_raw_len(s.len(), max_bytes)?,
                    JsonValue::Number(n) => admit_raw_len(n.len(), max_bytes)?,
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
                    JsonValue::Null => {}
                    JsonValue::String(s) => {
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
                    JsonValue::Array(a) => a.as_slice(),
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
                    if result.get("truncated") != Some(&JsonValue::Bool(true))
                        || txt.is_empty()
                        || Some(next.sha256.as_str())
                            != result.get("sha256").and_then(JsonValue::as_str)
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
                                .and_then(JsonValue::as_str)
                                .ok_or(PROTOCOL_ERROR)?;
                            if digest != crate::sha256::hex(content.as_bytes()) {
                                return Err(PROTOCOL_ERROR);
                            }
                        }
                    }
                    "delete" => match sha_val {
                        JsonValue::Null => {}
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
                            JsonValue::Object(reads) => {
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
                            JsonValue::Array(rows) => {
                                for row in rows.iter() {
                                    match row {
                                        JsonValue::Object(rf) => {
                                            let dact =
                                                pr_string(pr_field(rf, "action")?, 16, max_bytes)?;
                                            match dact {
                                                "create" | "replace" | "delete" => {}
                                                _ => return Err(PROTOCOL_ERROR),
                                            }
                                            match pr_field(rf, "original")? {
                                                JsonValue::Null => {}
                                                h => {
                                                    let _ = pr_hex(h, max_bytes)?;
                                                }
                                            }
                                            match pr_field(rf, "current")? {
                                                JsonValue::Null => {}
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
