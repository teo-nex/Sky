// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use super::*;
pub(super) fn parent_completion_briefing(messages: &mut JsonValue) {
    if let JsonValue::Array(items) = messages
        && let Some(JsonValue::Object(fields)) = items.first_mut()
        && let Some((_, JsonValue::String(text))) =
            fields.iter_mut().find(|(key, _)| key == "content")
    {
        text.push_str("\nParent review is enabled. Submit the finished revision with complete:true. Sky opens review after all selected checks pass. Follow parent feedback in this session and its original budgets.");
    }
}

pub(super) const PARENT_REMINDER: &str = "Your ordinary final response did not submit a candidate for parent review. Continue in this same session and workspace. Fix any remaining failures, then call code_verify with complete:true. A previous successful check without complete:true does not submit. No restart or budget reset.";
pub(super) const REPORT_REMINDER: &str = "The workspace report has not been submitted. Use the next two requests to write the report and submit it with code_verify complete:true.";

pub(super) fn incomplete_completion(
    messages: &JsonValue,
    turn: &one_turn::Outcome,
    max_bytes: usize,
    reminder: &str,
) -> Result<JsonValue, &'static str> {
    let mut next = messages.as_array().ok_or(PROTOCOL_ERROR)?.to_vec();
    let mut assistant = vec![
        ("role".into(), JsonValue::String("assistant".into())),
        (
            "content".into(),
            turn.content
                .clone()
                .map(JsonValue::String)
                .unwrap_or(JsonValue::Null),
        ),
    ];
    if let Some(reasoning) = &turn.reasoning_content {
        assistant.push((
            "reasoning_content".into(),
            JsonValue::String(committed_reasoning(reasoning).into_owned()),
        ));
    }
    next.push(JsonValue::Object(assistant));
    next.push(JsonValue::Object(vec![
        ("role".into(), JsonValue::String("user".into())),
        ("content".into(), JsonValue::String(reminder.into())),
    ]));
    let result = JsonValue::Array(next);
    canonical_json_len(&result, 0, max_bytes)?;
    Ok(result)
}

#[cfg(test)]
mod parent_completion_tests {
    use super::*;
    fn text_turn() -> one_turn::Outcome {
        one_turn::Outcome {
            rejected_tool_turn: None,
            content: Some("Finished the component".into()),
            reasoning_content: Some("original reasoning".into()),
            finish_reason: Some("stop".into()),
            usage: None,
            error: None,
            tool_calls: vec![],
            tool_results: vec![],
        }
    }
    #[test]
    fn feedback_briefing_augments_generated_instructions_and_preserves_caller_data() {
        let user = json::parse(r#"{"role":"user","content":"Keep these requirements."}"#).unwrap();
        let system = json::parse(r#"{"role":"system","content":"System workflow."}"#).unwrap();
        let mut messages = JsonValue::Array(vec![system, user.clone()]);
        parent_completion_briefing(&mut messages);
        let items = messages.as_array().unwrap();
        let guidance = items[0].get("content").and_then(JsonValue::as_str).unwrap();
        assert!(guidance.starts_with("System workflow."));
        assert!(guidance.contains("Parent review is enabled."));
        assert!(guidance.contains("complete:true"));
        assert_eq!(items[1], user);
    }
    #[test]
    fn completion_correction_retains_actual_assistant_and_reasoning_without_submission() {
        let original = JsonValue::Array(vec![JsonValue::Object(vec![
            ("role".into(), JsonValue::String("user".into())),
            ("content".into(), JsonValue::String("task".into())),
        ])]);
        let next = incomplete_completion(&original, &text_turn(), 192000, PARENT_REMINDER).unwrap();
        assert_eq!(original.as_array().unwrap().len(), 1);
        let items = next.as_array().unwrap();
        assert_eq!(items.len(), 3);
        assert_eq!(items[0], original.as_array().unwrap()[0]);
        assert_eq!(
            items[1].get("content").and_then(JsonValue::as_str),
            Some("Finished the component")
        );
        assert_eq!(
            items[1]
                .get("reasoning_content")
                .and_then(JsonValue::as_str),
            Some("original reasoning")
        );
        assert!(items[1].get("tool_calls").is_none());
        assert!(
            items[2]
                .get("content")
                .and_then(JsonValue::as_str)
                .unwrap()
                .contains("code_verify with complete:true")
        );
        assert!(!crate::model_completion::verified(
            &text_turn(),
            &["acceptance".into()]
        ));
    }
    #[test]
    fn completion_correction_keeps_the_original_byte_guard() {
        assert_eq!(
            incomplete_completion(&JsonValue::Array(vec![]), &text_turn(), 32, PARENT_REMINDER)
                .unwrap_err(),
            CONTEXT_LIMIT
        );
    }
}

pub(super) fn append_rejected_json(
    messages: &JsonValue,
    record: &crate::tool_json_recovery::RejectedTurn,
    max_bytes: usize,
) -> Result<JsonValue, &'static str> {
    let mut next = messages.as_array().ok_or(INVALID_ARGUMENT)?.clone();
    let mut exchange = record.exchange();
    if let Some(JsonValue::Object(fields)) = exchange.first_mut() {
        if let Some((_, JsonValue::String(reasoning))) = fields
            .iter_mut()
            .find(|(key, _)| key == "reasoning_content")
        {
            *reasoning = committed_reasoning(reasoning).into_owned();
        }
    }
    next.extend(exchange);
    let next = JsonValue::Array(next);
    canonical_json_len(&next, 0, max_bytes)?;
    Ok(next)
}

#[cfg(all(test, feature = "study-json-recovery"))]
mod rejected_json_history_tests {
    use super::*;
    #[test]
    fn canonical_guard_counts_the_complete_original_rejection_exchange() {
        let assistant = json::parse(r#"{"role":"assistant","content":"original","reasoning_content":"retained reasoning","tool_calls":[{"id":"broken","type":"function","function":{"name":"read","arguments":"{\"path\":\"unterminated"}}]}"#).unwrap();
        let usage =
            json::parse(r#"{"prompt_tokens":1,"completion_tokens":2,"total_tokens":3}"#).unwrap();
        let schema = json::parse(r#"[{"function":{"name":"read"}}]"#).unwrap();
        let record =
            crate::tool_json_recovery::RejectedTurn::from_wire(assistant, usage, &schema).unwrap();
        let messages = json::parse(r#"[{"role":"user","content":"task"}]"#).unwrap();
        // Test-only immutability snapshot. A snapshot is a copy by definition,
        // and the deep clone is the strongest form: a serialized snapshot would
        // be weaker because json::stringify sorts object keys. No production cost.
        let before = messages.clone();
        let full = append_rejected_json(&messages, &record, 192000).unwrap();
        let bytes = json::stringify(&full).len();
        assert_eq!(
            append_rejected_json(&messages, &record, bytes).unwrap(),
            full
        );
        assert_eq!(
            append_rejected_json(&messages, &record, bytes - 1).unwrap_err(),
            CONTEXT_LIMIT
        );
        assert_eq!(messages, before);
        assert_eq!(full.as_array().unwrap().len(), 3);
    }
}
