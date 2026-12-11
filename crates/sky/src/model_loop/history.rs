// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use super::*;
use std::borrow::Cow;
use std::collections::HashMap;
fn escaped_char_len(ch: char) -> usize {
    match ch {
        '"' | '\\' | '\x08' | '\t' | '\n' | '\x0C' | '\r' => 2,
        c if (c as u32) <= 0x1f => 6,
        c => c.len_utf8(),
    }
}

fn escaped_str_len(s: &str, remaining: usize) -> Result<usize, &'static str> {
    crate::json::escaped_len(s, remaining).ok_or(CONTEXT_LIMIT)
}

// Providers that use plaintext reasoning need it back for tool-calling
// continuity, but one uncontrolled chain-of-thought field may not consume the
// whole 192 KiB history in a few turns. The raw turn remains in `turns` for
// audit; committed history keeps a bounded tail because the end is what leads
// into the assistant content and tool calls. ChatGPT Responses continuity does
// not consume this plaintext field: responses.rs reinjects encrypted reasoning
// items independently, keyed by the function-call id.
const COMMITTED_REASONING_MAX_BYTES: usize = 16 * 1024;
const REASONING_ELISION: &str = "[earlier reasoning omitted]\n";

pub(super) fn committed_reasoning(reasoning: &str) -> Cow<'_, str> {
    if escaped_str_len(reasoning, usize::MAX).unwrap_or(usize::MAX) <= COMMITTED_REASONING_MAX_BYTES
    {
        return Cow::Borrowed(reasoning);
    }

    // COMMITTED_REASONING_MAX_BYTES is a serialized-string budget, including
    // the surrounding quotes and JSON escaping. Otherwise a control-heavy
    // chain could occupy up to six times its raw UTF-8 length in history.
    let marker_cost: usize = REASONING_ELISION.chars().map(escaped_char_len).sum();
    let mut suffix_cost = 0usize;
    let mut start = reasoning.len();
    for (index, ch) in reasoning.char_indices().rev() {
        let cost = escaped_char_len(ch);
        if 2 + marker_cost + suffix_cost + cost > COMMITTED_REASONING_MAX_BYTES {
            break;
        }
        suffix_cost += cost;
        start = index;
    }
    Cow::Owned(format!("{}{}", REASONING_ELISION, &reasoning[start..]))
}

pub(super) fn canonical_json_len(
    val: &JsonValue,
    depth: usize,
    budget: usize,
) -> Result<usize, &'static str> {
    let remaining = 64usize.checked_sub(depth).ok_or(CONTEXT_LIMIT)?;
    crate::json::encoded_len(val, budget, remaining).ok_or(CONTEXT_LIMIT)
}

// Count the JSON string actually sent in function arguments/tool content. A
// blanket 2x bound rejects valid histories rich in ordinary source text. First
// bound the temporary serialization by the existing history cap; only then
// allocate at most that many bytes and count its exact JSON escaping. The final
// whole-history check and authority/result validation remain unchanged.
fn canonical_string_len(value: &JsonValue, budget: usize) -> Result<usize, &'static str> {
    canonical_json_len(value, 0, budget)?;
    let serialized = json::stringify(value);
    escaped_str_len(&serialized, budget)
}

pub(crate) const REPEATED_READ_PREFIX: &str = "Same file page as earlier code_read ";
pub(crate) const COMPACTED_READ_PREFIX: &str = "Earlier code_read compacted ";
const COMPACT_MIN_TEXT_BYTES: usize = 256;

#[derive(Eq, Hash, PartialEq)]
struct ReadPage {
    path: String,
    range: [Option<String>; 3],
    sha256: String,
    truncated: bool,
    next: Option<String>,
    text: String,
}

