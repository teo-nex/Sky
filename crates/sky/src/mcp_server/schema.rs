// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

//! MCP tool descriptions and capabilities by policy and client.
use super::{MAX_PLAN_STEPS, MAX_TASK_CHARS, Policy, object};
use crate::json::{JsonValue, parse_control as parse_json, stringify};

pub const TERMINAL_TOOL_TIMEOUT_SECONDS: u64 = 720;

/// Guidance for terminal MCP calls executed inside a yielding Codex tool cell.
pub fn codex_terminal_call(description: &str) -> String {
    let yield_ms = TERMINAL_TOOL_TIMEOUT_SECONDS * 1000;
    format!(
        "{description} In Codex Code Mode, start functions.exec with this exact first line:\n\
         // @exec: {{\"yield_time_ms\": {yield_ms}}}\n\
         Chain the requested follow-up operations in this same cell. Await Sky; check isError, parse content[0].text, \
         and require state SUCCEEDED. Then await each explicitly requested delivery, read or check in order, stopping on error. \
         Return the final result or first failure; without follow-ups return the Sky receipt. If the cell yields, resume it with functions.wait and yield_time_ms={yield_ms}."
    )
}

/// Select prompt wording once per MCP connection. Older clients that omit
/// clientInfo retain the original Codex instructions.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ClientGuide {
    Codex,
    Native,
}

impl ClientGuide {
    pub fn from_initialize(params: &JsonValue) -> Self {
        match params
            .get("clientInfo")
            .and_then(|v| v.get("name"))
            .and_then(JsonValue::as_str)
        {
            None | Some("") => Self::Codex,
            Some(name)
                if name
                    .to_ascii_lowercase()
                    .split(|c: char| !c.is_ascii_alphanumeric())
                    .find(|token| !token.is_empty() && *token != "openai")
                    == Some("codex") =>
            {
                Self::Codex
            }
            Some(_) => Self::Native,
        }
    }

    pub fn terminal(self, description: &str) -> String {
        match self {
            Self::Codex => codex_terminal_call(description),
            Self::Native => description.to_owned(),
        }
    }
}

fn tool_schema(
    name: &str,
    desc: &str,
    props: Vec<(String, JsonValue)>,
    required: &[&str],
) -> JsonValue {
    JsonValue::Object(vec![
        ("name".into(), JsonValue::String(name.into())),
        ("description".into(), JsonValue::String(desc.into())),
        (
            "inputSchema".into(),
            JsonValue::Object(vec![
                ("type".into(), JsonValue::String("object".into())),
                ("properties".into(), JsonValue::Object(props)),
                (
                    "required".into(),
                    JsonValue::Array(
                        required
                            .iter()
                            .map(|s| JsonValue::String((*s).into()))
                            .collect(),
                    ),
                ),
                ("additionalProperties".into(), JsonValue::Bool(false)),
            ]),
        ),
    ])
}

pub fn tools_list_json() -> JsonValue {
    tools_for_client(ClientGuide::Codex)
}

