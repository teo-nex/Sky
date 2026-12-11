// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use crate::{
    json::{self, JsonValue},
    model_client::{Client, Deadline},
    turn_gate,
    worker_tools::Tools,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

pub struct Outcome {
    pub rejected_tool_turn: Option<crate::tool_json_recovery::RejectedTurn>,
    pub content: Option<String>,
    pub reasoning_content: Option<String>,
    pub finish_reason: Option<String>,
    pub usage: Option<JsonValue>,
    pub tool_calls: Vec<crate::stream_turn::ToolCall>,
    pub tool_results: Vec<JsonValue>,
    pub error: Option<String>,
}

fn check_failure(name: &str, result: &JsonValue) -> Option<&'static str> {
    (name == "code_verify"
        && result.get("ok").and_then(JsonValue::as_bool) == Some(false)
        && result.get("code").and_then(JsonValue::as_str) == Some(crate::checks::CHECK_EXECUTABLE_MISSING))
        .then_some(crate::checks::CHECK_EXECUTABLE_MISSING)
}

fn member<'a>(item: &'a mut JsonValue, key: &str) -> Option<&'a mut JsonValue> {
    let JsonValue::Object(fields) = item else { return None };
    fields.iter_mut().find(|(k, _)| k == key).map(|(_, v)| v)
}

fn advertise_edit_actions(schema: &mut JsonValue, actions: &[&str], help: &str) {
    let JsonValue::Array(tools) = schema else { return };
    for tool in tools {
        let Some(f) = member(tool, "function") else { continue };
        if f.get("name").and_then(JsonValue::as_str) != Some("code_change") { continue; }
        if let Some(JsonValue::String(description)) = member(f, "description").filter(|_| !help.is_empty()) {
            description.push(' ');
            description.push_str(help);
        }
        let Some(p) = member(f, "parameters") else { continue };
        if let Some(JsonValue::Array(keys)) = member(p, "required") {
            keys.retain(|key| key.as_str() != Some("old"));
        }
        if let Some(JsonValue::Array(values)) = member(p, "properties")
            .and_then(|v| member(v, "action")).and_then(|v| member(v, "enum")) {
            values.extend(actions.iter().map(|action| JsonValue::String((*action).into())));
        }
    }
}

