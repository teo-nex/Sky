use crate::provider::ModelGateway;
use crate::store::{cancel_run, load_receipt};
use crate::types::{
    Contract, DEFAULT_CHECK_TIMEOUT_MS, DEFAULT_MAX_CONTEXT_BYTES, DEFAULT_MAX_OUTPUT_TOKENS,
    DEFAULT_MAX_TURNS, ProviderConfig, SKY_TURBO_VERSION,
};
use crate::worker::{execute_delegation, execute_delegation_batch, now_ns};
use crate::workspace::apply_verified_receipt;
use serde_json::{Value, json};
use std::path::Path;

fn json_rpc_result(id: &Value, result: Value) -> String {
    json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string()
}

fn json_rpc_error(id: &Value, code: i64, message: &str) -> String {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}).to_string()
}

fn mcp_tool_text(text: String, is_error: bool) -> Value {
    json!({
        "content": [{"type": "text", "text": text}],
        "isError": is_error
    })
}

fn str_array(args: &Value, key: &str) -> Vec<String> {
    args.get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn parse_delegate_contract(args: &Value) -> Contract {
    Contract {
        project: args
            .get("project")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        request_id: args
            .get("request_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        task: args
            .get("task")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        read_paths: str_array(args, "read"),
        check_inputs: str_array(args, "check_inputs"),
        write_paths: str_array(args, "write"),
        create_paths: str_array(args, "create"),
        checks: str_array(args, "checks"),
        return_file: args
            .get("return_file")
            .and_then(Value::as_str)
            .map(ToString::to_string),
        max_turns: args
            .get("max_turns")
            .and_then(Value::as_u64)
            .map(|n| n as usize)
            .unwrap_or(DEFAULT_MAX_TURNS),
        max_context_bytes: args
            .get("max_context_bytes")
            .and_then(Value::as_u64)
            .map(|n| n as usize)
            .unwrap_or(DEFAULT_MAX_CONTEXT_BYTES),
        max_output_tokens: args
            .get("max_output_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(DEFAULT_MAX_OUTPUT_TOKENS),
        check_timeout_ms: args
            .get("check_timeout_ms")
            .and_then(Value::as_u64)
            .unwrap_or(DEFAULT_CHECK_TIMEOUT_MS),
        turbo_mode: args
            .get("turbo_mode")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        enable_cache: args
            .get("enable_cache")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        enable_sandbox: args
            .get("enable_sandbox")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        auto_context: args
            .get("auto_context")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        scope_dir: args
            .get("scope_dir")
            .and_then(Value::as_str)
            .map(ToString::to_string),
        query: args
            .get("query")
            .and_then(Value::as_str)
            .map(ToString::to_string),
        auto_checks: args
            .get("auto_checks")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    }
}

fn tools_list() -> Value {
    json!({
        "tools": [
            {
                "name": "sky_delegate",
                "description": "Delegate a bounded task to a scoped Sky-Turbo worker and return a verified candidate receipt.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "project": {"type": "string"},
                        "request_id": {"type": "string"},
                        "task": {"type": "string"},
                        "read": {"type": "array", "items": {"type": "string"}},
                        "check_inputs": {"type": "array", "items": {"type": "string"}},
                        "write": {"type": "array", "items": {"type": "string"}},
                        "create": {"type": "array", "items": {"type": "string"}},
                        "checks": {"type": "array", "items": {"type": "string"}},
                        "return_file": {"type": "string"},
                        "scope_dir": {"type": "string", "description": "Zero-search scope directory (e.g. '.' or 'src') to auto-resolve write/read/test files locally with 0 parent search turns"},
                        "query": {"type": "string", "description": "Optional symbol or keyword for zero-search scope resolution"},
                        "auto_checks": {"type": "boolean", "description": "Auto-detect project test command (unittest/pytest/cargo/go/npm)"},
                        "auto_context": {"type": "boolean", "description": "Auto-include 1-hop imported files as read context"}
                    },
                    "required": ["project", "request_id", "task"]
                }
            },
            {
                "name": "sky_delegate_batch",
                "description": "Execute 1..=8 non-overlapping bounded tasks in parallel and return all verified receipts + inline unified diffs in one turn.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "tasks": {"type": "array", "items": {"type": "object"}}
                    },
                    "required": ["tasks"]
                }
            },
            {
                "name": "sky_apply",
                "description": "Apply a verified SUCCEEDED candidate back to the source project using its apply_token (0 extra read turns after reviewing inline unified_diff).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "project": {"type": "string"},
                        "request_id": {"type": "string"},
                        "apply_token": {"type": "string"}
                    },
                    "required": ["project", "request_id", "apply_token"]
                }
            },
            {
                "name": "sky_result",
                "description": "Retrieve the persisted receipt for a delegated request after disconnect.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "project": {"type": "string"},
                        "request_id": {"type": "string"}
                    },
                    "required": ["project", "request_id"]
                }
            },
            {
                "name": "sky_status",
                "description": "Check current run state and token usage for a delegated request.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "project": {"type": "string"},
                        "request_id": {"type": "string"}
                    },
                    "required": ["project", "request_id"]
                }
            },
            {
                "name": "sky_cancel",
                "description": "Request cancellation of a running delegated task.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "project": {"type": "string"},
                        "request_id": {"type": "string"}
                    },
                    "required": ["project", "request_id"]
                }
            },
            {
                "name": "sky_policy",
                "description": "Report active Sky-Turbo runtime policy and capabilities.",
                "inputSchema": {"type": "object", "properties": {}}
            }
        ]
    })
}