pub(super) fn tools_for_client(guide: ClientGuide) -> JsonValue {
    let id_prop = || {
        object(vec![
            ("type", JsonValue::String("string".into())),
            ("pattern", JsonValue::String("^[A-Za-z0-9_-]{1,64}$".into())),
        ])
    };
    let task_prop = || {
        object(vec![
            ("type", JsonValue::String("string".into())),
            ("minLength", JsonValue::Number("1".into())),
            ("maxLength", JsonValue::Number(MAX_TASK_CHARS.to_string())),
        ])
    };
    let summary_prop = || {
        object(vec![
        ("type", JsonValue::String("boolean".into())),
        ("description", JsonValue::String("Use true for status, candidate identity, checks and any requested inline artifact without the full worker record.".into())),
    ])
    };
    let lifecycle = |name: &str, desc: &str| {
        tool_schema(
            name,
            desc,
            vec![("request_id".into(), id_prop())],
            &["request_id"],
        )
    };
    JsonValue::Object(vec![(
        "tools".into(),
        JsonValue::Array(vec![
            tool_schema(
                "sky_policy",
                "Read operator scope, limits and enforcement limitations. No inference.",
                vec![],
                &[],
            ),
            tool_schema(
                "sky_submit",
                "Submit one coding worker through Sky; fixed operator scope/model/checks. Idempotent request_id; no retries or auto-apply.",
                vec![("request_id".into(), id_prop()), ("task".into(), task_prop())],
                &["request_id", "task"],
            ),
            lifecycle(
                "sky_status",
                "Read job lifecycle state; RUNNING is not a successful solution.",
            ),
            lifecycle(
                "sky_cancel",
                "Request cooperative cancellation; poll until terminal, retain all evidence.",
            ),
            tool_schema(
                "sky_result",
                "Read terminal result and evidence paths. Use summary_only for compact status.",
                vec![
                    ("request_id".into(), id_prop()),
                    (
                        "summary_only".into(),
                        object(vec![("type", JsonValue::String("boolean".into()))]),
                    ),
                ],
                &["request_id"],
            ),
            tool_schema(
                "sky_run",
                &guide.terminal("Submit one coding worker and wait for its terminal status and candidate. If the caller identified a brief in the project, reference it and add only instructions missing from that brief. The worker reads the files. request_id is idempotent. The candidate is never applied automatically."),
                vec![("request_id".into(), id_prop()), ("task".into(), task_prop()), ("summary_only".into(), summary_prop())],
                &["request_id", "task"],
            ),
            tool_schema(
                "sky_run_plan",
                &guide.terminal("Delegate a related set of fixes in one call and wait for one verified candidate. Provide ordered steps on the same project. A single worker follows them in one workspace with the configured scope and checks. Combined steps including numbering must fit 1000 characters. Use this for related fixes and stop after the terminal result. The candidate is never applied automatically."),
                vec![
                    ("request_id".into(), id_prop()),
                    ("summary_only".into(), summary_prop()),
                    (
                        "steps".into(),
                        object(vec![
                            ("type", JsonValue::String("array".into())),
                            ("items", task_prop()),
                            ("minItems", JsonValue::Number("1".into())),
                            (
                                "maxItems",
                                JsonValue::Number(MAX_PLAN_STEPS.to_string()),
                            ),
                        ]),
                    ),
                ],
                &["request_id", "steps"],
            ),
        ]),
    )])
}

pub(super) fn policy_tools(policy: &Policy, guide: ClientGuide) -> JsonValue {
    let mut doc = tools_for_client(guide);
    let JsonValue::Object(fields) = &mut doc else {
        panic!("static tools");
    };
    let tools_index = fields
        .iter()
        .position(|(key, _)| key == "tools")
        .expect("tool list");
    let tools = match &mut fields[tools_index].1 {
        JsonValue::Array(rows) => rows,
        _ => panic!("tool list"),
    };
    let feedback = policy
        .raw
        .get("parent_feedback")
        .and_then(JsonValue::as_bool)
        == Some(true);
    let id = || {
        object(vec![
            ("type", JsonValue::String("string".into())),
            ("pattern", JsonValue::String("^[A-Za-z0-9_-]{1,64}$".into())),
        ])
    };
    if feedback {
        tools.retain(|t| {
            !matches!(
                t.get("name").and_then(JsonValue::as_str),
                Some("sky_run" | "sky_run_plan")
            )
        });
        tools.push(tool_schema(
            "sky_review",
            "Read verified candidate and current review identity. No inference.",
            vec![("request_id".into(), id())],
            &["request_id"],
        ));
        tools.push(tool_schema(
            "sky_feedback",
            "Accept, reject, or send concrete comments to the SAME worker. No reset of history, time or counters.",
            vec![
                ("request_id".into(), id()),
                (
                    "round".into(),
                    object(vec![
                        ("type", JsonValue::String("integer".into())),
                        ("minimum", JsonValue::Number("1".into())),
                    ]),
                ),
                (
                    "request_sha256".into(),
                    object(vec![("type", JsonValue::String("string".into()))]),
                ),
                (
                    "decision".into(),
                    object(vec![
                        ("type", JsonValue::String("string".into())),
                        (
                            "enum",
                            JsonValue::Array(vec![
                                JsonValue::String("accept".into()),
                                JsonValue::String("revise".into()),
                                JsonValue::String("reject".into()),
                            ]),
                        ),
                    ]),
                ),
                (
                    "feedback".into(),
                    object(vec![
                        ("type", JsonValue::String("string".into())),
                        ("maxLength", JsonValue::Number("16000".into())),
                    ]),
                ),
            ],
            &["request_id", "round", "request_sha256", "decision", "feedback"],
        ));
    }
    if policy.raw.get("handoff_only").and_then(JsonValue::as_bool) == Some(true) {
        tools.retain(|t| {
            matches!(
                t.get("name").and_then(JsonValue::as_str),
                Some("sky_run_plan" | "sky_status" | "sky_result" | "sky_cancel")
            )
        });
    }
    parse_json(&stringify(&doc)).expect("valid tool schemas")
}