fn constrain_code_run_command_ids(mut schema: JsonValue, command_ids: &[String]) -> JsonValue {
    if command_ids.is_empty() {
        return schema;
    }
    if let JsonValue::Array(tools) = &mut schema {
        for tool in tools {
            if let JsonValue::Object(tool_obj) = tool {
                let is_code_run = tool_obj
                    .iter()
                    .any(|(k, v)| k == "function" && matches!(v, JsonValue::Object(f) if f.iter().any(|(fk, fv)| fk == "name" && fv.as_str() == Some("code_run"))));
                if is_code_run {
                    for (k, v) in tool_obj.iter_mut() {
                        if k == "function" {
                            if let JsonValue::Object(func_obj) = v {
                                for (fk, fv) in func_obj.iter_mut() {
                                    if fk == "parameters" {
                                        if let JsonValue::Object(param_obj) = fv {
                                            for (pk, pv) in param_obj.iter_mut() {
                                                if pk == "properties" {
                                                    if let JsonValue::Object(prop_obj) = pv {
                                                        for (idk, idv) in prop_obj.iter_mut() {
                                                            if idk == "id" {
                                                                if let JsonValue::Object(id_props) = idv {
                                                                    let enum_vals = command_ids
                                                                        .iter()
                                                                        .map(|id| JsonValue::String(id.clone()))
                                                                        .collect();
                                                                    id_props.push(("enum".to_string(), JsonValue::Array(enum_vals)));
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    schema
}

pub fn tool_schema() -> JsonValue {
    const SCHEMA_STR: &str = r#"[
  {
    "type": "function",
    "function": {
      "name": "code_read",
      "description": "Read a granted project-relative path. start/end are inclusive, 1-based lines. For the entire file or range, pass each next verbatim as cursor with the same path and no bounds. STALE_READ needs a fresh read.",
      "parameters": {
        "type": "object",
        "additionalProperties": false,
        "properties": {
          "path": { "type": "string" },
          "start": { "type": "integer", "minimum": 1 },
          "end": { "type": "integer", "minimum": 1 },
          "cursor": { "type": "string", "maxLength": 127 }
        },
        "required": ["path"]
      }
    }
  },
  {
    "type": "function",
    "function": {
      "name": "code_search",
      "description": "Find a literal key in granted files. Results are path:line:text; read that path with start=end=line. If truncated and all matches matter, read every relevant file through its final page.",
      "parameters": {
        "type": "object",
        "additionalProperties": false,
        "properties": {
          "query": {
            "type": "string",
            "minLength": 1,
            "maxLength": 4000
          },
          "path": {
            "type": "string",
            "default": "."
          },
          "paths_only": {
            "type": "boolean",
            "description": "Match a literal substring of granted paths instead of file contents."
          }
        },
        "required": ["query"]
      }
    }
  },
  {
    "type": "function",
    "function": {
      "name": "code_change",
      "description": "For a local edit, replace one unique nonempty old substring with new. replace/delete require a fresh code_read. create needs a missing path; delete needs empty new. Both ignore old.",
      "parameters": {
        "type": "object",
        "additionalProperties": false,
        "properties": {
          "path": { "type": "string" },
          "action": {
            "type": "string",
            "enum": ["create", "replace", "delete"]
          },
          "old": {
            "type": "string",
            "minLength": 1
          },
          "new": { "type": "string", "description": "Replacement text. For replace, always send this field. To remove the matched substring send an explicit empty string." }
        },
        "required": ["path", "action", "old", "new"]
      }
    }
  },
  {
    "type": "function",
    "function": {
      "name": "code_write",
      "description": "Write a whole file (4 MiB max). Read an existing file first, even if empty; reread after writing. Empty content cannot erase an existing nonempty file. For a small replacement use code_change.",
      "parameters": {
        "type": "object",
        "additionalProperties": false,
        "properties": {
          "path": { "type": "string" },
          "content": { "type": "string" }
        },
        "required": ["path", "content"]
      }
    }
  },
  {
    "type": "function",
    "function": {
      "name": "code_run",
      "description": "Execute one ID from sealed contract commands; check IDs are not command IDs; use code_verify with {} to execute all selected checks; no argv/cwd/env overrides.",
      "parameters": {
        "type": "object",
        "additionalProperties": false,
        "properties": {
          "id": { "type": "string" }
        },
        "required": ["id"]
      }
    }
  },
  {
    "type": "function",
    "function": {
      "name": "code_compute",
      "description": "3D rotations without a path: orient3([forward xyz],[up xyz]) maps local -Z and +Y to the chosen direction and projected up, returning quaternion xyzw. rotate3([xyzw],[xyz]) applies one. For floating-point math omit path and use a SQLite SELECT or WITH query (sqrt, trig in radians, atan2(y,x), degrees, radians, pow). For CSV/TSV aggregation supply path and one SQLite SELECT or WITH query in expr against table data. Window functions and CTEs work. Canonical integer columns are INTEGER, others TEXT. Return small integer or identifier columns, ordered if needed. Use the resulting rows when writing the output. Alternatively use exact i128 formulas. Statements use ; return the last. name=expr binds at statement start. Compare == != < <= > >= (= inside expressions). Lists [a,b], 0-based indexing, + - * / % (truncate), pow(a,n) n=0..127, xor(a,b), if(c,t,f), range(n), len/sum/min/max(list), set(list,i,v). map(list,expr) binds x,i; fold(list,init,expr) binds acc,x,i. Nested calls rebind their iteration variables; let(name,value,body) captures an outer value. A JSON path uses formulas, e.g. sum(data.items) for an integer array field. Granted JSON/header CSV/TSV becomes data; row.field or row[key]. Numeric strings compare as integers.",
      "parameters": {
        "type":"object","additionalProperties":false,
        "properties":{"expr":{"type":"string","maxLength":4096},"path":{"type":"string"}},
        "required":["expr"]
      }
    }
  },
  {
    "type": "function",
    "function": {
      "name": "code_verify",
      "description": "Run all selected checks. Set complete:true when finished; passing ends model turns, failure allows repair. Independent review and protected delivery follow.",
      "parameters": {
        "type": "object",
        "additionalProperties": false,
        "properties": {
          "complete": { "type": "boolean", "default": false },
          "reason": {
            "type": "string",
            "maxLength": 512,
            "description": "Optional brief metadata explanation; has no effect on check execution."
          }
        }
      }
    }
  },
  {
    "type": "function",
    "function": {
      "name": "code_task",
      "description": "status/diff inspect. finish closes unverified. request_context/blocked close admission; describe what is missing in text. Other actions require text but ignore it.",
      "parameters": {
        "type": "object",
        "additionalProperties": false,
        "properties": {
          "action": {
            "type": "string",
            "enum": ["status", "diff", "finish", "request_context", "blocked"]
          },
          "text": {
            "type": "string",
            "minLength": 1,
            "maxLength": 4000
          }
        },
        "required": ["action", "text"]
      }
    }
  }
]"#;

    #[allow(unused_mut)]
    let mut schema = json::parse(SCHEMA_STR).expect("valid tool schema json");
    #[cfg(feature = "study-post-write-receipt")]
    if let JsonValue::Array(items) = &mut schema {
        for item in items {
            if let JsonValue::Object(fields) = item {
                if let Some((_, JsonValue::Object(function))) = fields.iter_mut().find(|(key, _)| key == "function") {
                    if let Some((_, JsonValue::String(description))) = function.iter_mut().find(|(key, _)| key == "description") {
                        *description = description.replace("replace/delete require a fresh code_read", "replace/delete require a fresh code_read or your own current write_verified receipt")
                            .replace("reread after writing.", "your own current write_verified receipt covers further edits until an external change.");
                    }
                }
            }
        }
    }
    #[cfg(feature = "study-atomic-edits")]
    crate::atomic_edits::advertise(&mut schema);
    schema
}

pub fn tool_schema_with_ui(browser: bool, computer: bool) -> JsonValue {
    let mut schema = tool_schema();
    let make_tool = |name: &str| -> JsonValue {
        let s = format!(
            r#"{{
  "type": "function",
  "function": {{
    "name": "{}",
    "description": "UI automation tool. Observe needs only 3 arguments (action, host, surface). Act needs revision and ref from the fresh observed snapshot. destination is the authorized expected destination AFTER the action, not necessarily the currently observed URL. For a navigating browser click use the approved target URL stated in the task; for set_value or a non-navigating action use the unchanged destination. Value is only used for set_value. Only UI_VERIFIED proves the required postcondition; a click alone is not success.",
    "parameters": {{
      "type": "object",
      "additionalProperties": false,
      "properties": {{
        "action": {{
          "type": "string",
          "enum": ["observe", "click", "set_value"]
        }},
        "host": {{ "type": "string" }},
        "surface": {{ "type": "string" }},
        "ref": {{ "type": "string" }},
        "destination": {{ "type": "string" }},
        "value": {{ "type": "string" }},
        "revision": {{
          "type": "integer",
          "minimum": 1
        }}
      }},
      "required": ["action", "host", "surface"]
    }}
  }}
}}"#,
            name
        );
        json::parse(&s).expect("valid ui tool schema json")
    };
    if let JsonValue::Array(ref mut arr) = schema {
        if browser {
            arr.push(make_tool("code_browser"));
        }
        if computer {
            arr.push(make_tool("code_computer"));
        }
    }
    schema
}

pub fn run(
    client: &Client,
    messages: &JsonValue,
    tools: &mut Tools,
    deadline: impl Into<Deadline>,
    cancel: &AtomicBool,
) -> Outcome {
    run_with_tool_limit(client, messages, tools, deadline, cancel, usize::MAX)
}

pub fn run_with_tool_limit(
    client: &Client,
    messages: &JsonValue,
    tools: &mut Tools,
    deadline: impl Into<Deadline>,
    cancel: &AtomicBool,
    max_tool_calls: usize,
) -> Outcome {
    let deadline: Deadline = deadline.into();
    let effective_deadline = deadline.min(tools.deadline());
    tools.set_request_deadline(deadline);

    if cancel.load(Ordering::Relaxed) {
        return Outcome { rejected_tool_turn: None,
            content: None,
            reasoning_content: None,
            finish_reason: None,
            usage: None,
            tool_calls: Vec::new(),
            tool_results: Vec::new(),
            error: Some("CANCELLED".to_string()),
        };
    }

    if Instant::now() >= effective_deadline {
        return Outcome { rejected_tool_turn: None,
            content: None,
            reasoning_content: None,
            finish_reason: None,
            usage: None,
            tool_calls: Vec::new(),
            tool_results: Vec::new(),
            error: Some("DEADLINE_EXCEEDED".to_string()),
        };
    }

    if tools.is_terminal() {
        return Outcome { rejected_tool_turn: None,
            content: None,
            reasoning_content: None,
            finish_reason: None,
            usage: None,
            tool_calls: Vec::new(),
            tool_results: Vec::new(),
            error: Some("SESSION_TERMINAL".to_string()),
        };
    }

    let browser_enabled = tools.ui_enabled(crate::ui_guard::UiKind::Browser);
    let computer_enabled = tools.ui_enabled(crate::ui_guard::UiKind::Computer);
    let tools_arg = constrain_code_run_command_ids(
        tool_schema_with_ui(browser_enabled, computer_enabled),
        &tools.prepared().authority().draft.commands,
    );
    let mut tools_arg = tools_arg;
    crate::search_read::advertise(&mut tools_arg);
    if tools.prepared().authority().draft.write_scope.iter().any(|p| p.ends_with(".gltf")) {
        advertise_edit_actions(&mut tools_arg, &["gltf_track"], "");
    }
    if tools.prepared().authority().draft.write_scope.iter().any(|p| p.ends_with(".zip") || p.rsplit('/').next() == Some("SHA256SUMS")) {
        advertise_edit_actions(&mut tools_arg, &["zip", "sha256sums"], crate::archive_edit::FORM);
    }
    if crate::model_interface::duplicate_run(&tools.prepared().authority().draft, tools.prepared().policy()) {
        if let JsonValue::Array(items) = &mut tools_arg {
            items.retain(|tool| tool.get("function").and_then(|f| f.get("name")).and_then(JsonValue::as_str) != Some("code_run"));
        }
    }
    let draft = &tools.prepared().authority().draft;
    let mut protected_documents = draft.write_scope.clone();
    protected_documents.extend(draft.requirements.iter().map(|requirement| requirement.source.clone()));
    let policy = client.economy();
    let mut wire_messages = if policy.history_keep_turns.is_some() || !policy.documents.is_empty() {
        policy.project(messages, &protected_documents)
    } else {
        messages.clone()
    };
    if client.economy().lazy_tools {
        tools_arg = crate::model_economy::tools(&tools_arg, messages);
    } else {
        crate::tool_prefix::eager(&mut tools_arg);
    }
    crate::model_wire::render_in_place(&mut wire_messages);
    crate::model_names::rename_messages(&mut wire_messages);
    let wire_tools = crate::model_names::tools(&tools_arg);
    let mut rejected = None;
    let model_started = std::time::Instant::now();
    let reply = client.complete_with_rejected_json(&wire_messages, &wire_tools, messages, effective_deadline, cancel, &mut rejected);
    if crate::telemetry::enabled() {
        let (status, usage) = match &reply {
            Ok(turn) => ("received", turn.usage.as_ref()),
            Err(_) if rejected.is_some() => ("rejected", rejected.as_ref().map(|record| &record.usage)),
            Err(_) => ("error", None),
        };
        crate::telemetry::emit("model_response", &[
            ("status", JsonValue::String(status.into())),
            ("elapsed_ms", crate::telemetry::elapsed(model_started.elapsed())),
            ("usage", crate::telemetry::usage(usage)),
        ]);
    }
    let mut turn = match reply {
        Ok(t) => t,
        Err(err) => {
            if let Some(record) = rejected {
                let error = if record.call_count() > max_tool_calls { "TOOL_BUDGET_EXCEEDED".to_string() } else { err };
                return Outcome {
                    content: record.assistant.get("content").and_then(JsonValue::as_str).map(str::to_string),
                    reasoning_content: record.assistant.get("reasoning_content").and_then(JsonValue::as_str).map(str::to_string),
                    finish_reason: Some("tool_calls".into()), usage: Some(record.usage.clone()),
                    tool_calls: Vec::new(), tool_results: Vec::new(),
                    error: Some(error), rejected_tool_turn: Some(record),
                };
            }
            return Outcome { rejected_tool_turn: None,
                content: None, reasoning_content: None, finish_reason: None, usage: None,
                tool_calls: Vec::new(), tool_results: Vec::new(), error: Some(err),
            };
        }
    };

    if cancel.load(Ordering::Relaxed) {
        return Outcome { rejected_tool_turn: None,
            content: Some(turn.content), reasoning_content: turn.reasoning_content,
            finish_reason: Some(turn.finish_reason),
            usage: turn.usage,
            tool_calls: Vec::new(),
            tool_results: Vec::new(),
            error: Some("CANCELLED".to_string()),
        };
    }

    if Instant::now() >= effective_deadline {
        return Outcome { rejected_tool_turn: None,
            content: Some(turn.content), reasoning_content: turn.reasoning_content,
            finish_reason: Some(turn.finish_reason),
            usage: turn.usage,
            tool_calls: Vec::new(),
            tool_results: Vec::new(),
            error: Some("DEADLINE_EXCEEDED".to_string()),
        };
    }

    if matches!(turn.finish_reason.as_str(), "content_filter" | "refusal") {
        let error = if turn.finish_reason == "refusal" { "MODEL_REFUSAL" } else { "CONTENT_FILTER" };
        return Outcome { rejected_tool_turn: None, content: None, reasoning_content: None,
            finish_reason: Some(turn.finish_reason), usage: turn.usage, tool_calls: Vec::new(),
            tool_results: Vec::new(), error: Some(error.into()),
        };
    }

    if turn.finish_reason == "length" {
        return Outcome { rejected_tool_turn: None,
            content: Some(turn.content),
            reasoning_content: turn.reasoning_content,
            finish_reason: Some(turn.finish_reason),
            usage: turn.usage,
            tool_calls: Vec::new(),
            tool_results: Vec::new(),
            error: Some("OUTPUT_LIMIT".to_string()),
        };
    }

    if crate::model_names::restore(&mut turn, &wire_tools).is_err() {
        return Outcome { rejected_tool_turn: None,
            content: Some(turn.content), reasoning_content: turn.reasoning_content,
            finish_reason: Some(turn.finish_reason),
            usage: turn.usage,
            tool_calls: Vec::new(),
            tool_results: Vec::new(),
            error: Some("INVALID_TURN".to_string()),
        };
    }

    if let Err(e) = turn_gate::validate(&turn) {
        return Outcome { rejected_tool_turn: None,
            content: Some(turn.content), reasoning_content: turn.reasoning_content,
            finish_reason: Some(turn.finish_reason),
            usage: turn.usage,
            tool_calls: Vec::new(),
            tool_results: Vec::new(),
            error: Some(e.to_string()),
        };
    }

    if turn.tool_calls.len() > max_tool_calls {
        return Outcome { rejected_tool_turn: None,
            content: Some(turn.content), reasoning_content: turn.reasoning_content,
            finish_reason: Some(turn.finish_reason),
            usage: turn.usage,
            tool_calls: Vec::new(),
            tool_results: Vec::new(),
            error: Some("TOOL_BUDGET_EXCEEDED".to_string()),
        };
    }

    if turn.tool_calls.is_empty() {
        return Outcome { rejected_tool_turn: None,
            content: Some(turn.content), reasoning_content: turn.reasoning_content,
            finish_reason: Some(turn.finish_reason),
            usage: turn.usage,
            tool_calls: Vec::new(),
            tool_results: Vec::new(),
            error: None,
        };
    }

    match turn_gate::dispatch(&turn, tools, cancel) {
        Ok(mut results) => {
            if let Err(e) = crate::search_read::extend(&mut turn, &mut results, tools, cancel, max_tool_calls) {
                return Outcome { rejected_tool_turn: None, content: Some(turn.content), reasoning_content: turn.reasoning_content, finish_reason: Some(turn.finish_reason), usage: turn.usage, tool_calls: Vec::new(), tool_results: Vec::new(), error: Some(e.into()) };
            }
            for (call, result) in turn.tool_calls.iter().zip(&results) {
                crate::telemetry::tool(call, result);
            }
            let error = turn.tool_calls.iter().zip(&results)
                .find_map(|(call, result)| check_failure(&call.name, result))
                .map(|code| if cancel.load(Ordering::Acquire) { "CANCELLED" } else { code }.to_owned());
            Outcome { rejected_tool_turn: None,
            content: Some(turn.content), reasoning_content: turn.reasoning_content,
            finish_reason: Some(turn.finish_reason),
            usage: turn.usage,
            tool_calls: turn.tool_calls,
            tool_results: results,
            error,
        }},
        Err(e) => Outcome { rejected_tool_turn: None,
            content: Some(turn.content), reasoning_content: turn.reasoning_content,
            finish_reason: Some(turn.finish_reason),
            usage: turn.usage,
            tool_calls: Vec::new(),
            tool_results: Vec::new(),
            error: Some(e.to_string()),
        },
    }
}

#[cfg(test)]
mod check_failure_tests {
    use super::*;

    #[test]
    fn only_a_confirmed_missing_acceptance_executable_ends_the_turn() {
        let code = crate::checks::CHECK_EXECUTABLE_MISSING;
        let result = crate::tool_protocol::error_response(Some("verify"), code);
        let call = crate::stream_turn::ToolCall {
            index: 0, id: "verify".into(), name: "code_verify".into(),
            arguments: json::parse(r#"{"checks":["acceptance"]}"#).unwrap(),
        };
        assert!(crate::model_tool_result::validate(&call, &result, &["acceptance".into()], 192_000).is_ok());
        assert_eq!(check_failure(&call.name, &result), Some(code));
        assert_eq!(check_failure("code_run", &result), None);
        let failed_test = json::parse(r#"{"ok":true,"passed":false,"exit_code":127}"#).unwrap();
        assert_eq!(check_failure(&call.name, &failed_test), None);
    }
}
