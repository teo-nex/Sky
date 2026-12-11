// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

//! Per-turn telemetry of the Sky 4.9 `model_loop`.
//!
//! `start` announces the turn and puts the live status into `model_thinking`;
//! `finish` reports the outcome and settles the live status on `turn_done` or
//! `turn_error`. Both take the one-based turn number as-is, so no index math
//! is needed here.

use std::time::Instant;

use crate::json::JsonValue;

/// Number of messages committed to the transcript for this turn.
fn message_count(messages: &JsonValue) -> usize {
    match messages {
        JsonValue::Array(items) => items.len(),
        _ => 0,
    }
}

/// The one-based turn number as a JSON number, for the live log.
fn turn_number(turn: usize) -> JsonValue {
    JsonValue::Number(turn.to_string())
}

/// An optional string field as a JSON value (`null` when absent).
fn optional_string(value: &Option<String>) -> JsonValue {
    match value {
        Some(text) => JsonValue::String(text.clone()),
        None => JsonValue::Null,
    }
}

/// Announce a turn and mark it as thinking.
pub(super) fn start(turn: usize, messages: &JsonValue) -> Instant {
    let message_count = message_count(messages);
    let started = Instant::now();

    let turn_json = turn_number(turn);
    let messages_json = JsonValue::Number(message_count.to_string());

    crate::telemetry::emit("turn_start", &[("turn", crate::telemetry::number(turn))]);
    crate::live_log::emit(vec![
        ("event".into(), JsonValue::String("turn_start".into())),
        ("turn".into(), turn_json.clone()),
        ("messages".into(), messages_json.clone()),
    ]);
    crate::live_log::update_status(vec![
        ("phase".into(), JsonValue::String("model_thinking".into())),
        ("turn".into(), turn_json),
        ("messages".into(), messages_json),
    ]);

    started
}

/// Report the finished turn and settle the live status.
pub(super) fn finish(turn: usize, started: Instant, outcome: &crate::one_turn::Outcome) {
    let elapsed = started.elapsed();

    let turn_json = turn_number(turn);
    let tool_names: Vec<JsonValue> = outcome
        .tool_calls
        .iter()
        .map(|call| JsonValue::String(call.name.clone()))
        .collect();
    let finish_reason = optional_string(&outcome.finish_reason);
    let error = optional_string(&outcome.error);
    let ok = outcome.error.is_none();
    let tool_call_count = outcome.tool_calls.len();

    crate::telemetry::emit(
        "turn_done",
        &[
            ("turn", crate::telemetry::number(turn)),
            ("elapsed_ms", crate::telemetry::elapsed(elapsed)),
            ("ok", JsonValue::Bool(ok)),
            ("tool_calls", crate::telemetry::number(tool_call_count)),
        ],
    );
    crate::live_log::emit(vec![
        ("event".into(), JsonValue::String("turn_done".into())),
        ("turn".into(), turn_json.clone()),
        (
            "elapsed_ms".into(),
            JsonValue::Number(elapsed.as_millis().to_string()),
        ),
        ("tool_calls".into(), JsonValue::Array(tool_names.clone())),
        ("finish_reason".into(), finish_reason),
        ("error".into(), error.clone()),
    ]);
    crate::live_log::update_status(vec![
        (
            "phase".into(),
            JsonValue::String(if ok { "turn_done" } else { "turn_error" }.into()),
        ),
        ("turn".into(), turn_json),
        ("last_tools".into(), JsonValue::Array(tool_names)),
        ("error".into(), error),
    ]);
}