impl ReadPage {
    fn from_result(args: &JsonValue, result: &JsonValue) -> Option<Self> {
        if result.get("ok")?.as_bool() != Some(true) {
            return None;
        }
        let text = result.get("text")?.as_str()?;
        if text.starts_with(REPEATED_READ_PREFIX) || text.starts_with(COMPACTED_READ_PREFIX) {
            return None;
        }
        let mut range = ["start", "end", "cursor"].map(|key| args.get(key).map(json::stringify));
        if range[0].is_none() && range[2].is_none() {
            range[0] = Some("1".into());
        }
        Some(Self {
            path: result.get("path")?.as_str()?.into(),
            range,
            sha256: result.get("sha256")?.as_str()?.into(),
            truncated: result.get("truncated")?.as_bool()?,
            next: result
                .get("next")
                .and_then(JsonValue::as_str)
                .map(str::to_owned),
            text: text.into(),
        })
    }
}

/// Four consecutive turns spent reading only the same unchanged page.
pub(super) fn stalled_on_read(turns: &[one_turn::Outcome]) -> bool {
    let Some(last) = turns.last_chunk::<4>() else {
        return false;
    };
    let page = |turn: &one_turn::Outcome| {
        let [call] = turn.tool_calls.as_slice() else {
            return None;
        };
        let [result] = turn.tool_results.as_slice() else {
            return None;
        };
        if turn.error.is_some() || call.name != "code_read" {
            return None;
        }
        ReadPage::from_result(&call.arguments, result)
    };
    let Some(first) = page(&last[0]) else {
        return false;
    };
    last[1..]
        .iter()
        .all(|turn| page(turn).as_ref() == Some(&first))
}

fn previous_read_pages(history: &JsonValue) -> HashMap<ReadPage, String> {
    let mut pages = HashMap::new();
    let mut reads = HashMap::new();
    for message in history.as_array().into_iter().flatten() {
        match message.get("role").and_then(JsonValue::as_str) {
            Some("assistant") => {
                reads.clear();
                let calls = message.get("tool_calls").and_then(JsonValue::as_array);
                for call in calls.into_iter().flatten() {
                    let Some(id) = call.get("id").and_then(JsonValue::as_str) else {
                        continue;
                    };
                    let Some(function) = call.get("function") else {
                        continue;
                    };
                    if function.get("name").and_then(JsonValue::as_str) == Some("code_read") {
                        if let Some(args) = function.get("arguments").and_then(JsonValue::as_str) {
                            reads.insert(id, args);
                        }
                    }
                }
            }
            Some("tool") => {
                let Some(id) = message.get("tool_call_id").and_then(JsonValue::as_str) else {
                    continue;
                };
                let Some(args) = reads.remove(id).and_then(|raw| json::parse(raw).ok()) else {
                    continue;
                };
                let Some(content) = message.get("content").and_then(JsonValue::as_str) else {
                    continue;
                };
                let Ok(result) = json::parse(content) else {
                    continue;
                };
                if let Some(page) = ReadPage::from_result(&args, &result) {
                    pages.entry(page).or_insert_with(|| id.to_owned());
                }
            }
            _ => reads.clear(),
        }
    }
    pages
}

fn project_history_results(
    committed: &JsonValue,
    turn: &one_turn::Outcome,
    public_checks: &[String],
    budget: usize,
) -> Result<Vec<JsonValue>, &'static str> {
    let mut pages = if turn.tool_calls.iter().any(|call| call.name == "code_read") {
        previous_read_pages(committed)
    } else {
        HashMap::new()
    };
    turn.tool_results
        .iter()
        .enumerate()
        .map(|(index, raw)| {
            let call = turn.tool_calls.get(index).ok_or(CONTEXT_LIMIT)?;
            let mut result = crate::model_tool_result::project(call, raw, public_checks, budget)?;
            if call.name == "code_read" {
                if let Some(page) = ReadPage::from_result(&call.arguments, &result) {
                    if let Some(id) = pages.get(&page) {
                        let id = json::stringify(&JsonValue::String(id.clone()));
                        let reference = format!(
                            "{REPEATED_READ_PREFIX}{id}. Use that result for the page text."
                        );
                        if escaped_str_len(&reference, budget)?
                            < escaped_str_len(&page.text, budget)?
                        {
                            if let JsonValue::Object(fields) = &mut result {
                                if let Some((_, value)) =
                                    fields.iter_mut().find(|(key, _)| key == "text")
                                {
                                    *value = JsonValue::String(reference);
                                }
                            }
                        }
                    } else {
                        pages.insert(page, call.id.clone());
                    }
                }
            }
            Ok(result)
        })
        .collect()
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum ToolTurn {
    Continue,
    Verified { history_retained: bool },
}

