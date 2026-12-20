// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use super::*;

#[test]
fn canonical_string_size_matches_wire_for_source_and_unicode() {
    for text in [
        "plain source",
        "quotes\" and slash\\",
        "\n\r\t\u{0000}\u{0008}",
        "Привет 😀 é",
        "",
    ] {
        let v = JsonValue::Object(vec![("source".into(), JsonValue::String(text.repeat(200)))]);
        let expected = json::stringify(&JsonValue::String(json::stringify(&v))).len();
        assert_eq!(canonical_string_len(&v, expected), Ok(expected));
        assert_eq!(canonical_string_len(&v, expected - 1), Err(CONTEXT_LIMIT));
    }
}
#[test]
fn ordinary_source_is_not_charged_twice() {
    let v = JsonValue::String("def f(): return 1; ".repeat(5000));
    let expected = json::stringify(&JsonValue::String(json::stringify(&v))).len();
    assert!(expected < 100000);
    assert_eq!(canonical_string_len(&v, 100000), Ok(expected));
    assert!(canonical_json_len(&v, 0, 100000).unwrap() * 2 > 100000);
}
#[test]
fn escaping_and_oversize_still_obey_the_exact_limit() {
    let v = JsonValue::String("\u{0000}".repeat(20000));
    assert!(canonical_string_len(&v, 128000).is_err());
    let v = JsonValue::String("x".repeat(192001));
    assert_eq!(canonical_string_len(&v, 192000), Err(CONTEXT_LIMIT));
}

