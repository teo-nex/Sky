// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use super::*;
#[cfg(test)]
mod exact_context_budget_tests {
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

    fn candidate(committed: &JsonValue, turn: &one_turn::Outcome, checks: &[String]) -> JsonValue {
        let mut items = committed.as_array().unwrap().to_vec();
        let calls = turn
            .tool_calls
            .iter()
            .map(|c| {
                JsonValue::Object(vec![
                    ("id".into(), JsonValue::String(c.id.clone())),
                    ("type".into(), JsonValue::String("function".into())),
                    (
                        "function".into(),
                        JsonValue::Object(vec![
                            ("name".into(), JsonValue::String(c.name.clone())),
                            (
                                "arguments".into(),
                                JsonValue::String(json::stringify(&c.arguments)),
                            ),
                        ]),
                    ),
                ])
            })
            .collect();
        let mut assistant = vec![
            ("role".into(), JsonValue::String("assistant".into())),
            (
                "content".into(),
                turn.content
                    .clone()
                    .map(JsonValue::String)
                    .unwrap_or(JsonValue::Null),
            ),
            ("tool_calls".into(), JsonValue::Array(calls)),
        ];
        if let Some(reasoning) = &turn.reasoning_content {
            assistant.push((
                "reasoning_content".into(),
                JsonValue::String(committed_reasoning(reasoning).into_owned()),
            ));
        }
        items.push(JsonValue::Object(assistant));
        let results = project_history_results(committed, turn, checks, 192000).unwrap();
        for (call, result) in turn.tool_calls.iter().zip(results) {
            items.push(JsonValue::Object(vec![
                ("role".into(), JsonValue::String("tool".into())),
                ("tool_call_id".into(), JsonValue::String(call.id.clone())),
                (
                    "content".into(),
                    JsonValue::String(json::stringify(&result)),
                ),
            ]));
        }
        JsonValue::Array(items)
    }