// A terminal receipt is runtime evidence. Verify it under the same hard
// raw-result bound as resume, independently of space for model history.
pub(super) fn receipt_budget(verified: bool, history_budget: usize) -> usize {
    if verified {
        crate::sealed::MAX_CONTEXT_BUDGET as usize
    } else {
        history_budget
    }
}

// A deduplicated page is useful only while the original text remains available.
fn invalidate_read_references(messages: &mut [JsonValue], id: &str) {
    let quoted = json::stringify(&JsonValue::String(id.to_owned()));
    let reference = format!("{REPEATED_READ_PREFIX}{quoted}. Use that result for the page text.");
    for message in messages {
        if message.get("role").and_then(JsonValue::as_str) != Some("tool") {
            continue;
        }
        let JsonValue::Object(fields) = message else {
            continue;
        };
        let Some((_, JsonValue::String(content))) = fields.iter_mut().find(|(k, _)| k == "content")
        else {
            continue;
        };
        if !content.contains(REPEATED_READ_PREFIX) {
            continue;
        }
        let Ok(JsonValue::Object(mut result)) = json::parse(content) else {
            continue;
        };
        let Some((_, value)) = result.iter_mut().find(|(k, _)| k == "text") else {
            continue;
        };
        if value.as_str() == Some(&reference) {
            *value = JsonValue::String(format!(
                "{COMPACTED_READ_PREFIX}(referenced page); re-read the required range."
            ));
            *content = json::stringify(&JsonValue::Object(result));
        }
    }
}