fn check_turn(passed: bool) -> one_turn::Outcome {
    let hash = "a".repeat(64);
    let capability = json::stringify(&JsonValue::String(
        crate::checks::LOCAL_CHECK_CAPABILITY.into(),
    ));
    let receipt = json::parse(&format!(r#"{{"id":"verify-1","ok":true,"revision":"{hash}","capability":{capability},"checks":[{{"contract_digest":"{hash}","operator_sha256":"{hash}","revision":"{hash}","id":"qa","effective_argv":["python3","-c","{}"],"capability":{capability},"passed":{passed},"command":{{"exit_code":{},"timed_out":false,"wall_seconds":0.1,"stdout":"assert expected 2, got 3\n","stderr":"","output_truncated":false}}}}]}}"#,
        "x".repeat(10000), if passed {0} else {1})).unwrap();
    one_turn::Outcome {
        rejected_tool_turn: None,
        content: Some("".into()),
        reasoning_content: Some("Original reasoning: Привет 😀 \"quoted\"\n".into()),
        finish_reason: Some("tool_calls".into()),
        usage: None,
        error: None,
        tool_calls: vec![crate::stream_turn::ToolCall {
            index: 0,
            id: "verify-1".into(),
            name: "code_verify".into(),
            arguments: json::parse(r#"{"complete":true}"#).unwrap(),
        }],
        tool_results: vec![receipt],
    }
}

#[test]
fn only_a_verified_submission_survives_full_model_history() {
    let checks = vec!["qa".into()];
    let budget = 32_000;
    let cancel = AtomicBool::new(false);
    let mut history = JsonValue::Array(vec![JsonValue::String("x".repeat(budget - 4))]);
    let original = history.clone();
    let mut turn = check_turn(true);
    assert!(
        crate::model_tool_result::validate(
            &turn.tool_calls[0],
            &turn.tool_results[0],
            &checks,
            budget
        )
        .is_ok()
    );
    let commit = |history: &mut JsonValue, turn: &one_turn::Outcome| {
        commit_validated_tool_turn(
            &mut BudgetNotices::default(),
            history,
            turn,
            &checks,
            budget,
            Deadline::Unlimited,
            &cancel,
        )
    };
    assert_eq!(
        commit(&mut history, &turn),
        Ok(ToolTurn::Verified {
            history_retained: false
        })
    );
    assert_eq!(history, original);
    assert_eq!(commit(&mut history, &check_turn(false)), Err(CONTEXT_LIMIT));

    turn.tool_calls[0].arguments = json::parse("{}").unwrap();
    assert_eq!(commit(&mut history, &turn), Err(CONTEXT_LIMIT));
    assert_eq!(history, original);
}

#[test]
fn receipt_and_stop_errors_precede_verified_completion() {
    let checks = vec!["qa".into()];
    let turn = check_turn(true);
    let mut history = JsonValue::Array(vec![]);
    assert_eq!(
        commit_validated_tool_turn(
            &mut BudgetNotices::default(),
            &mut history,
            &turn,
            &checks,
            32_000,
            Deadline::Unlimited,
            &AtomicBool::new(true)
        ),
        Err(CANCELLED)
    );
    assert_eq!(
        commit_validated_tool_turn(
            &mut BudgetNotices::default(),
            &mut history,
            &turn,
            &checks,
            32_000,
            Deadline::At(Instant::now()),
            &AtomicBool::new(false)
        ),
        Err(DEADLINE_EXCEEDED)
    );
    let mut bad = check_turn(true);
    let raw = json::stringify(&bad.tool_results[0]).replacen(
        &format!(r#""revision":"{}""#, "a".repeat(64)),
        &format!(r#""revision":"{}""#, "b".repeat(64)),
        1,
    );
    bad.tool_results[0] = json::parse(&raw).unwrap();
    assert_eq!(
        commit_validated_tool_turn(
            &mut BudgetNotices::default(),
            &mut history,
            &bad,
            &checks,
            32_000,
            Deadline::Unlimited,
            &AtomicBool::new(false)
        ),
        Err(PROTOCOL_ERROR)
    );
}

#[test]
fn near_cap_success_uses_projected_check_and_retains_the_full_receipt() {
    let turn = check_turn(true);
    let before = json::stringify(&turn.tool_results[0]);
    let committed = JsonValue::Array(vec![JsonValue::Object(vec![
        ("role".into(), JsonValue::String("user".into())),
        ("content".into(), JsonValue::String("x".repeat(189000))),
    ])]);
    let checks = vec!["qa".into()];
    let expected = json::stringify(&candidate(&committed, &turn, &checks)).len();
    assert!(expected < 192000);
    assert!(expected + before.len() > 192000);
    assert_eq!(
        history_pair_len(&committed, &turn, &checks, 192000),
        Ok(expected)
    );
    assert_eq!(
        history_pair_len(&committed, &turn, &checks, expected),
        Ok(expected)
    );
    assert_eq!(
        history_pair_len(&committed, &turn, &checks, expected - 1),
        Err(CONTEXT_LIMIT)
    );
    assert_eq!(json::stringify(&turn.tool_results[0]), before);
    assert!(crate::model_completion::verified(&turn, &checks));
}

#[test]
fn reasoning_content_is_counted_including_empty_unicode_and_escaping() {
    let committed = JsonValue::Array(vec![]);
    let checks = vec!["qa".into()];
    for reasoning in [
        None,
        Some("".into()),
        Some("\u{0000}\n\tПривет 😀 \\\"".into()),
    ] {
        let mut turn = check_turn(true);
        turn.reasoning_content = reasoning;
        let expected = json::stringify(&candidate(&committed, &turn, &checks)).len();
        assert_eq!(
            history_pair_len(&committed, &turn, &checks, 192000),
            Ok(expected)
        );
    }
}

#[test]
fn failed_check_diagnostics_are_counted_but_do_not_complete() {
    let turn = check_turn(false);
    let checks = vec!["qa".into()];
    let committed = JsonValue::Array(vec![]);
    let value = candidate(&committed, &turn, &checks);
    assert!(json::stringify(&value).contains("assert expected 2, got 3"));
    assert_eq!(
        history_pair_len(&committed, &turn, &checks, 192000),
        Ok(json::stringify(&value).len())
    );
    assert!(!crate::model_completion::verified(&turn, &checks));
}

#[test]
fn failed_completion_is_resumable_and_repair_hints_yield_to_evidence() {
    let task = json::parse(r#"[{"role":"user","content":"task"}]"#).unwrap();
    let mut turn = check_turn(false);
    turn.reasoning_content = None;
    let checks = vec!["qa".into()];
    let history = candidate(&task, &turn, &checks);
    let exact = json::stringify(&history).len();
    crate::model_tool_result::validate_public_history(&history, &checks, exact).unwrap();
    let mut hints = vec![];
    verification::remember(&mut hints, &history, "Inspect the diagnostic");
    let project = |limit| {
        let mut wire = history.clone();
        crate::model_wire::Notices {
            budget: &[],
            repairs: &hints,
            limit,
        }
        .apply(&mut wire);
        wire
    };
    assert_eq!(project(exact), history);
    let wire = project(exact + 128);
    let content = wire
        .as_array()
        .unwrap()
        .last()
        .unwrap()
        .get("content")
        .unwrap()
        .as_str()
        .unwrap();
    assert!(content.contains("Inspect the diagnostic"));
    assert!(content.contains("assert expected 2, got 3"));
    assert_eq!(
        wire.as_array().unwrap().len(),
        history.as_array().unwrap().len()
    );
    assert_eq!(project(json::stringify(&wire).len() - 1), history);
    assert_eq!(project(json::stringify(&wire).len()), wire);
    assert!(!json::stringify(&history).contains("sky_notice"));
}

#[test]
fn malformed_raw_receipts_still_fail_before_history_admission() {
    let mut turn = check_turn(true);
    turn.tool_calls[0].id = "other".into();
    assert_eq!(
        history_pair_len(&JsonValue::Array(vec![]), &turn, &["qa".into()], 192000),
        Err(PROTOCOL_ERROR)
    );
}

#[test]
fn oversized_reasoning_is_bounded_in_history_but_not_in_the_audit_turn() {
    let raw = "r".repeat(192000);
    let mut turn = check_turn(true);
    turn.reasoning_content = Some(raw.clone());
    let checks = ["qa".into()];
    let empty = JsonValue::Array(vec![]);
    let projected = candidate(&empty, &turn, &checks);
    let assistant = projected
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item.get("role").and_then(JsonValue::as_str) == Some("assistant"))
        .unwrap();
    let committed = assistant
        .get("reasoning_content")
        .and_then(JsonValue::as_str)
        .unwrap();
    let committed_wire_len = json::stringify(&JsonValue::String(committed.to_string())).len();
    assert_eq!(committed_wire_len, COMMITTED_REASONING_MAX_BYTES);
    assert!(committed.starts_with(REASONING_ELISION));
    assert_eq!(turn.reasoning_content.as_deref(), Some(raw.as_str()));
    assert_eq!(
        history_pair_len(&empty, &turn, &checks, 192000),
        Ok(json::stringify(&projected).len())
    );

    let unicode_raw = "😀".repeat(5000);
    let unicode = committed_reasoning(&unicode_raw);
    assert!(
        json::stringify(&JsonValue::String(unicode.to_string())).len()
            <= COMMITTED_REASONING_MAX_BYTES
    );
    assert!(unicode.ends_with('😀'));
    assert!(!unicode.contains('\u{fffd}'));

    let control_raw = "\u{0000}".repeat(5000);
    let controls = committed_reasoning(&control_raw);
    assert!(controls.len() < COMMITTED_REASONING_MAX_BYTES / 2);
    assert!(
        json::stringify(&JsonValue::String(controls.to_string())).len()
            <= COMMITTED_REASONING_MAX_BYTES
    );
}
