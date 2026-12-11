// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use super::*;

fn frame(data: &str) -> Event {
    Event {
        event: None,
        data: data.into(),
    }
}

const TOOL_FINISH: &str = r#"{"choices":[{"index":0,"delta":{"content":"","role":"assistant"},"finish_reason":"tool_calls","native_finish_reason":"tool_calls"}]}"#;
const TRAILER_CHOICE: &str =
    r#"{"index":0,"delta":{"role":"assistant","content":""},"finish_reason":"tool_calls"}"#;
const PARTICLE_USAGE: &str = r#"{"prompt_tokens":3212,"completion_tokens":111,"total_tokens":3323,"cached_tokens":256,"reasoning_tokens":1,"prompt_tokens_details":{"cached_tokens":256}}"#;

fn trailer(choices: &str, usage: &str) -> String {
    format!(r#"{{"choices":[{choices}],"usage":{usage}}}"#)
}

#[test]
fn repeated_tool_finish_preserves_call_and_exact_usage() {
    let mut a = Assembler::new();
    a.accept(frame(r#"{"choices":[{"index":0,"delta":{"reasoning":null,"tool_calls":[{"index":0,"id":"t","type":"function","function":{"name":"read","arguments":"{}"}}]}}]}"#)).unwrap();
    a.accept(frame(TOOL_FINISH)).unwrap();
    a.accept(frame(&trailer(TRAILER_CHOICE, PARTICLE_USAGE)))
        .unwrap();
    a.accept(frame("[DONE]")).unwrap();
    let turn = a.finish().unwrap();
    assert_eq!(turn.finish_reason, "tool_calls");
    assert!(turn.content.is_empty());
    assert!(turn.reasoning_content.is_none());
    assert_eq!(
        turn.tool_calls,
        vec![ToolCall {
            index: 0,
            id: "t".into(),
            name: "read".into(),
            arguments: JsonValue::Object(vec![]),
        }]
    );
    assert_eq!(
        turn.usage,
        Some(Parser::new(PARTICLE_USAGE).unwrap().parse().unwrap())
    );
}

#[test]
fn repeated_finish_rejects_late_payload_and_mismatched_metadata() {
    for choice in [
        TRAILER_CHOICE.replace(r#""content":"""#, r#""content":"late""#),
        TRAILER_CHOICE.replace(r#""content":"""#, r#""content":"","tool_calls":[]"#),
        TRAILER_CHOICE.replace(r#""content":"""#, r#""content":"","reasoning":"late""#),
        TRAILER_CHOICE.replace("assistant", "user"),
        TRAILER_CHOICE.replace("tool_calls", "stop"),
        TRAILER_CHOICE.replace(r#""index":0"#, r#""index":1"#),
        TRAILER_CHOICE.replace(r#""index":0"#, r#""index":0,"message":{}"#),
        format!("{TRAILER_CHOICE},{TRAILER_CHOICE}"),
    ] {
        let mut a = Assembler::new();
        a.accept(frame(TOOL_FINISH)).unwrap();
        assert_eq!(
            a.accept(frame(&trailer(&choice, PARTICLE_USAGE)))
                .unwrap_err(),
            "CHOICE_AFTER_TERMINAL",
            "{choice}"
        );
        assert_eq!(a.finish().unwrap_err(), "ASSEMBLER_POISONED");
    }
}

#[test]
fn repeated_finish_requires_valid_consistent_usage() {
    let mut a = Assembler::new();
    a.accept(frame(TOOL_FINISH)).unwrap();
    for data in [
        r#"{"choices":[{"index":0,"delta":{},"finish_reason":null}]}"#,
        r#"{"choices":[{"index":0,"delta":{},"finish_reason":null}],"usage":null}"#,
    ] {
        a.accept(frame(data)).unwrap();
    }
    for (data, error) in [
        (
            format!(r#"{{"choices":[{TRAILER_CHOICE}]}}"#),
            "CHOICE_AFTER_TERMINAL",
        ),
        (trailer(TRAILER_CHOICE, "null"), "CHOICE_AFTER_TERMINAL"),
        (trailer(TRAILER_CHOICE, "{}"), "CHOICE_AFTER_TERMINAL"),
        (trailer(TRAILER_CHOICE, "5"), "USAGE_NOT_OBJECT"),
        (
            trailer(TRAILER_CHOICE, r#"{"total_tokens":-1}"#),
            "INVALID_USAGE_TOKENS",
        ),
    ] {
        assert_eq!(a.clone().accept(frame(&data)).unwrap_err(), error, "{data}");
    }
    a.accept(frame(&trailer(TRAILER_CHOICE, PARTICLE_USAGE)))
        .unwrap();
    a.accept(frame(&trailer(TRAILER_CHOICE, PARTICLE_USAGE)))
        .unwrap();
    let conflicting = PARTICLE_USAGE.replace("3323", "3324");
    assert_eq!(
        a.accept(frame(&trailer(TRAILER_CHOICE, &conflicting)))
            .unwrap_err(),
        "CONFLICTING_USAGE"
    );
}

#[test]
fn nested_usage_identity_conflicts_and_estimation() {
    let mut a = Assembler::new();
    let original = r#"{"choices":[],"usage":{"prompt_tokens_details":{"cached_tokens":42,"audio_tokens":0},"estimated":true}}"#;
    let reordered = r#"{"choices":[],"usage":{"estimated":false,"prompt_tokens_details":{"audio_tokens":0,"cached_tokens":42}}}"#;
    a.accept(frame(original)).unwrap();
    a.accept(frame(reordered)).unwrap();
    assert_eq!(
        a.usage.as_ref().unwrap().get("estimated"),
        Some(&JsonValue::Bool(true))
    );
    assert_eq!(
        a.accept(frame(&reordered.replace("42", "41"))).unwrap_err(),
        "CONFLICTING_USAGE"
    );
}

#[test]
fn refusal_keeps_usage_and_discards_partial_output() {
    let mut assembler = Assembler::new();
    for row in [
        r#"{"choices":[{"index":0,"delta":{"content":"partial","tool_calls":[{"index":0,"function":{"arguments":"{"}}]}}]}"#,
        r#"{"choices":[{"index":0,"delta":{"refusal":"declined"},"finish_reason":null}]}"#,
        r#"{"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}"#,
        r#"{"choices":[],"usage":{"prompt_tokens":12,"completion_tokens":5}}"#,
        "[DONE]",
    ] {
        assembler.accept(frame(row)).unwrap();
    }
    let turn = assembler.finish().unwrap();
    assert_eq!(turn.finish_reason, "refusal");
    assert!(
        turn.content.is_empty() && turn.reasoning_content.is_none() && turn.tool_calls.is_empty()
    );
    assert_eq!(
        turn.usage
            .unwrap()
            .get("completion_tokens")
            .and_then(JsonValue::as_u64),
        Some(5)
    );
}

#[test]
fn filtered_response_disposes_partial_tools_and_preserves_usage() {
    for terminal in [
        r#"{"choices":[{"index":0,"delta":{"refusal":"blocked"},"finish_reason":"content_filter"}]}"#,
        r#"{"choices":[],"prompt_filter_results":[{"prompt_index":0,"content_filter_results":{"violence":{"filtered":true}}}]}"#,
    ] {
        let mut a = Assembler::new();
        for text in [
            r#"{"choices":[{"index":0,"delta":{"content":"partial","tool_calls":[{"index":0,"function":{"arguments":"{"}}]}}]}"#,
            terminal,
            r#"{"choices":[],"usage":{"prompt_tokens":100,"completion_tokens":20}}"#,
            "[DONE]",
        ] {
            a.accept(frame(text)).unwrap();
        }
        let turn = a.finish().unwrap();
        assert!(turn.tool_calls.is_empty() && turn.content.is_empty());
        assert_eq!(turn.finish_reason, "content_filter");
        assert_eq!(
            turn.usage.unwrap().get("prompt_tokens").unwrap().as_u64(),
            Some(100)
        );
    }
}

#[test]
fn safe_annotation_and_null_delta_fields_preserve_tool_continuations() {
    let mut a = Assembler::new();
    for text in [
        r#"{"choices":[],"usage":null,"prompt_filter_results":[{"prompt_index":0,"content_filter_results":{"hate":{"filtered":false}}}]}"#,
        r#"{"choices":[{"index":0,"delta":{"role":null,"tool_calls":null,"function_call":null,"reasoning_content":null}}]}"#,
        r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"type":"function","id":"t","function":{"name":"read","arguments":"{"}}]}}]}"#,
        r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"type":null,"id":null,"function":{"name":null,"arguments":"}"}}]},"finish_reason":"tool_calls"}]}"#,
        "[DONE]",
    ] {
        a.accept(frame(text)).unwrap();
    }
    let call = a.finish().unwrap().tool_calls.remove(0);
    assert_eq!((call.id.as_str(), call.name.as_str()), ("t", "read"));
    assert_eq!(call.arguments, JsonValue::Object(vec![]));
    for text in [
        r#"{"choices":[]}"#,
        r#"{"choices":[],"prompt_filter_results":[]}"#,
        r#"{"choices":[],"prompt_filter_results":[{"prompt_index":0,"content_filter_results":{"hate":{}}}]}"#,
    ] {
        assert!(Assembler::new().accept(frame(text)).is_err());
    }
}

