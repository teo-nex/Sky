// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use super::*;
pub fn run_resume(
    client: &Client,
    messages: JsonValue,
    session: &mut crate::model_resume_checkpoint::Session<'_, '_, '_>,
    nonce: [u8; 32],
    deadline: impl Into<Deadline>,
    cancel: &AtomicBool,
) -> Outcome {
    let deadline: Deadline = deadline.into();
    if let Err(e) = crate::model_tool_result::validate_public_history(
        &messages,
        &session.tools().prepared().authority().draft.checks,
        crate::sealed::MAX_CONTEXT_BUDGET as usize,
    ) {
        session.close();
        return Outcome {
            messages: JsonValue::Array(Vec::new()),
            turns: Vec::new(),
            error: Some(e.to_string()),
        };
    }
    let initial_reserved_turns = session.reserved_turns();
    let initial_used = match usize::try_from(session.tools().used()) {
        Ok(u) => u,
        Err(_) => {
            session.close();
            return Outcome {
                messages,
                turns: Vec::new(),
                error: Some(crate::model_resume_checkpoint::RESUME_BINDING_ERROR.to_string()),
            };
        }
    };

    let remaining_init = match session.remaining() {
        Ok(rem) => rem,
        Err(e) => {
            session.close();
            return Outcome {
                messages,
                turns: Vec::new(),
                error: Some(e.to_string()),
            };
        }
    };

    let total_max_turns = if remaining_init.max_turns == 0 {
        0
    } else {
        match initial_reserved_turns.checked_add(remaining_init.max_turns) {
            Some(t) => t,
            None => {
                session.close();
                return Outcome {
                    messages,
                    turns: Vec::new(),
                    error: Some(crate::model_resume_checkpoint::RESUME_BINDING_ERROR.to_string()),
                };
            }
        }
    };

    let total_max_tool_calls = if remaining_init.max_tool_calls == usize::MAX {
        usize::MAX
    } else {
        match initial_used.checked_add(remaining_init.max_tool_calls) {
            Some(c) => c,
            None => {
                session.close();
                return Outcome {
                    messages,
                    turns: Vec::new(),
                    error: Some(crate::model_resume_checkpoint::RESUME_BINDING_ERROR.to_string()),
                };
            }
        }
    };

    let max_context_bytes = remaining_init.max_context_bytes;

    if let Err(e) = crate::model_tool_result::validate_public_history(
        &messages,
        &session.tools().prepared().authority().draft.checks,
        max_context_bytes,
    ) {
        session.close();
        return Outcome {
            messages: JsonValue::Array(Vec::new()),
            turns: Vec::new(),
            error: Some(e.to_string()),
        };
    }

    if let Err(e) =
        model_history::validate_resume(&messages, max_context_bytes, total_max_tool_calls)
    {
        session.close();
        return Outcome {
            messages,
            turns: Vec::new(),
            error: Some(e.to_string()),
        };
    }

    let mut committed = messages;
    let mut turns_record = Vec::new();
    let mut readonly_recovery_turn = None;
    let mut notices = BudgetNotices::default();
    // Public checkpoints contain only the original prefix and tool pairs.
    // Track optional feedback outside that history, keyed by tool position.
    let mut hints = Vec::new();

    loop {
        if cancel.load(Ordering::SeqCst) {
            session.close();
            return Outcome {
                messages: committed,
                turns: turns_record,
                error: Some(CANCELLED.to_string()),
            };
        }

        let effective_deadline = deadline.min(session.tools().deadline());
        if Instant::now() >= effective_deadline {
            session.close();
            return Outcome {
                messages: committed,
                turns: turns_record,
                error: Some(DEADLINE_EXCEEDED.to_string()),
            };
        }

        if session.tools().is_terminal() {
            session.close();
            return Outcome {
                messages: committed,
                turns: turns_record,
                error: Some(SESSION_TERMINAL.to_string()),
            };
        }

        if let Err(e) = session.remaining() {
            session.close();
            return Outcome {
                messages: committed,
                turns: turns_record,
                error: Some(e.to_string()),
            };
        }

        if total_max_turns != 0 && session.reserved_turns() >= total_max_turns {
            session.close();
            return Outcome {
                messages: committed,
                turns: turns_record,
                error: Some(TURN_BUDGET_EXCEEDED.to_string()),
            };
        }

        let checkpoint = match session.checkpoint(&committed, cancel) {
            Ok(cp) => cp,
            Err(e) => {
                return Outcome {
                    messages: committed,
                    turns: turns_record,
                    error: Some(e.to_string()),
                };
            }
        };

        let (_sess, turn_outcome) =
            match checkpoint.run_loop_turn(nonce, client, deadline, cancel, &hints) {
                Ok((s, outcome)) => (s, outcome),
                Err(e) => {
                    return Outcome {
                        messages: committed,
                        turns: turns_record,
                        error: Some(e.to_string()),
                    };
                }
            };

        for (call, res) in turn_outcome
            .tool_calls
            .iter()
            .zip(turn_outcome.tool_results.iter())
        {
            if let Err(e) = crate::model_tool_result::validate(
                call,
                res,
                &session.tools().prepared().authority().draft.checks,
                crate::sealed::MAX_CONTEXT_BUDGET as usize,
            ) {
                session.close();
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
            session.close();
            turns_record.push(turn_outcome);
            return Outcome {
                messages: committed,
                turns: turns_record,
                error: Some(err),
            };
        }

        if cancel.load(Ordering::SeqCst) {
            session.close();
            turns_record.push(turn_outcome);
            return Outcome {
                messages: committed,
                turns: turns_record,
                error: Some(CANCELLED.to_string()),
            };
        }

        let effective_deadline_after = deadline.min(session.tools().deadline());
        if Instant::now() >= effective_deadline_after {
            session.close();
            turns_record.push(turn_outcome);
            return Outcome {
                messages: committed,
                turns: turns_record,
                error: Some(DEADLINE_EXCEEDED.to_string()),
            };
        }

        if session.tools().is_terminal() {
            session.close();
            turns_record.push(turn_outcome);
            return Outcome {
                messages: committed,
                turns: turns_record,
                error: Some(SESSION_TERMINAL.to_string()),
            };
        }

        let tool_calls_count = turn_outcome.tool_calls.len();
        let tool_results_count = turn_outcome.tool_results.len();

        if !recovery::results_accepted(
            &turn_outcome,
            &session.tools().prepared().authority().draft,
            max_context_bytes,
            turns_record.len(),
            &mut readonly_recovery_turn,
        ) {
            session.close();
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

        if tool_calls_count != tool_results_count {
            session.close();
            turns_record.push(turn_outcome);
            return Outcome {
                messages: committed,
                turns: turns_record,
                error: Some(PROTOCOL_ERROR.to_string()),
            };
        }

        if tool_calls_count == 0 {
            session.close();
            turns_record.push(turn_outcome);
            return Outcome {
                messages: committed,
                turns: turns_record,
                error: None,
            };
        }

        if !recovery::ids_match(&turn_outcome) {
            session.close();
            turns_record.push(turn_outcome);
            return Outcome {
                messages: committed,
                turns: turns_record,
                error: Some(PROTOCOL_ERROR.to_string()),
            };
        }

        let decision = commit_validated_tool_turn(
            &mut notices,
            &mut committed,
            &turn_outcome,
            &session.tools().prepared().authority().draft.checks,
            max_context_bytes,
            effective_deadline_after,
            cancel,
        );
        turns_record.push(turn_outcome);
        match decision {
            Ok(ToolTurn::Continue) => match verification::review(&turns_record) {
                Err(error) => {
                    session.close();
                    return Outcome {
                        messages: committed,
                        turns: turns_record,
                        error: Some(error.into()),
                    };
                }
                Ok(Some(hint)) => verification::remember(&mut hints, &committed, hint),
                Ok(None) => {}
            },
            Ok(ToolTurn::Verified { .. }) => {
                session.close();
                return Outcome {
                    messages: committed,
                    turns: turns_record,
                    error: None,
                };
            }
            Err(error) => {
                session.close();
                if error == CONTEXT_LIMIT {
                    report_history_limit(&committed, max_context_bytes);
                }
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
        }

        if total_max_turns != 0 && session.reserved_turns() >= total_max_turns {
            session.close();
            return Outcome {
                messages: committed,
                turns: turns_record,
                error: Some(TURN_BUDGET_EXCEEDED.to_string()),
            };
        }
    }
}
