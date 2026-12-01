// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use std::collections::HashSet;
use std::sync::atomic::AtomicBool;

use crate::json::{self, JsonValue, MAX_DEPTH, MAX_JSON_BYTES};
use crate::stream_turn::Turn;
use crate::tool_call_id;
use crate::worker_tools::Tools;

pub const TOOL_NAMES: [&str; 12] = [
    "code_read",
    "code_search",
    "code_change",
    "code_write",
    "code_run",
    "code_verify",
    "code_task",
    "code_knowledge",
    "code_tools",
    "code_compute",
    "code_browser",
    "code_computer",
];

const INVALID_TURN: &str = "INVALID_TURN";
const MAX_CALLS: usize = 32;
// Share at most two full read pages among the reads in a model turn.
const MAX_BATCH_READ_CHARS: usize = 2 * crate::tool_text::MAX_CHAR_CAP;
const MAX_ARG_NODES_TOTAL: usize = 8192;

fn check_arguments_bounded(
    calls: &[crate::stream_turn::ToolCall],
) -> Result<(), &'static str> {
    let mut visited_nodes = 0usize;
    let mut total_bytes = 0usize;

    for call in calls {
        // Must be Object
        if call.arguments.as_object().is_none() {
            return Err(INVALID_TURN);
        }

        let mut pending = 1usize;
        let mut total_estimated = visited_nodes
            .checked_add(pending)
            .ok_or(INVALID_TURN)?;
        if total_estimated > MAX_ARG_NODES_TOTAL {
            return Err(INVALID_TURN);
        }

        // Iterative stack: (node_ref, depth)
        let mut stack: Vec<(&JsonValue, usize)> = vec![(&call.arguments, 1)];

        while let Some((node, depth)) = stack.pop() {
            pending -= 1;
            if depth > MAX_DEPTH {
                return Err(INVALID_TURN);
            }
            visited_nodes = visited_nodes.checked_add(1).ok_or(INVALID_TURN)?;
            if visited_nodes > MAX_ARG_NODES_TOTAL {
                return Err(INVALID_TURN);
            }

            match node {
                JsonValue::Null => {
                    total_bytes = total_bytes.checked_add(4).ok_or(INVALID_TURN)?;
                }
                JsonValue::Bool(b) => {
                    let b_len = if *b { 4 } else { 5 };
                    total_bytes = total_bytes.checked_add(b_len).ok_or(INVALID_TURN)?;
                }
                JsonValue::Number(n) => {
                    total_bytes = total_bytes.checked_add(n.len()).ok_or(INVALID_TURN)?;
                }
                JsonValue::String(s) => {
                    total_bytes = total_bytes.checked_add(s.len()).ok_or(INVALID_TURN)?;
                }
                JsonValue::Array(items) => {
                    let next_depth = depth.checked_add(1).ok_or(INVALID_TURN)?;
                    if next_depth > MAX_DEPTH && !items.is_empty() {
                        return Err(INVALID_TURN);
                    }
                    let count = items.len();
                    let new_total = visited_nodes
                        .checked_add(pending)
                        .and_then(|sum| sum.checked_add(count))
                        .ok_or(INVALID_TURN)?;
                    if new_total > MAX_ARG_NODES_TOTAL {
                        return Err(INVALID_TURN);
                    }
                    stack.reserve(count);
                    for item in items {
                        stack.push((item, next_depth));
                    }
                    pending = pending.checked_add(count).ok_or(INVALID_TURN)?;
                }
                JsonValue::Object(entries) => {
                    let next_depth = depth.checked_add(1).ok_or(INVALID_TURN)?;
                    if next_depth > MAX_DEPTH && !entries.is_empty() {
                        return Err(INVALID_TURN);
                    }
                    let count = entries.len();
                    let new_total = visited_nodes
                        .checked_add(pending)
                        .and_then(|sum| sum.checked_add(count))
                        .ok_or(INVALID_TURN)?;
                    if new_total > MAX_ARG_NODES_TOTAL {
                        return Err(INVALID_TURN);
                    }
                    stack.reserve(count);
                    for (k, v) in entries {
                        total_bytes = total_bytes.checked_add(k.len()).ok_or(INVALID_TURN)?;
                        if total_bytes > MAX_JSON_BYTES {
                            return Err(INVALID_TURN);
                        }
                        stack.push((v, next_depth));
                    }
                    pending = pending.checked_add(count).ok_or(INVALID_TURN)?;
                }
            }

            if total_bytes > MAX_JSON_BYTES {
                return Err(INVALID_TURN);
            }
        }
    }

    Ok(())
}

fn prepare_request_lines(turn: &Turn) -> Result<Vec<String>, &'static str> {
    let call_count = turn.tool_calls.len();

    // Whole Turn finish invariants
    if call_count == 0 {
        if turn.finish_reason != "stop" {
            return Err(INVALID_TURN);
        }
        return Ok(Vec::new());
    }

    if call_count > MAX_CALLS {
        return Err(INVALID_TURN);
    }

    if turn.finish_reason != "tool_calls" {
        return Err(INVALID_TURN);
    }

    // Indices contiguous 0..n-1, unique IDs, exact TOOL_NAMES, ID validation
    let mut seen_ids = HashSet::with_capacity(call_count);

    for (pos, call) in turn.tool_calls.iter().enumerate() {
        if call.index != pos as u64 {
            return Err(INVALID_TURN);
        }

        if tool_call_id::validate(&call.id).is_err() {
            return Err(INVALID_TURN);
        }

        if !seen_ids.insert(&call.id) {
            return Err(INVALID_TURN);
        }

        if !TOOL_NAMES.contains(&call.name.as_str()) {
            return Err(INVALID_TURN);
        }
    }

    // Arguments bounding: object check, depth <= 64, nodes <= 8192 total, byte size <= 256000
    check_arguments_bounded(&turn.tool_calls)?;

    // Prepare canonical JSON lines and validate via parse roundtrip
    let mut lines = Vec::with_capacity(call_count);

    for call in &turn.tool_calls {
        let envelope = JsonValue::Object(vec![
            ("id".to_string(), JsonValue::String(call.id.clone())),
            ("tool".to_string(), JsonValue::String(call.name.clone())),
            ("arguments".to_string(), call.arguments.clone()),
        ]);

        let line = json::stringify(&envelope);
        if line.len() > MAX_JSON_BYTES {
            return Err(INVALID_TURN);
        }

        // Validate via parse roundtrip: rejects duplicate keys/manual Number lexemes
        let parsed = json::parse(&line).map_err(|_| INVALID_TURN)?;
        if json::stringify(&parsed) != line {
            return Err(INVALID_TURN);
        }

        lines.push(line);
    }

    Ok(lines)
}

pub fn validate(turn: &Turn) -> Result<(), &'static str> {
    prepare_request_lines(turn).map(|_| ())
}

pub fn dispatch(
    turn: &Turn,
    tools: &mut Tools,
    cancel: &AtomicBool,
) -> Result<Vec<JsonValue>, &'static str> {
    let lines = prepare_request_lines(turn)?;
    let mut results = Vec::with_capacity(lines.len());
    let reads = turn.tool_calls.iter().filter(|call| call.name == "code_read").count();
    let read_limit = (MAX_BATCH_READ_CHARS / reads.max(1)).min(crate::tool_text::MAX_CHAR_CAP);
    for line in lines {
        results.push(tools.dispatch_with_read_limit(&line, cancel, read_limit));
    }
    Ok(results)
}