// When appending the next tool turn would exceed the context budget, replace
// the body text of the oldest committed `code_read` tool messages with short
// stubs until the new exchange fits. Leaves system/user messages, mutations,
// verification receipts, and any read page referenced by the current turn
// intact. Never runs when the turn already fits, preserving prompt-cache
// prefixes on the fast path.
fn compact_older_read_history(
    committed: &mut JsonValue,
    turn: &one_turn::Outcome,
    results: &[JsonValue],
    budget: usize,
    notices: &mut BudgetNotices,
) -> Option<usize> {
    let mut protected_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
    for res in results {
        if let Some(text) = res.get("text").and_then(JsonValue::as_str) {
            if let Some(rest) = text.strip_prefix(REPEATED_READ_PREFIX) {
                if let Some(quoted) = rest.strip_suffix(". Use that result for the page text.") {
                    if let Ok(JsonValue::String(id)) = json::parse(quoted) {
                        protected_ids.insert(id);
                    }
                }
            }
        }
    }

    let mut candidate = committed.clone();
    if !notices.indices.is_empty() {
        let JsonValue::Array(messages) = &mut candidate else {
            return None;
        };
        for &idx in notices.indices.iter().rev() {
            messages.remove(idx);
        }
        if let Ok(len) = projected_pair_len(&candidate, turn, results, budget) {
            notices.indices.clear();
            *committed = candidate;
            return Some(len);
        }
    }
    let msg_count = match &candidate {
        JsonValue::Array(messages) => messages.len(),
        _ => return None,
    };

    let mut read_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut compacted_reads: usize = 0;
    let mut saved_bytes: usize = 0;

    for idx in 0..msg_count {
        let mut did_compact = false;
        if let JsonValue::Array(messages) = &mut candidate {
            let role = messages[idx]
                .get("role")
                .and_then(JsonValue::as_str)
                .unwrap_or("");
            if role == "assistant" {
                read_ids.clear();
                if let Some(calls) = messages[idx]
                    .get("tool_calls")
                    .and_then(JsonValue::as_array)
                {
                    for call in calls {
                        let is_read = call
                            .get("function")
                            .and_then(|f| f.get("name"))
                            .and_then(JsonValue::as_str)
                            == Some("code_read");
                        if is_read {
                            if let Some(id) = call.get("id").and_then(JsonValue::as_str) {
                                read_ids.insert(id.to_owned());
                            }
                        }
                    }
                }
                continue;
            }
            if role != "tool" {
                read_ids.clear();
                continue;
            }

            let Some(call_id) = messages[idx]
                .get("tool_call_id")
                .and_then(JsonValue::as_str)
                .map(str::to_owned)
            else {
                continue;
            };
            if !read_ids.remove(&call_id) || protected_ids.contains(&call_id) {
                continue;
            }

            let Some(old_content) = messages[idx]
                .get("content")
                .and_then(JsonValue::as_str)
                .map(str::to_owned)
            else {
                continue;
            };
            let Ok(mut parsed) = json::parse(&old_content) else {
                continue;
            };
            if parsed.get("ok").and_then(JsonValue::as_bool) != Some(true) {
                continue;
            }
            let Some(orig_text) = parsed.get("text").and_then(JsonValue::as_str) else {
                continue;
            };
            if orig_text.len() <= COMPACT_MIN_TEXT_BYTES
                || orig_text.starts_with(REPEATED_READ_PREFIX)
                || orig_text.starts_with(COMPACTED_READ_PREFIX)
            {
                continue;
            }
            let orig_bytes = orig_text.len();
            let path_label = parsed
                .get("path")
                .and_then(JsonValue::as_str)
                .map(|p| json::stringify(&JsonValue::String(p.to_owned())))
                .unwrap_or_else(|| "\"file\"".to_owned());
            let stub = format!(
                "{COMPACTED_READ_PREFIX}({orig_bytes} bytes for {path_label}) to fit context budget; re-read a specific line range if needed."
            );
            if stub.len() >= orig_bytes {
                continue;
            }
            if let JsonValue::Object(fields) = &mut parsed {
                if let Some((_, value)) = fields.iter_mut().find(|(k, _)| k == "text") {
                    *value = JsonValue::String(stub);
                } else {
                    continue;
                }
            } else {
                continue;
            }
            let new_content = json::stringify(&parsed);
            if new_content.len() >= old_content.len() {
                continue;
            }
            let delta = old_content.len() - new_content.len();
            if let JsonValue::Object(fields) = &mut messages[idx] {
                if let Some((_, value)) = fields.iter_mut().find(|(k, _)| k == "content") {
                    *value = JsonValue::String(new_content);
                }
            }
            invalidate_read_references(&mut messages[idx + 1..], &call_id);
            compacted_reads += 1;
            saved_bytes += delta;
            did_compact = true;
        }

        if did_compact {
            if let Ok(len) = projected_pair_len(&candidate, turn, results, budget) {
                notices.indices.clear();
                *committed = candidate;
                crate::telemetry::emit(
                    "history_compacted",
                    &[
                        ("compacted_reads", crate::telemetry::number(compacted_reads)),
                        ("saved_bytes", crate::telemetry::number(saved_bytes)),
                    ],
                );
                return Some(len);
            }
        }
    }

    None
}

// Call only after validating the raw receipts, matching call IDs, and
// checking the tool session. The raw turn is always retained for audit and
// delivery. Only a next model request needs the projected exchange to fit.
pub(super) fn commit_validated_tool_turn(
    notices: &mut BudgetNotices,
    committed: &mut JsonValue,
    turn: &one_turn::Outcome,
    checks: &[String],
    budget: usize,
    deadline: Deadline,
    cancel: &AtomicBool,
) -> Result<ToolTurn, &'static str> {
    let complete = crate::model_completion::verified(turn, checks);
    let append = project_history_results(committed, turn, checks, receipt_budget(complete, budget))
        .and_then(|results| {
            let len = match projected_pair_len(committed, turn, &results, budget) {
                Ok(len) => len,
                Err(CONTEXT_LIMIT) if !complete => {
                    compact_older_read_history(committed, turn, &results, budget, notices)
                        .ok_or(CONTEXT_LIMIT)?
                }
                Err(error) => return Err(error),
            };
            append_projected_history(committed, turn, results, budget, len)
        });
    if cancel.load(Ordering::Acquire) {
        return Err(CANCELLED);
    }
    if Instant::now() >= deadline {
        return Err(DEADLINE_EXCEEDED);
    }
    match append {
        Ok(()) if complete => Ok(ToolTurn::Verified {
            history_retained: true,
        }),
        Ok(()) => Ok(ToolTurn::Continue),
        Err(CONTEXT_LIMIT) if complete => Ok(ToolTurn::Verified {
            history_retained: false,
        }),
        Err(error) => Err(error),
    }
}

