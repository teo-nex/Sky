// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use crate::{
    json::{self, JsonValue},
    model_client::{Client, Deadline},
    model_history, one_turn,
    worker_tools::Tools,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

pub const INVALID_ARGUMENT: &str = "INVALID_ARGUMENT";
pub const CONTEXT_LIMIT: &str = "CONTEXT_LIMIT";
pub const TOOL_FAILED: &str = "TOOL_FAILED";
pub const SESSION_TERMINAL: &str = "SESSION_TERMINAL";
pub const PROTOCOL_ERROR: &str = "PROTOCOL_ERROR";
pub const TURN_BUDGET_EXCEEDED: &str = "TURN_BUDGET_EXCEEDED";
pub const CANCELLED: &str = "CANCELLED";
pub const DEADLINE_EXCEEDED: &str = "DEADLINE_EXCEEDED";
pub const INVALID_TURN: &str = "INVALID_TURN";
pub const OUTPUT_LIMIT: &str = "OUTPUT_LIMIT";

pub struct Limits {
    pub max_turns: usize,
    pub max_tool_calls: usize,
    pub max_context_bytes: usize,
}

pub struct Outcome {
    pub messages: JsonValue,
    pub turns: Vec<one_turn::Outcome>,
    pub error: Option<String>,
}

mod briefing;
mod completion;
mod history;
mod recovery;
mod resume;

use briefing::compile_briefing_messages;
use completion::*;
pub(crate) use history::REPEATED_READ_PREFIX;
use history::*;
pub use resume::run_resume;
#[cfg(feature = "study-source-prefill-core")]
#[path = "source_prefill.rs"]
mod source_prefill;

pub fn run(
    client: &Client,
    messages: &JsonValue,
    tools: &mut Tools,
    limits: Limits,
    deadline: impl Into<Deadline>,
    cancel: &AtomicBool,
) -> Outcome {
    run_with_feedback(client, messages, tools, limits, deadline, cancel, None)
}

pub fn run_with_feedback(
    client: &Client,
    messages: &JsonValue,
    tools: &mut Tools,
    limits: Limits,
    deadline: impl Into<Deadline>,
    cancel: &AtomicBool,
    feedback_state: Option<&std::path::Path>,
) -> Outcome {
    run_with_submission(
        client,
        messages,
        tools,
        limits,
        deadline,
        cancel,
        Submission::new(feedback_state, false),
    )
}

pub(crate) enum Submission<'a> {
    Optional,
    WorkspaceReport,
    Parent(&'a std::path::Path),
}

impl<'a> Submission<'a> {
    pub(crate) fn new(parent: Option<&'a std::path::Path>, require_report: bool) -> Self {
        match parent {
            Some(state) => Self::Parent(state),
            None if require_report => Self::WorkspaceReport,
            None => Self::Optional,
        }
    }
}

