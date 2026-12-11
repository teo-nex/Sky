// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

//! One policy for fresh and resumed sessions. Recovery only allows
//! the next turn. Every failed result still has to pass protocol validation.
use super::{JsonValue, one_turn};
use crate::{model_tool_result, sealed::Draft, stream_turn::ToolCall};

pub(super) fn ids_match(turn: &one_turn::Outcome) -> bool {
    turn.tool_calls
        .iter()
        .zip(&turn.tool_results)
        .all(|(call, result)| {
            result.get("id").and_then(JsonValue::as_str) == Some(call.id.as_str())
        })
}

pub(super) fn results_accepted(
    turn: &one_turn::Outcome,
    draft: &Draft,
    max_bytes: usize,
    index: usize,
    readonly_recovery: &mut Option<usize>,
) -> bool {
    for (i, result) in turn.tool_results.iter().enumerate() {
        if result.get("ok") == Some(&JsonValue::Bool(true)) {
            continue;
        }
        let Some(call) = turn.tool_calls.get(i) else {
            return false;
        };
        let recoverable = match result.as_object().map(Vec::len) {
            Some(4) => can_retry(
                draft,
                call,
                result.get("code").and_then(JsonValue::as_str),
                index,
                readonly_recovery,
            ),
            Some(7) => command_failed(call, result, max_bytes),
            _ => false,
        };
        if !recoverable
            || model_tool_result::validate(call, result, &draft.checks, max_bytes).is_err()
        {
            return false;
        }
    }
    true
}

fn command_failed(call: &ToolCall, result: &JsonValue, max_bytes: usize) -> bool {
    if call.name != "code_run"
        || result.get("code").and_then(JsonValue::as_str) != Some("COMMAND_FAILED")
    {
        return false;
    }
    let Some(command) = result.get("command") else {
        return false;
    };
    command.get("timed_out") == Some(&JsonValue::Bool(false))
        && command.get("output_truncated") == Some(&JsonValue::Bool(false))
        && command.get("exit_code").is_some_and(|exit| {
            matches!(
                model_tool_result::i32_exit(exit, max_bytes),
                Ok(Some(1..=255))
            )
        })
}

fn can_retry(
    draft: &Draft,
    call: &ToolCall,
    code: Option<&str>,
    turn: usize,
    recovery: &mut Option<usize>,
) -> bool {
    match (call.name.as_str(), code) {
        (
            "code_read" | "code_search" | "code_change" | "code_write" | "code_run" | "code_verify"
            | "code_task" | "code_browser" | "code_computer" | "code_tools" | "code_compute",
            Some("INVALID_ARGUMENTS"),
        ) => true,
        (
            "code_change" | "code_write",
            Some("PATCH_NOT_UNIQUE" | "STALE_READ" | "FILE_EXISTS" | "FILE_NOT_FOUND"),
        ) => true,
        ("code_read" | "code_compute", Some("FILE_NOT_FOUND" | "STALE_READ")) => true,
        ("code_read" | "code_search" | "code_compute", Some("DENIED" | "INVALID_UTF8")) => true,
        _ => recover_readonly_edit(draft, call, code, turn, recovery),
    }
}

// A refused edit of a declared input can be corrected without granting a write.
pub(super) fn recover_readonly_edit(
    draft: &crate::sealed::Draft,
    call: &crate::stream_turn::ToolCall,
    code: Option<&str>,
    turn: usize,
    recovery_turn: &mut Option<usize>,
) -> bool {
    if code != Some("DENIED") || !matches!(call.name.as_str(), "code_write" | "code_change") {
        return false;
    }
    let Some(path) = call.arguments.get("path").and_then(JsonValue::as_str) else {
        return false;
    };
    if !draft.inputs.iter().any(|entry| entry == path)
        || draft.write_scope.iter().any(|entry| entry == path)
    {
        return false;
    }
    *recovery_turn.get_or_insert(turn) == turn
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_command_requires_complete_output_and_nonzero_process_exit() {
        let call = ToolCall {
            name: "code_run".into(),
            arguments: JsonValue::Null,
            id: "check".into(),
            index: 0,
        };
        for (exit, timeout, truncated, expected) in [
            ("1", "false", "false", true),
            ("255", "false", "false", true),
            ("0", "false", "false", false),
            ("256", "false", "false", false),
            ("null", "false", "false", false),
            ("1", "true", "false", false),
            ("1", "false", "true", false),
            ("1", "false", "null", false),
        ] {
            let raw = format!(
                r#"{{"code":"COMMAND_FAILED","command":{{"exit_code":{exit},"timed_out":{timeout},"output_truncated":{truncated}}}}}"#
            );
            let result = crate::json::parse(&raw).unwrap();
            assert_eq!(command_failed(&call, &result, 192000), expected, "{raw}");
        }
    }
}