pub(super) fn report_history_limit(history: &JsonValue, limit: usize) {
    if let Ok(history_bytes) = canonical_json_len(history, 0, limit) {
        crate::live_log::eprint_line(&format!(
            "{{\"event\":\"context_limit\",\"stage\":\"append_tool_history\",\"limit_bytes\":{limit},\"history_bytes\":{history_bytes}}}"
        ));
    }
}

// Exact serialized-length accounting for the correction history without
// cloning it. Appending one element to a JSON array adds exactly the element's
// canonical length plus one separator comma when the array is non-empty, so
// measuring the array that would result from appending `partial` to
// `committed` can be done by reference with identical arithmetic. Mirrors the
// legacy clone-then-measure path exactly, including its quirks: the partial is
// appended only when committed is an array (committed always is one here), and
// any length above the budget is CONTEXT_LIMIT. Returns the combined canonical
// length and the resulting element count.
pub(super) fn correction_committed_len(
    committed: &JsonValue,
    partial: Option<&JsonValue>,
    budget: usize,
) -> Result<(usize, usize), &'static str> {
    let base_len = canonical_json_len(committed, 0, budget)?;
    let base_count = match committed {
        JsonValue::Array(a) => a.len(),
        _ => 0,
    };
    let Some(partial) = partial else {
        return Ok((base_len, base_count));
    };
    if !matches!(committed, JsonValue::Array(_)) {
        return Ok((base_len, base_count));
    }
    let partial_len = canonical_json_len(partial, 0, budget)?;
    let comma = if base_count > 0 { 1usize } else { 0usize };
    let combined = base_len
        .checked_add(comma)
        .and_then(|l| l.checked_add(partial_len))
        .filter(|&l| l <= budget)
        .ok_or(CONTEXT_LIMIT)?;
    Ok((combined, base_count + 1))
}

#[cfg(test)]
fn history_pair_len(
    committed: &JsonValue,
    turn: &one_turn::Outcome,
    public_checks: &[String],
    budget: usize,
) -> Result<usize, &'static str> {
    let results = project_history_results(committed, turn, public_checks, budget)?;
    projected_pair_len(committed, turn, &results, budget)
}