    fn read_turn(id: &str, start: u64, file_sha: &str) -> one_turn::Outcome {
        let text = format!("{start}: {}", "x".repeat(1000));
        let arguments = json::parse(&format!(r#"{{"path":"src.txt","start":{start}}}"#)).unwrap();
        let result = json::parse(&format!(
            r#"{{"id":"{id}","ok":true,"path":"src.txt","sha256":"{file_sha}","truncated":false,"revision":"{}","text":"{text}"}}"#,
            "b".repeat(64),
        )).unwrap();
        one_turn::Outcome {
            content: None,
            reasoning_content: None,
            rejected_tool_turn: None,
            finish_reason: Some("tool_calls".into()),
            usage: None,
            error: None,
            tool_calls: vec![crate::stream_turn::ToolCall {
                index: 0,
                id: id.into(),
                name: "code_read".into(),
                arguments,
            }],
            tool_results: vec![result],
        }
    }

    #[test]
    fn four_identical_read_turns_stop_but_progress_resets_the_count() {
        let hash = "a".repeat(64);
        let mut turns: Vec<_> = (0..4)
            .map(|id| read_turn(&id.to_string(), 1, &hash))
            .collect();
        assert!(!stalled_on_read(&turns[..3]));
        assert!(stalled_on_read(&turns));
        turns[1] = read_turn("other-page", 2, &hash);
        assert!(!stalled_on_read(&turns));
        turns[1] = read_turn("changed-file", 1, &"b".repeat(64));
        assert!(!stalled_on_read(&turns));
        turns[1].tool_calls[0].name = "code_write".into();
        assert!(!stalled_on_read(&turns));
    }

    #[test]
    fn repeated_document_literal() {
        let hash = "a".repeat(64);
        let policy = crate::model_economy::Policy::parse(&json::parse(
            &r#"{"documents":[{"path":"src.txt","sha256":"HASH","compressed":"advisory summary"}]}"#.replace("HASH",&hash)).unwrap()).unwrap();
        let mut history = JsonValue::Array(vec![]);
        for id in ["first", "second"] {
            let mut turn = read_turn(id, 1, &hash);
            turn.tool_calls[0].arguments = json::parse(r#"{"path":"src.txt"}"#).unwrap();
            assert!(matches!(
                commit_validated_tool_turn(
                    &mut BudgetNotices::default(),
                    &mut history,
                    &turn,
                    &[],
                    192000,
                    Deadline::Unlimited,
                    &AtomicBool::new(false)
                ),
                Ok(ToolTurn::Continue)
            ));
        }
        let mut wire = policy.project(&history, &[]);
        crate::model_wire::render_in_place(&mut wire);
        let raw = json::stringify(&wire);
        assert!(raw.contains("Use that result for the page text."));
        assert!(
            raw.contains(&"x".repeat(1000)),
            "second successful read never exposed the literal"
        );
    }

    #[test]
    fn only_repeated_read_pages_reference_the_first_literal_and_keep_audit_receipts() {
        let sha = "a".repeat(64);
        let first = read_turn("one", 1, &sha);
        let history = candidate(&JsonValue::Array(vec![]), &first, &[]);
        let mut repeat = read_turn("two", 1, &sha);
        let same = read_turn("three", 1, &sha);
        repeat.tool_calls.extend(same.tool_calls);
        repeat.tool_results.extend(same.tool_results);
        let results = project_history_results(&history, &repeat, &[], 192000).unwrap();
        for (public, raw) in results.iter().zip(&repeat.tool_results) {
            assert!(
                public
                    .get("text")
                    .unwrap()
                    .as_str()
                    .unwrap()
                    .starts_with("Same file page as earlier code_read \"one\".")
            );
            assert!(raw.get("text").unwrap().as_str().unwrap().len() > 1000);
            assert_eq!(public.get("sha256"), raw.get("sha256"));
        }
        let compact = candidate(&history, &repeat, &[]);
        assert_eq!(
            history_pair_len(&history, &repeat, &[], 192000),
            Ok(json::stringify(&compact).len())
        );
        let changed = read_turn("four", 1, &"c".repeat(64));
        let later_range = read_turn("five", 2, &sha);
        for turn in [&changed, &later_range] {
            let result = project_history_results(&compact, turn, &[], 192000).unwrap();
            assert_eq!(result[0].get("text"), turn.tool_results[0].get("text"));
        }
        let same_batch =
            project_history_results(&JsonValue::Array(vec![]), &repeat, &[], 192000).unwrap();
        assert_eq!(
            same_batch[0].get("text"),
            repeat.tool_results[0].get("text")
        );
        assert!(
            same_batch[1]
                .get("text")
                .unwrap()
                .as_str()
                .unwrap()
                .contains("\"two\"")
        );
    }

    #[test]
    fn implicit_and_explicit_first_line_reference_the_same_read() {
        let sha = "a".repeat(64);
        let mut first = read_turn("one", 1, &sha);
        first.tool_calls[0].arguments = json::parse(r#"{"path":"src.txt"}"#).unwrap();
        let history = candidate(&JsonValue::Array(vec![]), &first, &[]);
        let repeat = read_turn("two", 1, &sha);
        let results = project_history_results(&history, &repeat, &[], 192000).unwrap();
        assert!(
            results[0]
                .get("text")
                .unwrap()
                .as_str()
                .unwrap()
                .starts_with(REPEATED_READ_PREFIX)
        );
        assert_eq!(
            repeat.tool_results[0].get("text"),
            first.tool_results[0].get("text")
        );
    }

    #[test]
    fn optional_budget_notice_yields_to_the_next_tool_result() {
        let mut history = json::parse(r#"[{"role":"user","content":"task"}]"#).unwrap();
        let turn = read_turn("one", 1, &"a".repeat(64));
        let results = project_history_results(&history, &turn, &[], 192_000).unwrap();
        let budget = projected_pair_len(&history, &turn, &results, 192_000).unwrap();
        let limits = Limits {
            max_turns: 32,
            max_tool_calls: 96,
            max_context_bytes: budget,
        };
        let mut notices = BudgetNotices::default();
        append_budget_notice(&mut history, &limits, 16, 16, &mut notices);
        assert_eq!(notices.indices, [1]);
        assert_eq!(
            commit_validated_tool_turn(
                &mut notices,
                &mut history,
                &turn,
                &[],
                budget,
                Deadline::Unlimited,
                &AtomicBool::new(false)
            ),
            Ok(ToolTurn::Continue)
        );
        assert!(notices.indices.is_empty());
        assert_eq!(history.as_array().unwrap().len(), 3);
    }

    #[test]
    fn compaction_invalidates_older_duplicate_page_references() {
        let hash = "a".repeat(64);
        let mut history = JsonValue::Array(Vec::new());
        let mut notices = BudgetNotices::default();
        for name in ["first", "repeat"] {
            commit_validated_tool_turn(
                &mut notices,
                &mut history,
                &read_turn(name, 1, &hash),
                &[],
                10_000,
                Deadline::Unlimited,
                &AtomicBool::new(false),
            )
            .unwrap();
        }
        assert!(json::stringify(&history).contains(REPEATED_READ_PREFIX));
        let next = read_turn("another", 20, &hash);
        let results = project_history_results(&history, &next, &[], 10_000).unwrap();
        let limit = projected_pair_len(&history, &next, &results, 10_000).unwrap() - 1;
        commit_validated_tool_turn(
            &mut notices,
            &mut history,
            &next,
            &[],
            limit,
            Deadline::Unlimited,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert!(!json::stringify(&history).contains(REPEATED_READ_PREFIX));
        assert!(json::stringify(&history).contains("re-read the required range"));
    }

    #[test]
    fn compacts_oldest_code_read_when_next_turn_exceeds_context_budget() {
        let sha_a = "a".repeat(64);
        let sha_b = "b".repeat(64);
        let sha_c = "c".repeat(64);
        let first = read_turn("read_1", 1, &sha_a);
        let second = read_turn("read_2", 100, &sha_b);
        let third = read_turn("read_3", 200, &sha_c);

        // Fit two reads comfortably, but make three reads exceed the budget.
        let mut history = JsonValue::Array(vec![]);
        let budget = 3_500;
        assert_eq!(
            commit_validated_tool_turn(
                &mut BudgetNotices::default(),
                &mut history,
                &first,
                &[],
                budget,
                Deadline::Unlimited,
                &AtomicBool::new(false)
            ),
            Ok(ToolTurn::Continue),
        );
        assert_eq!(
            commit_validated_tool_turn(
                &mut BudgetNotices::default(),
                &mut history,
                &second,
                &[],
                budget,
                Deadline::Unlimited,
                &AtomicBool::new(false)
            ),
            Ok(ToolTurn::Continue),
        );
        // Fast path: neither read was compacted while within budget.
        let before_third = json::stringify(&history);
        assert!(!before_third.contains(COMPACTED_READ_PREFIX));

        // Third read triggers compaction of the oldest read and succeeds within budget.
        assert_eq!(
            commit_validated_tool_turn(
                &mut BudgetNotices::default(),
                &mut history,
                &third,
                &[],
                budget,
                Deadline::Unlimited,
                &AtomicBool::new(false)
            ),
            Ok(ToolTurn::Continue),
        );
        let after_third = json::stringify(&history);
        assert!(after_third.len() <= budget);
        assert!(after_third.contains(COMPACTED_READ_PREFIX));
        // Re-reading the first page later must NOT point to the compacted stub.
        let reread = read_turn("read_4", 1, &sha_a);
        let projected = project_history_results(&history, &reread, &[], 192_000).unwrap();
        assert_eq!(projected[0].get("text"), reread.tool_results[0].get("text"));
    }

    #[test]
    fn compaction_leaves_history_unchanged_if_still_over_budget() {
        let sha_a = "a".repeat(64);
        let first = read_turn("read_1", 1, &sha_a);
        let mut history = JsonValue::Array(vec![]);
        assert_eq!(
            commit_validated_tool_turn(
                &mut BudgetNotices::default(),
                &mut history,
                &first,
                &[],
                4_000,
                Deadline::Unlimited,
                &AtomicBool::new(false)
            ),
            Ok(ToolTurn::Continue),
        );
        let snapshot = history.clone();
        // Tiny budget cannot fit the new turn even if the older read were compacted.
        let second = read_turn("read_2", 200, &"b".repeat(64));
        assert_eq!(
            commit_validated_tool_turn(
                &mut BudgetNotices::default(),
                &mut history,
                &second,
                &[],
                500,
                Deadline::Unlimited,
                &AtomicBool::new(false)
            ),
            Err(CONTEXT_LIMIT),
        );
        assert_eq!(history, snapshot);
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
}

#[cfg(test)]
mod correction_accounting_tests {
    use super::*;

    // The pre-optimization measurement: deep-clone committed, append the
    // partial into the clone when possible, then measure the clone. Kept as
    // the oracle proving the by-reference arithmetic is byte-exact.
    fn legacy_correction_measure(
        committed: &JsonValue,
        partial: Option<&JsonValue>,
        budget: usize,
    ) -> Result<(usize, usize), &'static str> {
        let mut pending = committed.clone();
        if let Some(p) = partial {
            if let JsonValue::Array(items) = &mut pending {
                items.push(p.clone());
            }
        }
        let len = canonical_json_len(&pending, 0, budget)?;
        let count = match &pending {
            JsonValue::Array(a) => a.len(),
            _ => 0,
        };
        Ok((len, count))
    }

    fn sample_partial() -> JsonValue {
        JsonValue::Object(vec![
            ("role".into(), JsonValue::String("assistant".into())),
            (
                "content".into(),
                JsonValue::String("partial \"quoted\" é😀 \u{0001}".into()),
            ),
            (
                "reasoning_content".into(),
                JsonValue::String("tail\nreasoning".into()),
            ),
        ])
    }

    fn sample_committed() -> Vec<JsonValue> {
        vec![
            JsonValue::Array(vec![]),
            JsonValue::Array(vec![JsonValue::Object(vec![
                ("role".into(), JsonValue::String("user".into())),
                ("content".into(), JsonValue::String("task".into())),
            ])]),
            JsonValue::Array(vec![
                JsonValue::Object(vec![
                    ("role".into(), JsonValue::String("system".into())),
                    (
                        "content".into(),
                        JsonValue::String("sys\n\t\u{0000} café".into()),
                    ),
                ]),
                JsonValue::Object(vec![
                    ("role".into(), JsonValue::String("user".into())),
                    ("content".into(), JsonValue::String("x".repeat(500).into())),
                ]),
                JsonValue::Object(vec![
                    ("role".into(), JsonValue::String("assistant".into())),
                    ("content".into(), JsonValue::Null),
                    ("tool_calls".into(), JsonValue::Array(vec![])),
                ]),
            ]),
            // Never produced by the loop; the legacy quirk is pinned anyway.
            JsonValue::Object(vec![("role".into(), JsonValue::String("user".into()))]),
        ]
    }

    #[test]
    fn correction_measure_matches_clone_based_legacy_exactly() {
        let partial = sample_partial();
        for committed in sample_committed() {
            for partial_arg in [None, Some(&partial)] {
                // Loose budget: exact value and element count must agree.
                assert_eq!(
                    correction_committed_len(&committed, partial_arg, 192000),
                    legacy_correction_measure(&committed, partial_arg, 192000),
                    "loose budget divergence"
                );
                // Tight budgets: scan the boundary so both sides cross
                // CONTEXT_LIMIT at exactly the same byte.
                if let Ok((len, _)) = legacy_correction_measure(&committed, partial_arg, 192000) {
                    for budget in [len, len + 1] {
                        assert_eq!(
                            correction_committed_len(&committed, partial_arg, budget),
                            legacy_correction_measure(&committed, partial_arg, budget),
                            "boundary budget {budget} divergence"
                        );
                    }
                    if len > 0 {
                        assert_eq!(
                            correction_committed_len(&committed, partial_arg, len - 1),
                            legacy_correction_measure(&committed, partial_arg, len - 1),
                            "below-boundary divergence"
                        );
                        assert_eq!(
                            correction_committed_len(&committed, partial_arg, len - 1),
                            Err(CONTEXT_LIMIT),
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn correction_measure_matches_constructed_array_wire_length() {
        // The invariant the enforcement relies on: when the accounting says
        // the correction fits, the actual constructed array's canonical length
        // equals the accounted total exactly.
        let partial = sample_partial();
        let feedback = JsonValue::Object(vec![
            ("role".into(), JsonValue::String("user".into())),
            ("content".into(), JsonValue::String("feedback text".into())),
        ]);
        for committed in sample_committed() {
            // The constructed-array invariant only applies when committed is
            // an array, which the loop invariant guarantees; the non-array
            // fixture exists above only to pin the legacy measurement quirk.
            if !matches!(committed, JsonValue::Array(_)) {
                continue;
            }
            for partial_arg in [None, Some(&partial)] {
                let budget = 192000;
                let Ok((committed_len, old_count)) =
                    correction_committed_len(&committed, partial_arg, budget)
                else {
                    continue;
                };
                let feedback_len = canonical_json_len(&feedback, 0, budget).unwrap();
                let sep_len = if old_count > 0 { 1usize } else { 0usize };
                let total = committed_len + sep_len + feedback_len;
                if total > budget {
                    continue;
                }
                // Construct exactly as the loop does: committed items, then
                // the partial when committed is an array, then the feedback.
                let mut items = match &committed {
                    JsonValue::Array(arr) => arr.clone(),
                    _ => Vec::new(),
                };
                if matches!(committed, JsonValue::Array(_)) {
                    if let Some(p) = partial_arg {
                        items.push(p.clone());
                    }
                }
                items.push(feedback.clone());
                let final_len = canonical_json_len(&JsonValue::Array(items), 0, budget).unwrap();
                assert_eq!(
                    final_len, total,
                    "constructed wire length diverged from accounting"
                );
            }
        }
    }
}

#[cfg(test)]
mod history_append_accounting_tests {
    use super::*;

    fn rich_json() -> JsonValue {
        JsonValue::Object(vec![
            ("plain".into(), JsonValue::String("text é😀".into())),
            (
                "escaped".into(),
                JsonValue::String("quote\" slash\\ line\n\u{0000}".into()),
            ),
            (
                "nested".into(),
                JsonValue::Array(vec![
                    JsonValue::Null,
                    JsonValue::Bool(true),
                    JsonValue::Number("-12.50".into()),
                    JsonValue::Object(vec![(
                        "key".into(),
                        JsonValue::String("value\t Привет".into()),
                    )]),
                ]),
            ),
        ])
    }

    fn tool_call(index: u64, id: &str, arguments: JsonValue) -> crate::stream_turn::ToolCall {
        crate::stream_turn::ToolCall {
            index,
            id: id.into(),
            name: "code_test".into(),
            arguments,
        }
    }

    fn turn_with(
        content: Option<String>,
        reasoning: Option<String>,
        tool_calls: Vec<crate::stream_turn::ToolCall>,
    ) -> one_turn::Outcome {
        one_turn::Outcome {
            rejected_tool_turn: None,
            content,
            reasoning_content: reasoning,
            finish_reason: Some("tool_calls".into()),
            usage: None,
            tool_results: vec![JsonValue::Null; tool_calls.len()],
            tool_calls,
            error: None,
        }
    }

    fn sample_committed() -> Vec<JsonValue> {
        vec![
            JsonValue::Array(vec![]),
            JsonValue::Array(vec![JsonValue::Object(vec![
                ("role".into(), JsonValue::String("user".into())),
                ("content".into(), JsonValue::String("task".into())),
            ])]),
            JsonValue::Array(vec![
                JsonValue::Object(vec![
                    ("role".into(), JsonValue::String("system".into())),
                    (
                        "content".into(),
                        JsonValue::String("sys\n\t\u{0000} café 😀".into()),
                    ),
                ]),
                JsonValue::Object(vec![
                    ("role".into(), JsonValue::String("user".into())),
                    ("content".into(), JsonValue::String("x".repeat(500))),
                    ("meta".into(), rich_json()),
                ]),
                JsonValue::Object(vec![
                    ("role".into(), JsonValue::String("assistant".into())),
                    ("content".into(), JsonValue::Null),
                    ("tool_calls".into(), JsonValue::Array(vec![])),
                ]),
            ]),
        ]
    }

    fn sample_turns() -> Vec<(one_turn::Outcome, Vec<JsonValue>)> {
        let one = tool_call(0, "call-é\"", rich_json());
        let two = tool_call(
            1,
            "second\n",
            JsonValue::Array(vec![
                JsonValue::String("arg😀".into()),
                JsonValue::Bool(false),
            ]),
        );
        let long_reasoning = format!("{}{}", "r".repeat(COMMITTED_REASONING_MAX_BYTES), "tail😀");
        vec![
            (
                turn_with(Some("ordinary text é😀".into()), None, vec![]),
                vec![],
            ),
            (turn_with(None, None, vec![one.clone()]), vec![rich_json()]),
            (
                turn_with(
                    Some("".into()),
                    Some("".into()),
                    vec![one.clone(), two.clone()],
                ),
                vec![
                    rich_json(),
                    JsonValue::Array(vec![JsonValue::String("result\u{0000}".into())]),
                ],
            ),
            (
                turn_with(
                    Some("content \"quoted\" \\ \n\u{0001} café😀".into()),
                    Some(long_reasoning),
                    vec![one, two],
                ),
                vec![JsonValue::Null, rich_json()],
            ),
        ]
    }

    // Clone-based oracle for the implementation being replaced, including its
    // already-present projected pre-measurement and post-construction canonical
    // budget check. The oracle intentionally clones; production must not.
    fn legacy_append(
        committed: &JsonValue,
        turn: &one_turn::Outcome,
        results: &[JsonValue],
        budget: usize,
    ) -> Result<(JsonValue, usize), &'static str> {
        let projected_len = projected_pair_len(committed, turn, results, budget)?;

        let mut tool_calls_arr = Vec::with_capacity(turn.tool_calls.len());
        for call in &turn.tool_calls {
            let args_canonical = json::stringify(&call.arguments);
            let func_obj = JsonValue::Object(vec![
                ("name".to_string(), JsonValue::String(call.name.clone())),
                ("arguments".to_string(), JsonValue::String(args_canonical)),
            ]);
            tool_calls_arr.push(JsonValue::Object(vec![
                ("id".to_string(), JsonValue::String(call.id.clone())),
                (
                    "type".to_string(),
                    JsonValue::String("function".to_string()),
                ),
                ("function".to_string(), func_obj),
            ]));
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

        let mut candidate_msgs = match committed {
            JsonValue::Array(arr) => arr.clone(),
            _ => Vec::new(),
        };
        candidate_msgs.push(assistant_msg);
        for (call, projected) in turn.tool_calls.iter().zip(results) {
            candidate_msgs.push(JsonValue::Object(vec![
                ("role".to_string(), JsonValue::String("tool".to_string())),
                (
                    "tool_call_id".to_string(),
                    JsonValue::String(call.id.clone()),
                ),
                (
                    "content".to_string(),
                    JsonValue::String(json::stringify(projected)),
                ),
            ]));
        }
        let candidate = JsonValue::Array(candidate_msgs);
        canonical_json_len(&candidate, 0, budget)?;
        Ok((candidate, projected_len))
    }

    fn assert_same_append_behavior(
        committed: &JsonValue,
        turn: &one_turn::Outcome,
        results: &[JsonValue],
        budget: usize,
    ) {
        let legacy = legacy_append(committed, turn, results, budget);
        let projected = projected_pair_len(committed, turn, results, budget);
        let original = committed.clone();
        let mut actual = committed.clone();
        let optimized = projected.and_then(|projected_len| {
            append_projected_history(&mut actual, turn, results.to_vec(), budget, projected_len)
        });

        match (legacy, optimized) {
            (Ok((expected, projected_len)), Ok(())) => {
                assert_eq!(
                    actual, expected,
                    "constructed history diverged at budget {budget}"
                );
                assert_eq!(
                    canonical_json_len(&actual, 0, budget),
                    Ok(projected_len),
                    "post-construction length diverged from projection at budget {budget}",
                );
            }
            (Err(legacy_error), Err(optimized_error)) => {
                assert_eq!(
                    legacy_error, optimized_error,
                    "error kind diverged at budget {budget}"
                );
                assert_eq!(
                    actual, original,
                    "failed append did not restore committed history"
                );
            }
            (legacy_result, optimized_result) => {
                panic!(
                    "legacy/optimized outcome divergence at budget {budget}: {legacy_result:?} vs {optimized_result:?}"
                )
            }
        }
    }

    #[test]
    fn append_accounting_matches_clone_based_legacy_at_exact_budget_boundaries() {
        for committed in sample_committed() {
            for (turn, results) in sample_turns() {
                let loose = 192_000;
                let baseline = projected_pair_len(&committed, &turn, &results, loose);
                let mut budgets = vec![0, 1, 2, loose];
                if let Ok(len) = baseline {
                    budgets.extend([len / 2, len.saturating_sub(1), len, len + 1]);
                }
                for budget in budgets {
                    assert_same_append_behavior(&committed, &turn, &results, budget);
                }
            }
        }
    }

    #[test]
    fn append_accounting_handles_deep_values_and_nonarray_failclosed() {
        fn nested(depth: usize) -> JsonValue {
            let mut value = JsonValue::String("leaf".into());
            for _ in 0..depth {
                value = JsonValue::Array(vec![value]);
            }
            value
        }

        let committed = JsonValue::Array(vec![]);
        for depth in [0, 60, 63, 64, 65, 80] {
            let call = tool_call(0, "deep", nested(depth));
            let turn = turn_with(None, None, vec![call]);
            let results = vec![nested(depth)];
            for budget in [1_000, 192_000] {
                assert_same_append_behavior(&committed, &turn, &results, budget);
            }
        }

        let turn = turn_with(None, None, vec![]);
        let mut nonarray =
            JsonValue::Object(vec![("role".into(), JsonValue::String("user".into()))]);
        let before = nonarray.clone();
        assert_eq!(
            append_projected_history(&mut nonarray, &turn, vec![], 192_000, 0),
            Err(CONTEXT_LIMIT),
        );
        assert_eq!(nonarray, before);

        // The production caller never invokes the helper after a failed
        // projection. Exercise the restoration path directly anyway: both a
        // post-construction budget failure and an intentionally inconsistent
        // projected length must leave the moved-out committed history intact.
        let committed_with_items = sample_committed().pop().unwrap();
        let loose_projected =
            projected_pair_len(&committed_with_items, &turn, &[], 192_000).unwrap();
        let mut restored = committed_with_items.clone();
        assert_eq!(
            append_projected_history(
                &mut restored,
                &turn,
                vec![],
                loose_projected - 1,
                loose_projected
            ),
            Err(CONTEXT_LIMIT),
        );
        assert_eq!(restored, committed_with_items);
        assert_eq!(
            append_projected_history(&mut restored, &turn, vec![], 192_000, loose_projected - 1),
            Err(PROTOCOL_ERROR),
        );
        assert_eq!(restored, committed_with_items);
    }
}

#[cfg(test)]
mod budget_notice_tests {
    use super::*;
    #[test]
    fn bounded_reminders_are_append_only_and_leave_short_runs_untouched() {
        let mut history = json::parse(r#"[{"role":"user","content":"task"}]"#).unwrap();
        let mut stage = BudgetNotices::default();
        let mut limits = Limits {
            max_turns: 32,
            max_tool_calls: 96,
            max_context_bytes: 4096,
        };
        let original = history.clone();
        append_budget_notice(&mut history, &limits, 5, 23, &mut stage);
        assert_eq!(history, original);
        append_budget_notice(&mut history, &limits, 6, 48, &mut stage);
        let first = history.clone();
        assert_eq!(first.as_array().unwrap().len(), 2);
        append_budget_notice(&mut history, &limits, 9, 60, &mut stage);
        assert_eq!(history, first);
        append_budget_notice(&mut history, &limits, 26, 70, &mut stage);
        assert_eq!(&history.as_array().unwrap()[..2], first.as_array().unwrap());
        limits.max_context_bytes = 16;
        let mut limited = original.clone();
        append_budget_notice(&mut limited, &limits, 29, 90, &mut BudgetNotices::default());
        assert_eq!(limited, original);
    }
}