#[test]
fn test_stream_turn_basic_content() {
    let mut assembler = Assembler::new();
    let ev1 = Event {
            event: None,
            data: r#"{"choices":[{"index":0,"delta":{"role":"assistant","content":"Hello world"},"finish_reason":null}]}"#.to_string(),
        };
    let ev2 = Event {
        event: None,
        data: r#"{"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}"#.to_string(),
    };
    let ev_done = Event {
        event: None,
        data: "[DONE]".to_string(),
    };

    assembler.accept(ev1).unwrap();
    assembler.accept(ev2).unwrap();
    assembler.accept(ev_done).unwrap();

    let turn = assembler.finish().unwrap();
    assert_eq!(turn.content, "Hello world");
    assert_eq!(turn.finish_reason, "stop");
    assert!(turn.tool_calls.is_empty());
}

#[test]
fn test_stream_turn_tool_call() {
    let mut assembler = Assembler::new();
    let ev1 = Event {
            event: None,
            data: r#"{"choices":[{"index":0,"delta":{"role":"assistant","tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"read_file","arguments":"{\"path\":"}}]},"finish_reason":null}]}"#.to_string(),
        };
    let ev2 = Event {
            event: None,
            data: r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"Cargo.toml\"}"}}]},"finish_reason":"tool_calls"}]}"#.to_string(),
        };
    let ev_done = Event {
        event: None,
        data: "[DONE]".to_string(),
    };

    assembler.accept(ev1).unwrap();
    assembler.accept(ev2).unwrap();
    assembler.accept(ev_done).unwrap();

    let turn = assembler.finish().unwrap();
    assert_eq!(turn.finish_reason, "tool_calls");
    assert_eq!(turn.tool_calls.len(), 1);
    assert_eq!(turn.tool_calls[0].id, "call_1");
    assert_eq!(turn.tool_calls[0].name, "read_file");
    let obj = turn.tool_calls[0].arguments.as_object().unwrap();
    assert_eq!(obj[0].0, "path");
    assert_eq!(obj[0].1, JsonValue::String("Cargo.toml".to_string()));
}