pub fn handle_mcp_line<G: ModelGateway + Sync>(
    line: &str,
    provider: &ProviderConfig,
    runs_root: &Path,
    db_path: &Path,
    gateway: &G,
) -> Option<String> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let root: Value = match serde_json::from_str(trimmed) {
        Ok(v) => v,
        Err(e) => {
            return Some(json_rpc_error(
                &Value::Null,
                -32700,
                &format!("parse error: {e}"),
            ));
        }
    };
    let id = root.get("id")?;
    let method = root.get("method").and_then(Value::as_str).unwrap_or("");

    match method {
        "initialize" => Some(json_rpc_result(
            id,
            json!({
                "protocolVersion": "2024-11-05",
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "sky-turbo", "version": SKY_TURBO_VERSION}
            }),
        )),
        "ping" => Some(json_rpc_result(id, json!({}))),
        "tools/list" => Some(json_rpc_result(id, tools_list())),
        "tools/call" => {
            let Some(params) = root.get("params") else {
                return Some(json_rpc_error(id, -32602, "missing params"));
            };
            let tool_name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let Some(args) = params.get("arguments") else {
                return Some(json_rpc_error(id, -32602, "missing arguments"));
            };

            match tool_name {
                "sky_delegate" | "sky_run" => {
                    let contract = parse_delegate_contract(args);
                    let reply = match execute_delegation(&contract, provider, runs_root, db_path, gateway) {
                        Ok(rec) => {
                            let is_err = rec.state != "SUCCEEDED";
                            mcp_tool_text(serde_json::to_string(&rec).unwrap_or_default(), is_err)
                        }
                        Err(e) => mcp_tool_text(
                            json!({"error": e.code(), "message": e.to_string()}).to_string(),
                            true,
                        ),
                    };
                    Some(json_rpc_result(id, reply))
                }
                "sky_delegate_batch" => {
                    let tasks = args
                        .get("tasks")
                        .and_then(Value::as_array)
                        .map(|arr| arr.iter().map(parse_delegate_contract).collect::<Vec<_>>())
                        .unwrap_or_default();
                    let reply = match execute_delegation_batch(
                        &tasks, provider, runs_root, db_path, gateway,
                    ) {
                        Ok(recs) => {
                            let any_err = recs.iter().any(|r| r.state != "SUCCEEDED");
                            mcp_tool_text(serde_json::to_string(&recs).unwrap_or_default(), any_err)
                        }
                        Err(e) => mcp_tool_text(
                            json!({"error": e.code(), "message": e.to_string()}).to_string(),
                            true,
                        ),
                    };
                    Some(json_rpc_result(id, reply))
                }
                "sky_apply" => {
                    let project = args.get("project").and_then(Value::as_str).unwrap_or("");
                    let req_id = args.get("request_id").and_then(Value::as_str).unwrap_or("");
                    let token = args.get("apply_token").and_then(Value::as_str).unwrap_or("");
                    let reply = match load_receipt(db_path, project, req_id) {
                        Ok(Some(rec)) => match apply_verified_receipt(&rec, token) {
                            Ok(applied) => mcp_tool_text(
                                json!({"ok": true, "request_id": req_id, "applied_files": applied}).to_string(),
                                false,
                            ),
                            Err(e) => mcp_tool_text(
                                json!({"error": e.code(), "message": e.to_string()}).to_string(),
                                true,
                            ),
                        },
                        Ok(None) => mcp_tool_text(
                            json!({"error": "NOT_FOUND", "message": format!("no receipt for {req_id}")}).to_string(),
                            true,
                        ),
                        Err(e) => mcp_tool_text(
                            json!({"error": e.code(), "message": e.to_string()}).to_string(),
                            true,
                        ),
                    };
                    Some(json_rpc_result(id, reply))
                }
                "sky_result" => {
                    let project = args.get("project").and_then(Value::as_str).unwrap_or("");
                    let req_id = args.get("request_id").and_then(Value::as_str).unwrap_or("");
                    let reply = match load_receipt(db_path, project, req_id) {
                        Ok(Some(rec)) => {
                            mcp_tool_text(serde_json::to_string(&rec).unwrap_or_default(), false)
                        }
                        Ok(None) => mcp_tool_text(
                            json!({"error": "NOT_FOUND", "message": format!("no receipt for {req_id}")}).to_string(),
                            true,
                        ),
                        Err(e) => mcp_tool_text(
                            json!({"error": e.code(), "message": e.to_string()}).to_string(),
                            true,
                        ),
                    };
                    Some(json_rpc_result(id, reply))
                }
                "sky_status" => {
                    let project = args.get("project").and_then(Value::as_str).unwrap_or("");
                    let req_id = args.get("request_id").and_then(Value::as_str).unwrap_or("");
                    let reply = match load_receipt(db_path, project, req_id) {
                        Ok(Some(rec)) => mcp_tool_text(
                            json!({
                                "request_id": rec.request_id,
                                "state": rec.state,
                                "turns": rec.usage.turns,
                                "input_tokens": rec.usage.input_tokens,
                                "output_tokens": rec.usage.output_tokens,
                                "cache_hit": rec.usage.cache_hit
                            })
                            .to_string(),
                            false,
                        ),
                        Ok(None) => mcp_tool_text(
                            json!({"error": "NOT_FOUND", "message": format!("no receipt for {req_id}")}).to_string(),
                            true,
                        ),
                        Err(e) => mcp_tool_text(
                            json!({"error": e.code(), "message": e.to_string()}).to_string(),
                            true,
                        ),
                    };
                    Some(json_rpc_result(id, reply))
                }
                "sky_cancel" => {
                    let project = args.get("project").and_then(Value::as_str).unwrap_or("");
                    let req_id = args.get("request_id").and_then(Value::as_str).unwrap_or("");
                    let reply = match cancel_run(db_path, project, req_id, now_ns()) {
                        Ok(cancelled) => mcp_tool_text(
                            json!({"request_id": req_id, "cancelled": cancelled}).to_string(),
                            false,
                        ),
                        Err(e) => mcp_tool_text(
                            json!({"error": e.code(), "message": e.to_string()}).to_string(),
                            true,
                        ),
                    };
                    Some(json_rpc_result(id, reply))
                }
                "sky_policy" => Some(json_rpc_result(
                    id,
                    mcp_tool_text(
                        json!({
                            "schema": 2,
                            "engine": if cfg!(target_os = "macos") { "native_macos" } else { "host" },
                            "provider": provider.kind,
                            "model": provider.model,
                            "turbo_mode": true,
                            "compute_tool": "python3-sandboxed",
                            "cache": "blake3-sqlite-wal"
                        })
                        .to_string(),
                        false,
                    ),
                )),
                _ => Some(json_rpc_error(id, -32601, &format!("unknown tool '{tool_name}'"))),
            }
        }
        _ => Some(json_rpc_error(
            id,
            -32601,
            &format!("method not found: {method}"),
        )),
    }
}
