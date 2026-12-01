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
      "description": "Read file contents. Paths must be project-relative (e.g. src/file.py); use exact granted or code_search-returned paths, never prepend /workspace, and do not use absolute paths or .. traversal. If context is ungranted or missing, use code_task request_context rather than guessing. Results are bounded to 12000 Unicode characters. If truncated, copy next verbatim to cursor with the same path to continue, without start/end; do not reread the beginning. Cursor is bound to the unchanged file; STALE_READ requires a fresh read. start/end are one-based lines. Runtime checks end>=start/selected paths/view bounds.",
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
      "description": "Search in files. query string required minLength1 maxLength4000; path string optional defaults dot ('.') and returns project-relative paths. Paths must be project-relative (e.g. src/file.py); use exact granted or search-returned paths, never prepend /workspace, and do not use absolute paths or .. traversal. If context is ungranted or missing, use code_task request_context rather than guessing.",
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
      "description": "Edit a granted project-relative path. replace substitutes exactly one occurrence of old with new and preserves all bytes outside old: new is the replacement substring, not necessarily a whole file. replace/delete require a fresh code_read; old must be nonempty and unique for replace. create requires a missing granted writable path and ignores old; delete requires new to be empty and ignores old. No absolute paths, .. traversal or /workspace prefix; request_context for missing grants. Runtime enforces scope, freshness, uniqueness and the 4 MiB limit.",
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
          "new": { "type": "string" }
        },
        "required": ["path", "action", "old", "new"]
      }
    }
  },
  {
    "type": "function",
    "function": {
      "name": "code_write",
      "description": "Write the complete content of a granted project-relative file. Create a missing granted file or replace an existing file after a fresh code_read. Existing-file writes consume the read freshness; reread before another write or edit. Runtime enforces exact writable paths, current hash, atomic mutation, backups and the 4 MiB resulting-file limit. Large files must be built incrementally across multiple writes or edits because each call transports far less than that. No parent directory creation, absolute paths, traversal or extra permissions. Empty content cannot erase an existing nonempty file: supply the complete replacement, or use an explicit code_change replace/delete for intentional removal. Empty new files remain allowed.",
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
      "description": "Evaluate exact signed integers (128-bit). expr: optional name=expr; bindings then a final integer or integer list. Lists [a,b], 0-based indexing, + - * / % (division truncates), comparisons, if(test,yes,no), range(n), len/sum/min/max(list), set(list,index,value), map(list,expr) with x,i, fold(list,initial,expr) with acc,x,i. Optional granted JSON or header CSV/TSV file becomes data; access row.field or row[key]. Integer strings compare numerically.",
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
      "description": "Run ALL selected checks. {} or optional reason metadata; id/all invalid. Set complete:true only when the whole task is done: if every selected check passes, conclude without another model turn. Failed checks keep the loop open. This does not skip independent review or protected delivery.",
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
      "description": "Manage task state. Describe text required by handoff request_context/blocked, ignored for status/diff/finish; common schema deliberately requires benign text for all actions to avoid advertising a handoff lacking required text. finish closes admission unverified, does NOT package/verify. request_context/blocked close admission. All constraints runtime enforced, no immediate in-flight cancellation claim.",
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
                            .replace("after a fresh code_read. Existing-file writes consume the read freshness; reread before another write or edit.", "after a fresh code_read or your own current write_verified receipt. Your own verified writes preserve freshness for the next edit; external changes require rereading.");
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

    if turn.finish_reason == "content_filter" {
        return Outcome { rejected_tool_turn: None, content: None, reasoning_content: None,
            finish_reason: Some(turn.finish_reason), usage: turn.usage, tool_calls: Vec::new(),
            tool_results: Vec::new(), error: Some("CONTENT_FILTER".into()),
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