fn projected_pair_len(
    committed: &JsonValue,
    turn: &one_turn::Outcome,
    results: &[JsonValue],
    budget: usize,
) -> Result<usize, &'static str> {
    let mut total: usize = canonical_json_len(committed, 0, budget)?;
    let old_count = match committed {
        JsonValue::Array(a) => a.len(),
        _ => return Err(CONTEXT_LIMIT),
    };

    // Assistant message:
    // Base object: {"role":"assistant","content":null,"tool_calls":[]} -> 51 bytes
    let mut assistant_len: usize = 51;
    if let Some(c) = &turn.content {
        let esc = escaped_str_len(c, budget)?;
        // replace null (4) with escaped string
        assistant_len = assistant_len.checked_sub(4).ok_or(CONTEXT_LIMIT)?;
        assistant_len = assistant_len.checked_add(esc).ok_or(CONTEXT_LIMIT)?;
    }
    if let Some(reasoning) = &turn.reasoning_content {
        let committed = committed_reasoning(reasoning);
        assistant_len = assistant_len
            .checked_add(",\"reasoning_content\":".len())
            .ok_or(CONTEXT_LIMIT)?
            .checked_add(escaped_str_len(committed.as_ref(), budget)?)
            .ok_or(CONTEXT_LIMIT)?;
    }

    let n_calls = turn.tool_calls.len();
    if n_calls > 0 {
        // tool_calls array inner commas: (n_calls - 1)
        assistant_len = assistant_len
            .checked_add(n_calls.checked_sub(1).ok_or(CONTEXT_LIMIT)?)
            .ok_or(CONTEXT_LIMIT)?;
    }

    for call in &turn.tool_calls {
        let id_len = escaped_str_len(&call.id, budget)?;
        let name_len = escaped_str_len(&call.name, budget)?;
        let args_esc = canonical_string_len(&call.arguments, budget)?;

        // Base call empty strings total: 65 bytes (with 3 empty strings = 2+2+2 = 6 bytes)
        // Sub 6, add id_len + name_len + args_esc
        let call_len = 65usize
            .checked_sub(6)
            .ok_or(CONTEXT_LIMIT)?
            .checked_add(id_len)
            .ok_or(CONTEXT_LIMIT)?
            .checked_add(name_len)
            .ok_or(CONTEXT_LIMIT)?
            .checked_add(args_esc)
            .ok_or(CONTEXT_LIMIT)?;

        assistant_len = assistant_len.checked_add(call_len).ok_or(CONTEXT_LIMIT)?;
        if assistant_len > budget {
            return Err(CONTEXT_LIMIT);
        }
    }

    if old_count > 0 {
        total = total.checked_add(1).ok_or(CONTEXT_LIMIT)?; // separator comma
    }
    total = total.checked_add(assistant_len).ok_or(CONTEXT_LIMIT)?;
    if total > budget {
        return Err(CONTEXT_LIMIT);
    }

    // Tool messages:
    for (i, projected) in results.iter().enumerate() {
        total = total.checked_add(1).ok_or(CONTEXT_LIMIT)?; // separator comma
        let call = turn.tool_calls.get(i).ok_or(CONTEXT_LIMIT)?;
        let id_len = escaped_str_len(&call.id, budget)?;
        let res_esc = canonical_string_len(projected, budget)?;

        // Base tool message empty strings: 46 bytes (with 2 empty strings = 2+2 = 4 bytes)
        let tool_len = 46usize
            .checked_sub(4)
            .ok_or(CONTEXT_LIMIT)?
            .checked_add(id_len)
            .ok_or(CONTEXT_LIMIT)?
            .checked_add(res_esc)
            .ok_or(CONTEXT_LIMIT)?;

        total = total.checked_add(tool_len).ok_or(CONTEXT_LIMIT)?;
        if total > budget {
            return Err(CONTEXT_LIMIT);
        }
    }

    Ok(total)
}