pub(crate) fn run_with_submission(
    client: &Client,
    messages: &JsonValue,
    tools: &mut Tools,
    limits: Limits,
    deadline: impl Into<Deadline>,
    cancel: &AtomicBool,
    submission: Submission<'_>,
) -> Outcome {
    let (feedback_state, reminder, max_reminders) = match submission {
        Submission::Parent(state) => (Some(state), PARENT_REMINDER, 2),
        Submission::WorkspaceReport => (None, REPORT_REMINDER, 1),
        Submission::Optional => (None, "", 0),
    };
    let mut review_round = 0u64;
    let mut budget_notice = BudgetNotices::default();
    let deadline: Deadline = deadline.into();
    let effective_deadline = deadline.min(tools.deadline());
    tools.set_request_deadline(deadline);
    if (limits.max_turns != 0 && (limits.max_turns < 1 || limits.max_turns > 40))
        || (limits.max_tool_calls != usize::MAX && limits.max_tool_calls > 128)
        || limits.max_context_bytes < 1
        || limits.max_context_bytes > crate::sealed::MAX_CONTEXT_BUDGET as usize
    {
        return Outcome {
            messages: JsonValue::Array(Vec::new()),
            turns: Vec::new(),
            error: Some(INVALID_ARGUMENT.to_string()),
        };
    }

    if let Err(e) = model_history::validate_initial(messages, limits.max_context_bytes) {
        return Outcome {
            messages: JsonValue::Array(Vec::new()),
            turns: Vec::new(),
            error: Some(e.to_string()),
        };
    }

    let mut committed = {
        let mut compiled = compile_briefing_messages(
            &tools.prepared().authority().draft,
            messages,
            crate::model_interface::duplicate_run(
                &tools.prepared().authority().draft,
                tools.prepared().policy(),
            ),
            client.economy(),
        );
        if feedback_state.is_some() {
            parent_completion_briefing(&mut compiled);
        }
        if let Err(e) = model_history::validate_compiled(&compiled, limits.max_context_bytes) {
            return Outcome {
                messages: JsonValue::Array(Vec::new()),
                turns: Vec::new(),
                error: Some(e.to_string()),
            };
        }
        compiled
    };
    let mut turns_record = Vec::new();
    let mut readonly_recovery_turn = None;
    #[cfg(not(feature = "study-source-prefill-core"))]
    let mut total_tool_calls_used: usize = 0;
    #[cfg(feature = "study-source-prefill-core")]
    let mut total_tool_calls_used = match source_prefill::run(
        &mut committed,
        tools,
        &limits,
        effective_deadline,
        cancel,
        client.economy().prefill_sources,
        client.economy().prefill_references,
    ) {
        Ok(used) => used,
        Err(error) => {
            return Outcome {
                messages: committed,
                turns: turns_record,
                error: Some(error.to_string()),
            };
        }
    };
    let mut json_corrections: usize = 0;
    let mut invalid_turn_corrections: usize = 0;
    let mut incomplete_completion_corrections: usize = 0;
    let mut report_recovery_requests: Option<u8> = None;
    let mut turn_idx: usize = 0;

    loop {
        let current_deadline = deadline.min(tools.deadline());
        if cancel.load(Ordering::Relaxed) {
            return Outcome {
                messages: committed,
                turns: turns_record,
                error: Some(CANCELLED.to_string()),
            };
        }
        if Instant::now() >= current_deadline {
            return Outcome {
                messages: committed,
                turns: turns_record,
                error: Some(DEADLINE_EXCEEDED.to_string()),
            };
        }
        if tools.is_terminal() {
            return Outcome {
                messages: committed,
                turns: turns_record,
                error: Some(SESSION_TERMINAL.to_string()),
            };
        }

        let remaining_tool_calls = if limits.max_tool_calls == usize::MAX {
            usize::MAX
        } else {
            limits.max_tool_calls.saturating_sub(total_tool_calls_used)
        };

        let msg_count = match &committed {
            JsonValue::Array(a) => a.len(),
            _ => 0,
        };
        let turn_started = Instant::now();
        crate::telemetry::emit(
            "turn_start",
            &[("turn", crate::telemetry::number(turn_idx + 1))],
        );
        crate::live_log::emit(vec![
            ("event".into(), JsonValue::String("turn_start".into())),
            ("turn".into(), JsonValue::Number((turn_idx + 1).to_string())),
            ("messages".into(), JsonValue::Number(msg_count.to_string())),
        ]);
        crate::live_log::update_status(vec![
            ("phase".into(), JsonValue::String("model_thinking".into())),
            ("turn".into(), JsonValue::Number((turn_idx + 1).to_string())),
            ("messages".into(), JsonValue::Number(msg_count.to_string())),
        ]);
        if max_reminders > 0 && remaining_tool_calls == 0 {
            return Outcome {
                messages: committed,
                turns: turns_record,
                error: Some("TOOL_BUDGET_EXCEEDED".into()),
            };
        }
        if let Some(remaining) = &mut report_recovery_requests {
            if *remaining == 0 {
                return Outcome {
                    messages: committed,
                    turns: turns_record,
                    error: Some("INCOMPLETE_SUBMISSION".into()),
                };
            }
            *remaining -= 1;
        }
        let turn_outcome = one_turn::run_with_tool_limit(
            client,
            &committed,
            tools,
            current_deadline,
            cancel,
            remaining_tool_calls,
        );
        let tool_names: Vec<JsonValue> = turn_outcome
            .tool_calls
            .iter()
            .map(|c| JsonValue::String(c.name.clone()))
            .collect();
        crate::telemetry::emit(
            "turn_done",
            &[
                ("turn", crate::telemetry::number(turn_idx + 1)),
                (
                    "elapsed_ms",
                    crate::telemetry::elapsed(turn_started.elapsed()),
                ),
                ("ok", JsonValue::Bool(turn_outcome.error.is_none())),
                (
                    "tool_calls",
                    crate::telemetry::number(turn_outcome.tool_calls.len()),
                ),
            ],
        );
        crate::live_log::emit(vec![
            ("event".into(), JsonValue::String("turn_done".into())),
            ("turn".into(), JsonValue::Number((turn_idx + 1).to_string())),
            (
                "elapsed_ms".into(),
                JsonValue::Number(turn_started.elapsed().as_millis().to_string()),
            ),
            ("tool_calls".into(), JsonValue::Array(tool_names.clone())),
            (
                "finish_reason".into(),
                turn_outcome
                    .finish_reason
                    .clone()
                    .map(JsonValue::String)
                    .unwrap_or(JsonValue::Null),
            ),
            (
                "error".into(),
                turn_outcome
                    .error
                    .clone()
                    .map(JsonValue::String)
                    .unwrap_or(JsonValue::Null),
            ),
        ]);
        crate::live_log::update_status(vec![
            (
                "phase".into(),
                JsonValue::String(
                    if turn_outcome.error.is_some() {
                        "turn_error"
                    } else {
                        "turn_done"
                    }
                    .into(),
                ),
            ),
            ("turn".into(), JsonValue::Number((turn_idx + 1).to_string())),
            ("last_tools".into(), JsonValue::Array(tool_names)),
            (
                "error".into(),
                turn_outcome
                    .error
                    .clone()
                    .map(JsonValue::String)
                    .unwrap_or(JsonValue::Null),
            ),
        ]);

        // Only typed, fully received, known-usage rejections can reach this path.
        // JSON syntax and misplaced completion share the same finite correction budget.
        // No part of the original batch has been dispatched.
        if matches!(
            turn_outcome.error.as_deref(),
            Some(
                crate::tool_json_recovery::INVALID_TOOL_JSON
                    | crate::tool_json_recovery::INVALID_COMPLETE_POSITION
            )
        ) {
            let record = turn_outcome
                .rejected_tool_turn
                .as_ref()
                .expect("typed rejected batch");
            let attempted = record.call_count();
            let limit_code = record.limit_code();
            let next = append_rejected_json(&committed, record, limits.max_context_bytes);
            total_tool_calls_used = total_tool_calls_used.saturating_add(attempted);
            turns_record.push(turn_outcome);
            if json_corrections >= crate::tool_json_recovery::MAX_CORRECTIONS {
                return Outcome {
                    messages: committed,
                    turns: turns_record,
                    error: Some(limit_code.into()),
                };
            }
            if limits.max_turns != 0 && turn_idx + 1 >= limits.max_turns {
                return Outcome {
                    messages: committed,
                    turns: turns_record,
                    error: Some(TURN_BUDGET_EXCEEDED.into()),
                };
            }
            if limits.max_tool_calls != usize::MAX && total_tool_calls_used >= limits.max_tool_calls
            {
                return Outcome {
                    messages: committed,
                    turns: turns_record,
                    error: Some("TOOL_BUDGET_EXCEEDED".into()),
                };
            }
            committed = match next {
                Ok(value) => value,
                Err(error) => {
                    return Outcome {
                        messages: committed,
                        turns: turns_record,
                        error: Some(error.into()),
                    };
                }
            };
            json_corrections += 1;
            turn_idx += 1;
            continue;
        }

        let selected = &tools.prepared().authority().draft.checks;
        let result_budget = receipt_budget(
            crate::model_completion::verified(&turn_outcome, selected),
            limits.max_context_bytes,
        );
        for (call, res) in turn_outcome
            .tool_calls
            .iter()
            .zip(turn_outcome.tool_results.iter())
        {
            if let Err(e) = crate::model_tool_result::validate(call, res, selected, result_budget) {
                turns_record.push(turn_outcome);
                let return_msgs = if e == PROTOCOL_ERROR {
                    JsonValue::Array(Vec::new())
                } else {
                    committed
                };
                return Outcome {
                    messages: return_msgs,
                    turns: turns_record,
                    error: Some(e.to_string()),
                };
            }
        }

        if let Some(err) = turn_outcome.error.clone() {
            let is_invalid_turn = err == INVALID_TURN
                && turn_outcome.finish_reason.as_deref() == Some("tool_calls")
                && turn_outcome.tool_calls.is_empty()
                && turn_outcome.tool_results.is_empty();
            let is_output_limit = err == OUTPUT_LIMIT
                && turn_outcome.finish_reason.as_deref() == Some("length")
                && turn_outcome.tool_calls.is_empty()
                && turn_outcome.tool_results.is_empty();

            if (is_invalid_turn || is_output_limit) && invalid_turn_corrections < 2 {
                turns_record.push(turn_outcome);
                if limits.max_turns != 0 && turn_idx + 1 >= limits.max_turns {
                    return Outcome {
                        messages: committed,
                        turns: turns_record,
                        error: Some(TURN_BUDGET_EXCEEDED.to_string()),
                    };
                }

                let feedback_text = if is_output_limit {
                    "The previous response exhausted the output budget before completing, and no tools were run. Continue from the committed state with a concise valid tool call. When the task is done, submit the current revision with code_verify complete:true."
                } else {
                    "The previous tool-call turn was rejected before any tools ran. Return a valid call to an advertised tool using its exact schema. When the task is done, submit the current revision with code_verify complete:true."
                };
                let feedback_msg = JsonValue::Object(vec![
                    ("role".to_string(), JsonValue::String("user".to_string())),
                    (
                        "content".to_string(),
                        JsonValue::String(feedback_text.to_string()),
                    ),
                ]);

                // Build the optional truncated-turn partial without touching
                // committed; error paths below still return it unmodified.
                let partial_msg = if is_output_limit {
                    let previous = turns_record.last().expect("recorded truncated turn");
                    let mut partial = vec![
                        ("role".into(), JsonValue::String("assistant".into())),
                        (
                            "content".into(),
                            if previous.content.as_deref().is_none_or(str::is_empty)
                                && previous
                                    .reasoning_content
                                    .as_deref()
                                    .is_some_and(|s| !s.is_empty())
                            {
                                JsonValue::Null
                            } else {
                                JsonValue::String(previous.content.clone().unwrap_or_default())
                            },
                        ),
                    ];
                    if let Some(reasoning) = &previous.reasoning_content {
                        partial.push((
                            "reasoning_content".into(),
                            JsonValue::String(committed_reasoning(reasoning).into_owned()),
                        ));
                    }
                    Some(JsonValue::Object(partial))
                } else {
                    None
                };
                let (committed_len, old_count) = match correction_committed_len(
                    &committed,
                    partial_msg.as_ref(),
                    limits.max_context_bytes,
                ) {
                    Ok(v) => v,
                    Err(e) => {
                        return Outcome {
                            messages: committed,
                            turns: turns_record,
                            error: Some(e.to_string()),
                        };
                    }
                };
                let feedback_len =
                    match canonical_json_len(&feedback_msg, 0, limits.max_context_bytes) {
                        Ok(l) => l,
                        Err(e) => {
                            return Outcome {
                                messages: committed,
                                turns: turns_record,
                                error: Some(e.to_string()),
                            };
                        }
                    };
                let sep_len = if old_count > 0 { 1usize } else { 0usize };

                let total_len = match committed_len
                    .checked_add(sep_len)
                    .and_then(|l| l.checked_add(feedback_len))
                {
                    Some(l) if l <= limits.max_context_bytes => l,
                    _ => {
                        return Outcome {
                            messages: committed,
                            turns: turns_record,
                            error: Some(CONTEXT_LIMIT.to_string()),
                        };
                    }
                };
                let _ = total_len;

                // Every fallible check has passed, so the original committed
                // is no longer returned anywhere below: move its items into
                // the next history instead of deep-cloning the whole tree.
                let committed_was_array = matches!(committed, JsonValue::Array(_));
                let mut next_committed = match &mut committed {
                    JsonValue::Array(arr) => std::mem::take(arr),
                    _ => Vec::new(),
                };
                if committed_was_array {
                    if let Some(partial) = partial_msg {
                        next_committed.push(partial);
                    }
                }
                next_committed.push(feedback_msg);
                committed = JsonValue::Array(next_committed);
                invalid_turn_corrections += 1;
                turn_idx = match turn_idx.checked_add(1) {
                    Some(n) => n,
                    None => {
                        return Outcome {
                            messages: committed,
                            turns: turns_record,
                            error: Some(TURN_BUDGET_EXCEEDED.to_string()),
                        };
                    }
                };
                continue;
            }

            turns_record.push(turn_outcome);
            return Outcome {
                messages: committed,
                turns: turns_record,
                error: Some(err),
            };
        }

        let tool_calls_count = turn_outcome.tool_calls.len();
        let tool_results_count = turn_outcome.tool_results.len();

        // Verify ok=false on any result
        if !recovery::results_accepted(
            &turn_outcome,
            &tools.prepared().authority().draft,
            limits.max_context_bytes,
            turns_record.len(),
            &mut readonly_recovery_turn,
        ) {
            turns_record.push(turn_outcome);
            return Outcome {
                messages: committed,
                turns: turns_record,
                error: Some(if cancel.load(Ordering::Acquire) {
                    CANCELLED.to_string()
                } else {
                    TOOL_FAILED.to_string()
                }),
            };
        }

        // Verify calls count matches results count
        if tool_calls_count != tool_results_count {
            turns_record.push(turn_outcome);
            return Outcome {
                messages: committed,
                turns: turns_record,
                error: Some(PROTOCOL_ERROR.to_string()),
            };
        }

        // A report or parent review needs a verified submission before stopping.
        if tool_calls_count == 0 {
            turns_record.push(turn_outcome);
            if max_reminders > 0 {
                if incomplete_completion_corrections >= max_reminders {
                    return Outcome {
                        messages: committed,
                        turns: turns_record,
                        error: Some("INCOMPLETE_SUBMISSION".into()),
                    };
                }
                if limits.max_turns != 0 && turn_idx + 1 >= limits.max_turns {
                    return Outcome {
                        messages: committed,
                        turns: turns_record,
                        error: Some(TURN_BUDGET_EXCEEDED.into()),
                    };
                }
                committed = match incomplete_completion(
                    &committed,
                    turns_record.last().unwrap(),
                    limits.max_context_bytes,
                    reminder,
                ) {
                    Ok(next) => next,
                    Err(error) => {
                        return Outcome {
                            messages: committed,
                            turns: turns_record,
                            error: Some(error.into()),
                        };
                    }
                };
                if feedback_state.is_none() {
                    // One request to write the report and one to verify it.
                    report_recovery_requests = Some(2);
                }
                incomplete_completion_corrections += 1;
                turn_idx += 1;
                continue;
            }
            return Outcome {
                messages: committed,
                turns: turns_record,
                error: None,
            };
        }

        total_tool_calls_used = match total_tool_calls_used.checked_add(tool_calls_count) {
            Some(t) => t,
            None => {
                turns_record.push(turn_outcome);
                return Outcome {
                    messages: committed,
                    turns: turns_record,
                    error: Some(PROTOCOL_ERROR.to_string()),
                };
            }
        };

        if tools.is_terminal() {
            turns_record.push(turn_outcome);
            return Outcome {
                messages: committed,
                turns: turns_record,
                error: Some(SESSION_TERMINAL.to_string()),
            };
        }

        // Validate IDs match in exact order
        if !recovery::ids_match(&turn_outcome) {
            turns_record.push(turn_outcome);
            return Outcome {
                messages: committed,
                turns: turns_record,
                error: Some(PROTOCOL_ERROR.to_string()),
            };
        }

        let decision = match commit_validated_tool_turn(
            &mut budget_notice,
            &mut committed,
            &turn_outcome,
            selected,
            limits.max_context_bytes,
            current_deadline,
            cancel,
        ) {
            Ok(decision) => decision,
            Err(error) => {
                if error == CONTEXT_LIMIT {
                    report_history_limit(&committed, limits.max_context_bytes);
                }
                turns_record.push(turn_outcome);
                return Outcome {
                    messages: if error == PROTOCOL_ERROR {
                        JsonValue::Array(Vec::new())
                    } else {
                        committed
                    },
                    turns: turns_record,
                    error: Some(error.into()),
                };
            }
        };
        turns_record.push(turn_outcome);
        if stalled_on_read(&turns_record) {
            return Outcome {
                messages: committed,
                turns: turns_record,
                error: Some("NO_READ_PROGRESS".into()),
            };
        }
        if let ToolTurn::Verified { history_retained } = decision {
            if let Some(state) = feedback_state {
                review_round += 1;
                match crate::parent_feedback::wait(
                    state,
                    review_round,
                    tools,
                    &turns_record.last().unwrap().tool_results,
                    current_deadline,
                    cancel,
                ) {
                    Ok(crate::parent_feedback::Decision::Accept) => {
                        return Outcome {
                            messages: committed,
                            turns: turns_record,
                            error: None,
                        };
                    }
                    Ok(crate::parent_feedback::Decision::Revise(feedback)) => {
                        if !history_retained {
                            report_history_limit(&committed, limits.max_context_bytes);
                            return Outcome {
                                messages: committed,
                                turns: turns_record,
                                error: Some(CONTEXT_LIMIT.into()),
                            };
                        }
                        let mut next = committed.as_array().unwrap().clone();
                        next.push(JsonValue::Object(vec![
                            ("role".into(), JsonValue::String("user".into())),
                            ("content".into(), JsonValue::String(format!("Parent review round {review_round}: {feedback}\nContinue this same task and workspace. Preserve scope and budgets. Re-run checks and finish with code_verify complete=true."))),
                        ]));
                        let candidate = JsonValue::Array(next);
                        if let Err(e) = canonical_json_len(&candidate, 0, limits.max_context_bytes)
                        {
                            return Outcome {
                                messages: committed,
                                turns: turns_record,
                                error: Some(e.into()),
                            };
                        }
                        committed = candidate;
                    }
                    Ok(crate::parent_feedback::Decision::Reject) => {
                        return Outcome {
                            messages: committed,
                            turns: turns_record,
                            error: Some("PARENT_REJECTED".into()),
                        };
                    }
                    Err(e) => {
                        return Outcome {
                            messages: committed,
                            turns: turns_record,
                            error: Some(e.into()),
                        };
                    }
                }
            } else {
                return Outcome {
                    messages: committed,
                    turns: turns_record,
                    error: None,
                };
            }
        }

        turn_idx = match turn_idx.checked_add(1) {
            Some(n) => n,
            None => {
                return Outcome {
                    messages: committed,
                    turns: turns_record,
                    error: Some(TURN_BUDGET_EXCEEDED.to_string()),
                };
            }
        };

        // Check turn limit before next request
        if limits.max_turns != 0 && turn_idx >= limits.max_turns {
            return Outcome {
                messages: committed,
                turns: turns_record,
                error: Some(TURN_BUDGET_EXCEEDED.to_string()),
            };
        }
        append_budget_notice(
            &mut committed,
            &limits,
            turn_idx,
            total_tool_calls_used,
            &mut budget_notice,
        );
    }
}