#[test]
fn test_stream_turn_validation_errors() {
    let mut assembler = Assembler::new();
    // Missing choice index
    let ev_missing_idx = Event {
        event: None,
        data: r#"{"choices":[{"delta":{"content":"hi"}}]}"#.to_string(),
    };
    assert_eq!(
        assembler.accept(ev_missing_idx).unwrap_err(),
        "MISSING_CHOICE_INDEX"
    );

    // Tool calls not array
    let mut assembler2 = Assembler::new();
    let ev_tool_object = Event {
        event: None,
        data: r#"{"choices":[{"index":0,"delta":{"tool_calls":{}}}]}"#.to_string(),
    };
    assert_eq!(
        assembler2.accept(ev_tool_object).unwrap_err(),
        "TOOL_CALLS_NOT_ARRAY"
    );

    // Non-string reasoning is invalid
    let mut assembler3 = Assembler::new();
    let ev_reasoning_number = Event {
        event: None,
        data: r#"{"choices":[{"index":0,"delta":{"reasoning":7}}]}"#.to_string(),
    };
    assert_eq!(
        assembler3.accept(ev_reasoning_number).unwrap_err(),
        "INVALID_REASONING"
    );
}
#[cfg(all(test, feature = "study-stream-budget"))]
mod stream_budget_regression {
    use super::*;
    #[test]
    fn accepts_fragmented_reasoning_over_old_wire_budget() {
        let data = format!(
            r#"{{"choices":[{{"index":0,"delta":{{"reasoning_content":"{}"}},"finish_reason":null}}]}}"#,
            "x".repeat(4096)
        );
        let mut assembler = Assembler::new();
        for _ in 0..300 {
            assembler
                .accept(Event {
                    event: None,
                    data: data.clone(),
                })
                .unwrap();
        }
        assembler
            .accept(Event {
                event: None,
                data:
                    r#"{"choices":[{"index":0,"delta":{"content":"ok"},"finish_reason":"stop"}]}"#
                        .into(),
            })
            .unwrap();
        assembler
            .accept(Event {
                event: None,
                data: "[DONE]".into(),
            })
            .unwrap();
        assert_eq!(assembler.finish().unwrap().content, "ok");
    }
    #[test]
    fn retains_finite_wire_budget_and_poison_on_overflow() {
        let data = format!(
            r#"{{"choices":[{{"index":0,"delta":{{"reasoning_content":"{}"}},"finish_reason":null}}]}}"#,
            "x".repeat(4096)
        );
        let mut assembler = Assembler::new();
        let mut overflow = None;
        for _ in 0..3000 {
            if let Err(e) = assembler.accept(Event {
                event: None,
                data: data.clone(),
            }) {
                overflow = Some(e);
                break;
            }
        }
        assert_eq!(overflow.as_deref(), Some("CUMULATIVE_LIMIT_EXCEEDED"));
        assert_eq!(assembler.finish().unwrap_err(), "ASSEMBLER_POISONED");
    }
}

#[cfg(test)]
mod reasoning_history_tests {
    use super::*;
    #[test]
    fn fragmented_reasoning_and_truncation_retain_progress_without_partial_tool_execution() {
        let mut a = Assembler::new();
        for text in [
            r#"{"choices":[{"index":0,"delta":{"reasoning_content":"First "},"finish_reason":null}]}"#,
            r#"{"choices":[{"index":0,"delta":{"reasoning_content":"second","content":"Partial answer"},"finish_reason":null}]}"#,
            r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"x","type":"function","function":{"name":"code_write","arguments":"{unfinished"}}]},"finish_reason":"length"}]}"#,
            "[DONE]",
        ] {
            a.accept(Event {
                event: None,
                data: text.into(),
            })
            .unwrap();
        }
        let turn = a.finish().unwrap();
        assert_eq!(turn.reasoning_content.as_deref(), Some("First second"));
        assert_eq!(turn.content, "Partial answer");
        assert!(turn.tool_calls.is_empty());
    }
}