// Construct and admit the assistant/tool history pair without deep-cloning
// the committed history. `projected_pair_len` must already have measured the
// same committed history, turn, projections and budget. The committed items
// are moved only after that fallible pre-measurement has succeeded; the
// post-construction canonical measurement remains the authoritative budget
// check. If it fails or disagrees with the exact projection, the appended
// suffix is removed and the original committed items are restored before the
// error is returned.
fn append_projected_history(
    committed: &mut JsonValue,
    turn: &one_turn::Outcome,
    results: Vec<JsonValue>,
    budget: usize,
    projected_len: usize,
) -> Result<(), &'static str> {
    let mut tool_calls_arr = Vec::with_capacity(turn.tool_calls.len());
    for call in &turn.tool_calls {
        let args_canonical = json::stringify(&call.arguments);
        let func_obj = JsonValue::Object(vec![
            ("name".to_string(), JsonValue::String(call.name.clone())),
            ("arguments".to_string(), JsonValue::String(args_canonical)),
        ]);
        let tc_obj = JsonValue::Object(vec![
            ("id".to_string(), JsonValue::String(call.id.clone())),
            (
                "type".to_string(),
                JsonValue::String("function".to_string()),
            ),
            ("function".to_string(), func_obj),
        ]);
        tool_calls_arr.push(tc_obj);
    }

    let assistant_content = match &turn.content {
        Some(c) => JsonValue::String(c.clone()),
        None => JsonValue::Null,
    };

    let mut assistant_msg = JsonValue::Object(vec![
        (
            "role".to_string(),
            JsonValue::String("assistant".to_string()),
        ),
        ("content".to_string(), assistant_content),
        ("tool_calls".to_string(), JsonValue::Array(tool_calls_arr)),
    ]);

    if let Some(reasoning) = &turn.reasoning_content {
        if let JsonValue::Object(fields) = &mut assistant_msg {
            fields.push((
                "reasoning_content".to_string(),
                JsonValue::String(committed_reasoning(reasoning).into_owned()),
            ));
        }
    }

    let mut tool_msgs = Vec::with_capacity(turn.tool_results.len());
    for (call, projected) in turn.tool_calls.iter().zip(results) {
        let res_canonical = json::stringify(&projected);
        let tool_msg = JsonValue::Object(vec![
            ("role".to_string(), JsonValue::String("tool".to_string())),
            (
                "tool_call_id".to_string(),
                JsonValue::String(call.id.clone()),
            ),
            ("content".to_string(), JsonValue::String(res_canonical)),
        ]);
        tool_msgs.push(tool_msg);
    }

    let previous = std::mem::replace(committed, JsonValue::Null);
    let mut candidate_msgs = match previous {
        JsonValue::Array(arr) => arr,
        other => {
            // projected_pair_len rejects a non-array committed history before
            // this helper can normally be reached. Fail closed without
            // discarding the value if that invariant is ever broken.
            *committed = other;
            return Err(CONTEXT_LIMIT);
        }
    };
    let old_count = candidate_msgs.len();
    candidate_msgs.push(assistant_msg);
    candidate_msgs.extend(tool_msgs);
    let candidate_val = JsonValue::Array(candidate_msgs);
    let post_len = canonical_json_len(&candidate_val, 0, budget);

    let JsonValue::Array(mut candidate_msgs) = candidate_val else {
        unreachable!("candidate history was constructed as an array")
    };
    let outcome = match post_len {
        Ok(actual_len) if actual_len == projected_len => Ok(()),
        Ok(_) => Err(PROTOCOL_ERROR),
        Err(error) => Err(error),
    };
    if outcome.is_ok() {
        *committed = JsonValue::Array(candidate_msgs);
    } else {
        candidate_msgs.truncate(old_count);
        *committed = JsonValue::Array(candidate_msgs);
    }
    outcome
}

// Two append-only reminders for long jobs. A reminder is optional: it cannot
// displace task evidence, change the contract, or prevent a legal tool call.
fn budget_stage(used: usize, limit: usize, minimum: usize) -> u8 {
    if limit < minimum || limit == usize::MAX {
        return 0;
    }
    if used >= limit - limit / 5 {
        2
    } else if used >= limit.div_ceil(2) {
        1
    } else {
        0
    }
}

#[derive(Default)]
pub(super) struct BudgetNotices {
    stage: u8,
    // These are positions of notices inserted by this run. User input is never identified by text.
    indices: Vec<usize>,
}

pub(super) fn append_budget_notice(
    history: &mut JsonValue,
    limits: &Limits,
    turns: usize,
    calls: usize,
    notices: &mut BudgetNotices,
) {
    let stage = budget_stage(turns, limits.max_turns, 12).max(budget_stage(
        calls,
        limits.max_tool_calls,
        24,
    ));
    if stage <= notices.stage {
        return;
    }
    notices.stage = stage;
    let mut remaining = Vec::new();
    if limits.max_turns > 0 {
        remaining.push(format!(
            "{} model turns",
            limits.max_turns.saturating_sub(turns)
        ));
    }
    if limits.max_tool_calls != usize::MAX {
        remaining.push(format!(
            "{} tool calls",
            limits.max_tool_calls.saturating_sub(calls)
        ));
    }
    let note = JsonValue::Object(vec![
        ("role".into(), JsonValue::String("user".into())),
        (
            "content".into(),
            JsonValue::String(format!(
                "Sky budget remaining: {}. Use evidence already collected. Narrow any further reads to missing facts and reserve calls to deliver and verify the requested result.",
                remaining.join(", ")
            )),
        ),
    ]);
    if let JsonValue::Array(items) = history {
        items.push(note);
    }
    if canonical_json_len(history, 0, limits.max_context_bytes).is_err() {
        if let JsonValue::Array(items) = history {
            items.pop();
        }
    } else if let JsonValue::Array(items) = history {
        notices.indices.push(items.len() - 1);
    }
}

#[cfg(test)]
#[path = "history_tests.rs"]
mod tests;
