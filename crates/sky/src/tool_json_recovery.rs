// Sky by NEXCORE - Created by Teo
// SPDX-License-Identifier: MPL-2.0

//! Lossless, non-executable record of a completely received malformed JSON batch.
//! This is deliberately separate from ToolCall: raw arguments are never granted
//! authority by substituting a parsed placeholder.
use crate::json::{self, JsonValue as J};

pub const INVALID_TOOL_JSON: &str = "INVALID_TOOL_JSON";
pub const INVALID_TOOL_JSON_LIMIT: &str = "INVALID_TOOL_JSON_LIMIT";
pub const MAX_CORRECTIONS: usize = 2;
pub const INVALID_COMPLETE_POSITION: &str = "INVALID_COMPLETE_POSITION";
pub const INVALID_COMPLETE_POSITION_LIMIT: &str = "INVALID_COMPLETE_POSITION_LIMIT";

#[derive(Clone, Debug, PartialEq)]
pub struct RejectedTurn {
    pub(crate) assistant: J,
    pub(crate) usage: J,
    misplaced_completion: bool,
}

#[cfg(all(test, feature = "study-json-recovery"))]
mod tests {
    use super::*;
    use crate::{sse::Event, stream_turn::Assembler};

    fn schema() -> J {
        json::parse(r#"[{"function":{"name":"read"}},{"function":{"name":"edit"}}]"#).unwrap()
    }
    fn assemble(
        raw: &[(&str, &str, &str)],
        done: bool,
        usage: Option<J>,
        finish: &str,
    ) -> Assembler {
        let calls = raw
            .iter()
            .enumerate()
            .map(|(index, (id, name, args))| {
                J::Object(vec![
                    ("index".into(), J::Number(index.to_string())),
                    ("id".into(), J::String((*id).into())),
                    ("type".into(), J::String("function".into())),
                    (
                        "function".into(),
                        J::Object(vec![
                            ("name".into(), J::String((*name).into())),
                            ("arguments".into(), J::String((*args).into())),
                        ]),
                    ),
                ])
            })
            .collect();
        let value = J::Object(vec![
            (
                "choices".into(),
                J::Array(vec![J::Object(vec![
                    ("index".into(), J::Number("0".into())),
                    (
                        "delta".into(),
                        J::Object(vec![
                            ("content".into(), J::String("original content".into())),
                            (
                                "reasoning_content".into(),
                                J::String("original reasoning".into()),
                            ),
                            ("tool_calls".into(), J::Array(calls)),
                        ]),
                    ),
                    ("finish_reason".into(), J::String(finish.into())),
                ])]),
            ),
            ("usage".into(), usage.unwrap_or(J::Null)),
        ]);
        let mut assembler = Assembler::new();
        assembler
            .accept(Event {
                event: None,
                data: json::stringify(&value),
            })
            .unwrap();
        if done {
            assembler
                .accept(Event {
                    event: None,
                    data: "[DONE]".into(),
                })
                .unwrap();
        }
        assembler
    }
    fn usage() -> Option<J> {
        Some(json::parse(r#"{"prompt_tokens":10,"completion_tokens":20,"total_tokens":30,"completion_tokens_details":{"reasoning_tokens":15}}"#).unwrap())
    }

    #[test]
    fn lossless_mixed_batch_is_non_executable_and_wire_history_round_trips() {
        let raw = [
            ("good", "read", r#"{ "path": "sample.txt" }"#),
            ("bad", "edit", "{\"new\":\"unterminated"),
        ];
        let assembler = assemble(&raw, true, usage(), "tool_calls");
        assert_eq!(
            assembler.clone().finish().unwrap_err(),
            "INVALID_TOOL_ARGUMENTS_JSON"
        );
        let record = assembler.rejected_json(&schema()).unwrap();
        assert_eq!(record.call_count(), 2);
        assert_eq!(
            json::stringify(&record.usage),
            json::stringify(&usage().unwrap())
        );
        let exchange = record.exchange();
        assert_eq!(exchange.len(), 3);
        let round_trip = crate::model_names::messages(&J::Array(exchange.clone()));
        assert_eq!(round_trip.as_array().unwrap()[0], record.assistant);
        for (index, (_, _, args)) in raw.iter().enumerate() {
            assert_eq!(
                record
                    .assistant
                    .get("tool_calls")
                    .unwrap()
                    .as_array()
                    .unwrap()[index]
                    .get("function")
                    .unwrap()
                    .get("arguments")
                    .unwrap()
                    .as_str(),
                Some(*args)
            );
            let reply = json::parse(
                exchange[index + 1]
                    .get("content")
                    .unwrap()
                    .as_str()
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(reply.get("side_effects"), Some(&J::Bool(false)));
            assert_eq!(reply.get("ok"), Some(&J::Bool(false)));
            assert_eq!(
                reply.get("code").and_then(J::as_str),
                Some(if index == 0 {
                    "TURN_NOT_EXECUTED"
                } else {
                    INVALID_TOOL_JSON
                })
            );
        }
        // Resume binding remains fail-closed. Rejection history is not an
        // executable grant and cannot bypass the existing public-result parser.
        assert!(crate::model_history::validate_resume(&J::Array(exchange), 192000, 96).is_err());
    }

    #[test]
    fn incomplete_or_unaccounted_streams_are_never_recovered() {
        let raw = [("a", "read", "{")];
        for (done, tokens, finish) in [
            (false, usage(), "tool_calls"),
            (true, None, "tool_calls"),
            (
                true,
                Some(json::parse(r#"{"prompt_tokens":1,"completion_tokens":2}"#).unwrap()),
                "tool_calls",
            ),
            (true, usage(), "length"),
            (true, usage(), "stop"),
        ] {
            assert!(
                assemble(&raw, done, tokens, finish)
                    .rejected_json(&schema())
                    .is_none()
            );
        }
    }

    #[test]
    fn valid_json_and_bad_envelopes_are_outside_recovery() {
        for raw in [
            vec![("a", "read", "{}")],
            vec![("a", "read", "[]")],
            vec![("a", "unknown", "{")],
            vec![("a", "code_read", "{")],
            vec![("a", "read", "{"), ("a", "edit", "{")],
            vec![("bad\nid", "read", "{")],
        ] {
            assert!(
                assemble(&raw, true, usage(), "tool_calls")
                    .rejected_json(&schema())
                    .is_none(),
                "{raw:?}"
            );
        }
    }

    #[test]
    fn poisoned_or_noncontiguous_streams_remain_terminal() {
        let mut assembler = assemble(&[("a", "read", "{")], false, usage(), "tool_calls");
        assert!(
            assembler
                .accept(Event {
                    event: Some("error".into()),
                    data: "{}".into()
                })
                .is_err()
        );
        assert!(assembler.rejected_json(&schema()).is_none());
        let mut assembler = Assembler::new();
        assembler.accept(Event { event: None, data: r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":1,"id":"a","type":"function","function":{"name":"read","arguments":"{"}}]},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}}"#.into() }).unwrap();
        assembler
            .accept(Event {
                event: None,
                data: "[DONE]".into(),
            })
            .unwrap();
        assert!(assembler.rejected_json(&schema()).is_none());
    }
}

impl RejectedTurn {
    #[cfg(feature = "study-json-recovery")]
    pub(crate) fn from_wire(assistant: J, usage: J, tools: &J) -> Option<Self> {
        Self::from_wire_kind(assistant, usage, tools, false)
    }

    #[cfg(all(
        feature = "study-json-recovery",
        feature = "study-fused-verify",
        feature = "study-batch-complete"
    ))]
    pub(crate) fn from_completion_wire(assistant: J, usage: J, tools: &J) -> Option<Self> {
        Self::from_wire_kind(assistant, usage, tools, true)
    }

    #[cfg(feature = "study-json-recovery")]
    fn from_wire_kind(
        assistant: J,
        usage: J,
        tools: &J,
        misplaced_completion: bool,
    ) -> Option<Self> {
        let schema = tools.as_array()?;
        for key in ["prompt_tokens", "completion_tokens", "total_tokens"] {
            usage.get(key)?.as_u64()?;
        }
        let calls = assistant.get("tool_calls")?.as_array()?;
        if calls.is_empty() || calls.len() > crate::stream_turn::MAX_TOOL_CALLS {
            return None;
        }
        let mut ids = std::collections::HashSet::new();
        let mut malformed = false;
        for call in calls {
            let id = call.get("id")?.as_str()?;
            if crate::tool_call_id::validate(id).is_err() || !ids.insert(id) {
                return None;
            }
            if call.get("type")?.as_str()? != "function" {
                return None;
            }
            let function = call.get("function")?;
            let name = function.get("name")?.as_str()?;
            if !schema.iter().any(|entry| {
                entry
                    .get("function")
                    .and_then(|v| v.get("name"))
                    .and_then(J::as_str)
                    == Some(name)
            }) {
                return None;
            }
            let raw = function.get("arguments")?.as_str()?;
            match json::parse(raw) {
                Err(_) => malformed = true,
                // A well formed JSON scalar is a schema error, outside this fix.
                Ok(value) if value.as_object().is_none() => return None,
                Ok(_) => {}
            }
        }
        if malformed == misplaced_completion {
            return None;
        }
        Some(Self {
            assistant,
            usage,
            misplaced_completion,
        })
    }

    pub fn raw_assistant(&self) -> &J {
        &self.assistant
    }
    pub(crate) fn limit_code(&self) -> &'static str {
        if self.misplaced_completion {
            INVALID_COMPLETE_POSITION_LIMIT
        } else {
            INVALID_TOOL_JSON_LIMIT
        }
    }
    pub fn call_count(&self) -> usize {
        self.assistant
            .get("tool_calls")
            .and_then(J::as_array)
            .map_or(0, Vec::len)
    }

    // Canonical history uses the same exact alias mapping as ordinary turns.
    // Argument strings, reasoning and content remain byte-for-byte unchanged.
    pub(crate) fn exchange(&self) -> Vec<J> {
        let mut assistant = self.assistant.clone();
        let J::Object(fields) = &mut assistant else {
            unreachable!()
        };
        let (_, J::Array(calls)) = fields
            .iter_mut()
            .find(|(key, _)| key == "tool_calls")
            .unwrap()
        else {
            unreachable!()
        };
        let mut replies = Vec::with_capacity(calls.len());
        let count = calls.len();
        for (index, call) in calls.iter_mut().enumerate() {
            let id = call.get("id").unwrap().as_str().unwrap().to_string();
            let raw = call
                .get("function")
                .unwrap()
                .get("arguments")
                .unwrap()
                .as_str()
                .unwrap();
            let code = if self.misplaced_completion {
                let function = call.get("function").unwrap();
                let mutation = matches!(
                    function.get("name").and_then(J::as_str),
                    Some("write" | "edit")
                );
                if index + 1 != count
                    && mutation
                    && json::parse(raw)
                        .ok()
                        .and_then(|v| v.get("complete").cloned())
                        == Some(J::Bool(true))
                {
                    INVALID_COMPLETE_POSITION
                } else {
                    "TURN_NOT_EXECUTED"
                }
            } else if json::parse(raw).is_err() {
                INVALID_TOOL_JSON
            } else {
                "TURN_NOT_EXECUTED"
            };
            let hint = if self.misplaced_completion {
                "No tool in this batch was executed. Reissue the necessary calls unchanged except for the completion flag: omit complete on intermediate calls; set complete:true only on the last mutation when the entire batch is ready for verification."
            } else {
                "No tool in this batch was executed. Reissue the necessary calls with complete JSON object arguments; keep each call concise."
            };
            let result = J::Object(vec![
                ("code".into(), J::String(code.into())),
                ("id".into(), J::String(id.clone())),
                ("ok".into(), J::Bool(false)),
                ("side_effects".into(), J::Bool(false)),
                ("message".into(), J::String(hint.into())),
            ]);
            replies.push(J::Object(vec![
                ("role".into(), J::String("tool".into())),
                ("tool_call_id".into(), J::String(id)),
                ("content".into(), J::String(json::stringify(&result))),
            ]));
            if let J::Object(call_fields) = call {
                if let Some((_, J::Object(function))) =
                    call_fields.iter_mut().find(|(key, _)| key == "function")
                {
                    if let Some((_, J::String(name))) =
                        function.iter_mut().find(|(key, _)| key == "name")
                    {
                        *name = match name.as_str() {
                            "read" => "code_read",
                            "edit" => "code_change",
                            "write" => "code_write",
                            other => other,
                        }
                        .to_string();
                    }
                }
            }
        }
        let mut exchange = vec![assistant];
        exchange.extend(replies);
        exchange
    }
}

#[cfg(all(
    test,
    feature = "study-json-recovery",
    feature = "study-fused-verify",
    feature = "study-batch-complete"
))]
mod completion_position_tests {
    use super::*;
    use crate::{sse::Event, stream_turn::Assembler};

    fn schema() -> J {
        crate::model_names::tools(
            &json::parse(
                r#"[
            {"function":{"name":"code_write","parameters":{"properties":{}}}},
            {"function":{"name":"code_verify","parameters":{"properties":{}}}}
        ]"#,
            )
            .unwrap(),
        )
    }
    fn response(first: &str, last: &str, done: bool, usage: bool) -> Assembler {
        let mut a = Assembler::new();
        let mut fields = vec![(
            "choices".into(),
            J::Array(vec![J::Object(vec![
                ("index".into(), J::Number("0".into())),
                (
                    "delta".into(),
                    J::Object(vec![
                        (
                            "reasoning_content".into(),
                            J::String("authentic reasoning".into()),
                        ),
                        (
                            "tool_calls".into(),
                            J::Array(
                                [first, last]
                                    .into_iter()
                                    .enumerate()
                                    .map(|(i, raw)| {
                                        J::Object(vec![
                                            ("index".into(), J::Number(i.to_string())),
                                            ("id".into(), J::String(format!("a{i}"))),
                                            ("type".into(), J::String("function".into())),
                                            (
                                                "function".into(),
                                                J::Object(vec![
                                                    ("name".into(), J::String("write".into())),
                                                    ("arguments".into(), J::String(raw.into())),
                                                ]),
                                            ),
                                        ])
                                    })
                                    .collect(),
                            ),
                        ),
                    ]),
                ),
                ("finish_reason".into(), J::String("tool_calls".into())),
            ])]),
        )];
        if usage {
            fields.push((
                "usage".into(),
                json::parse(r#"{"prompt_tokens":1,"completion_tokens":2,"total_tokens":3}"#)
                    .unwrap(),
            ));
        }
        a.accept(Event {
            event: None,
            data: json::stringify(&J::Object(fields)),
        })
        .unwrap();
        if done {
            a.accept(Event {
                event: None,
                data: "[DONE]".into(),
            })
            .unwrap();
        }
        a
    }
    #[test]
    fn completion_recovery_is_lossless_and_recognition_never_changes_turn() {
        let first = r#" { "path":"a", "content":"x", "complete":true } "#;
        let last = r#"{"path":"b","content":"y"}"#;
        let a = response(first, last, true, true);
        let original = a.clone().finish().unwrap();
        assert!(crate::fused_verify::misplaced_completion(
            &original,
            &schema()
        ));
        let r = a.rejected_completion(&schema()).unwrap().unwrap();
        assert_eq!(a.finish().unwrap(), original);
        assert_eq!(
            r.assistant.get("reasoning_content").and_then(J::as_str),
            Some("authentic reasoning")
        );
        assert_eq!(
            r.assistant.get("tool_calls").unwrap().as_array().unwrap()[0]
                .get("function")
                .unwrap()
                .get("arguments")
                .and_then(J::as_str),
            Some(first)
        );
        let exchange = r.exchange();
        for (index, code) in [(1, INVALID_COMPLETE_POSITION), (2, "TURN_NOT_EXECUTED")] {
            let value =
                json::parse(exchange[index].get("content").and_then(J::as_str).unwrap()).unwrap();
            assert_eq!(value.get("code").and_then(J::as_str), Some(code));
            assert_eq!(value.get("side_effects"), Some(&J::Bool(false)));
        }
        assert!(crate::model_history::validate_resume(&J::Array(exchange), 192000, 96).is_err());
    }
    #[test]
    fn valid_completion_and_other_bad_batches_do_not_enter_recovery() {
        let good = r#"{"path":"b","content":"y","complete":true}"#;
        for (first, last) in [
            (r#"{"path":"a","content":"x","complete":true}"#, good),
            (
                r#"{"path":"a","content":"x"}"#,
                r#"{"path":"b","content":"y"}"#,
            ),
            (
                r#"{"path":"a","content":"x","complete":"true"}"#,
                r#"{"path":"b","content":"y"}"#,
            ),
            (
                r#"{"path":"a","content":"x","complete":true,"complete":true}"#,
                r#"{"path":"b","content":"y"}"#,
            ),
        ] {
            assert!(
                response(first, last, true, true)
                    .rejected_completion(&schema())
                    .unwrap()
                    .is_none()
            );
        }
        let first = r#"{"path":"a","content":"x","complete":true}"#;
        let last = r#"{"path":"b","content":"y"}"#;
        assert!(
            response(first, last, false, true)
                .rejected_completion(&schema())
                .unwrap()
                .is_none()
        );
        assert!(
            response(first, last, true, false)
                .rejected_completion(&schema())
                .is_err()
        );
        let no_verify = J::Array(schema().as_array().unwrap()[..1].to_vec());
        assert!(
            response(first, last, true, true)
                .rejected_completion(&no_verify)
                .unwrap()
                .is_none()
        );
    }
}
