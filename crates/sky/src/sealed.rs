// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::contract::{check_file_parent_conflicts, validate_filesystem, validate_path_syntax, Contract};
use crate::json::{parse_control as parse, JsonValue};

pub const MAX_ID_LEN: usize = 48;
pub const MAX_GOAL_CHARS: usize = 4000;
pub const MAX_CONTEXT_SUMMARY_CHARS: usize = 12000;
pub const MAX_REQUIREMENT_TEXT_CHARS: usize = 1000;
pub const MAX_ARGV_CHARS: usize = 8000;
pub const DEFAULT_TURNS_BUDGET: u64 = 32;
pub const MAX_TURNS_BUDGET: u64 = 40;
pub const DEFAULT_TOOL_CALLS_BUDGET: u64 = 96;
pub const MAX_TOOL_CALLS_BUDGET: u64 = 256;
pub const DEFAULT_SECONDS_BUDGET: u64 = 600;
pub const MAX_SECONDS_BUDGET: u64 = 1800;
pub const DEFAULT_CONTEXT_BUDGET: u64 = 192_000;
pub const MAX_CONTEXT_BUDGET: u64 = 512_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BudgetPreset {
    #[default]
    Standard,
    ThreeD,
}

impl BudgetPreset {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "standard" => Ok(Self::Standard),
            "3d" => Ok(Self::ThreeD),
            other => Err(format!(
                "Unknown budget preset '{other}'; expected 'standard' or '3d'"
            )),
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::ThreeD => "3d",
        }
    }

    pub fn is_elevated(&self) -> bool {
        matches!(self, Self::ThreeD)
    }

    pub fn default_context_bytes(&self) -> u64 {
        match self {
            Self::Standard => DEFAULT_CONTEXT_BUDGET,
            Self::ThreeD => 384_000,
        }
    }

    pub fn budgets(&self, context_override: Option<u64>) -> Budgets {
        match self {
            Self::Standard => Budgets {
                model_calls: DEFAULT_TURNS_BUDGET,
                tool_calls: DEFAULT_TOOL_CALLS_BUDGET,
                seconds: DEFAULT_SECONDS_BUDGET,
                context_chars: context_override.unwrap_or(DEFAULT_CONTEXT_BUDGET),
            },
            Self::ThreeD => Budgets {
                model_calls: MAX_TURNS_BUDGET,
                tool_calls: 192,
                seconds: 900,
                context_chars: context_override.unwrap_or(384_000),
            },
        }
    }

    pub fn notice(&self, effective: &Budgets) -> Option<String> {
        match self {
            Self::Standard => None,
            Self::ThreeD => Some(format!(
                "Budget preset '3d' raised worker limits above standard ({} turns, {} tool calls, {} context bytes, {}s).",
                effective.model_calls,
                effective.tool_calls,
                effective.context_chars,
                effective.seconds,
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Budgets {
    pub model_calls: u64,
    pub tool_calls: u64,
    pub seconds: u64,
    pub context_chars: u64,
}

impl Budgets {
    pub fn to_json_value(&self) -> JsonValue {
        let mc = if self.model_calls == 0 {
            JsonValue::Null
        } else {
            JsonValue::Number(self.model_calls.to_string())
        };
        let tc = if self.tool_calls == u64::MAX {
            JsonValue::Null
        } else {
            JsonValue::Number(self.tool_calls.to_string())
        };
        let sec = if self.seconds == 0 {
            JsonValue::Null
        } else {
            JsonValue::Number(self.seconds.to_string())
        };
        let ctx = JsonValue::Number(self.context_chars.to_string());
        JsonValue::Object(vec![
            ("model_calls".to_string(), mc),
            ("tool_calls".to_string(), tc),
            ("seconds".to_string(), sec),
            ("context_chars".to_string(), ctx),
        ])
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftContext {
    pub summary: String,
}

impl DraftContext {
    pub fn to_json_value(&self) -> JsonValue {
        JsonValue::Object(vec![("summary".to_string(), JsonValue::String(self.summary.clone()))])
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Requirement {
    pub text: String,
    pub source: String,
    pub checks: Vec<String>,
}

impl Requirement {
    pub fn to_json_value(&self) -> JsonValue {
        JsonValue::Object(vec![
            ("text".to_string(), JsonValue::String(self.text.clone())),
            ("source".to_string(), JsonValue::String(self.source.clone())),
            (
                "checks".to_string(),
                JsonValue::Array(self.checks.iter().map(|c| JsonValue::String(c.clone())).collect()),
            ),
        ])
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Draft {
    pub schema_version: i64,
    pub task_id: String,
    pub goal: String,
    pub inputs: Vec<String>,
    pub write_scope: Vec<String>,
    pub checks: Vec<String>,
    pub commands: Vec<String>,
    pub context: DraftContext,
    pub requirements: Vec<Requirement>,
    pub budgets: Budgets,
    pub raw_json: JsonValue,
}

impl Draft {
    pub fn to_json_value(&self) -> JsonValue {
        JsonValue::Object(vec![
            ("schema_version".to_string(), JsonValue::Number(self.schema_version.to_string())),
            ("task_id".to_string(), JsonValue::String(self.task_id.clone())),
            ("goal".to_string(), JsonValue::String(self.goal.clone())),
            (
                "inputs".to_string(),
                JsonValue::Array(self.inputs.iter().map(|s| JsonValue::String(s.clone())).collect()),
            ),
            (
                "scope".to_string(),
                JsonValue::Object(vec![(
                    "write".to_string(),
                    JsonValue::Array(self.write_scope.iter().map(|s| JsonValue::String(s.clone())).collect()),
                )]),
            ),
            (
                "checks".to_string(),
                JsonValue::Array(self.checks.iter().map(|s| JsonValue::String(s.clone())).collect()),
            ),
            (
                "commands".to_string(),
                JsonValue::Array(self.commands.iter().map(|s| JsonValue::String(s.clone())).collect()),
            ),
            ("context".to_string(), self.context.to_json_value()),
            (
                "requirements".to_string(),
                JsonValue::Array(self.requirements.iter().map(|r| r.to_json_value()).collect()),
            ),
            ("budgets".to_string(), self.budgets.to_json_value()),
        ])
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyRow {
    pub id: String,
    pub argv: Vec<String>,
    pub cwd: String,
    pub timeout: u64,
}

impl PolicyRow {
    pub fn to_json_value(&self) -> JsonValue {
        JsonValue::Object(vec![
            ("id".to_string(), JsonValue::String(self.id.clone())),
            (
                "argv".to_string(),
                JsonValue::Array(self.argv.iter().map(|s| JsonValue::String(s.clone())).collect()),
            ),
            ("cwd".to_string(), JsonValue::String(self.cwd.clone())),
            ("timeout".to_string(), JsonValue::Number(self.timeout.to_string())),
        ])
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Policy {
    pub read: Vec<String>,
    pub write: Vec<String>,
    pub checks: Vec<PolicyRow>,
    pub commands: Vec<PolicyRow>,
    pub budgets: Budgets,
    pub raw_json: JsonValue,
}

impl Policy {
    pub fn to_json_value(&self) -> JsonValue {
        JsonValue::Object(vec![
            (
                "read".to_string(),
                JsonValue::Array(self.read.iter().map(|s| JsonValue::String(s.clone())).collect()),
            ),
            (
                "write".to_string(),
                JsonValue::Array(self.write.iter().map(|s| JsonValue::String(s.clone())).collect()),
            ),
            (
                "checks".to_string(),
                JsonValue::Array(self.checks.iter().map(|r| r.to_json_value()).collect()),
            ),
            (
                "commands".to_string(),
                JsonValue::Array(self.commands.iter().map(|r| r.to_json_value()).collect()),
            ),
            ("budgets".to_string(), self.budgets.to_json_value()),
        ])
    }
}

pub fn validate_id_syntax(id: &str) -> Result<(), String> {
    if id.is_empty() || id.len() > MAX_ID_LEN {
        return Err(format!(
            "ID length must be between 1 and {} characters, got {}",
            MAX_ID_LEN,
            id.len()
        ));
    }
    let first = id.chars().next().unwrap();
    if !first.is_ascii_alphanumeric() {
        return Err(format!(
            "first character of ID '{}' must be ASCII alphanumeric",
            id
        ));
    }
    for c in id.chars() {
        if !c.is_ascii_alphanumeric() && c != '_' && c != '-' {
            return Err(format!("invalid character '{}' in ID '{}'", c, id));
        }
    }
    Ok(())
}

fn parse_positive_int_lexeme(val: &JsonValue, field: &str, max: u64) -> Result<u64, String> {
    let lex = val
        .as_integer_lexeme()
        .ok_or_else(|| format!("'{}' must be a positive integer lexeme", field))?;
    let n = lex
        .parse::<u64>()
        .map_err(|_| format!("'{}' is not a valid positive integer", field))?;
    if n == 0 {
        return Err(format!("'{}' must be positive (got 0)", field));
    }
    if n > max {
        return Err(format!("'{}' exceeds maximum allowed limit of {}", field, max));
    }
    Ok(n)
}

pub fn parse_budgets(val: &JsonValue) -> Result<Budgets, String> {
    let obj = val
        .as_object()
        .ok_or_else(|| "'budgets' must be a JSON object".to_string())?;

    let allowed = ["model_calls", "tool_calls", "seconds", "context_chars"];
    for (k, _) in obj {
        if !allowed.contains(&k.as_str()) {
            return Err(format!("unknown key in 'budgets': '{}'", k));
        }
    }

    let mc_val = val
        .get("model_calls")
        .ok_or_else(|| "missing 'model_calls' in 'budgets'".to_string())?;
    let tc_val = val
        .get("tool_calls")
        .ok_or_else(|| "missing 'tool_calls' in 'budgets'".to_string())?;
    let sec_val = val
        .get("seconds")
        .ok_or_else(|| "missing 'seconds' in 'budgets'".to_string())?;
    let ctx_val = val
        .get("context_chars")
        .ok_or_else(|| "missing 'context_chars' in 'budgets'".to_string())?;

    let model_calls = if matches!(mc_val, crate::json::JsonValue::Null) {
        0
    } else {
        parse_positive_int_lexeme(mc_val, "budgets.model_calls", 40)?
    };
    let tool_calls = if matches!(tc_val, crate::json::JsonValue::Null) {
        u64::MAX
    } else {
        parse_positive_int_lexeme(tc_val, "budgets.tool_calls", 256)?
    };
    let seconds = if matches!(sec_val, crate::json::JsonValue::Null) {
        0
    } else {
        parse_positive_int_lexeme(sec_val, "budgets.seconds", 1800)?
    };
    let context_chars = parse_positive_int_lexeme(ctx_val, "budgets.context_chars", MAX_CONTEXT_BUDGET)?;

    Ok(Budgets {
        model_calls,
        tool_calls,
        seconds,
        context_chars,
    })
}

pub fn parse_draft(json_str: &str) -> Result<Draft, String> {
    let raw = parse(json_str)?;
    let obj = raw
        .as_object()
        .ok_or_else(|| "draft root must be a JSON object".to_string())?;

    let allowed_keys = [
        "schema_version",
        "task_id",
        "goal",
        "inputs",
        "scope",
        "checks",
        "commands",
        "context",
        "requirements",
        "budgets",
    ];

    for (k, _) in obj {
        if !allowed_keys.contains(&k.as_str()) {
            return Err(format!("unknown key in draft: '{}'", k));
        }
    }

    let schema_val = raw
        .get("schema_version")
        .ok_or_else(|| "missing 'schema_version' in draft".to_string())?;
    match schema_val.as_integer_lexeme() {
        Some("2") => {}
        _ => return Err("schema_version must be integer lexeme 2".to_string()),
    }

    let task_id_val = raw
        .get("task_id")
        .ok_or_else(|| "missing 'task_id' in draft".to_string())?;
    let task_id = task_id_val
        .as_str()
        .ok_or_else(|| "'task_id' must be a string".to_string())?;
    if task_id.is_empty() || task_id.len() > 64 {
        return Err("'task_id' length must be between 1 and 64 characters".to_string());
    }
    let first = task_id.chars().next().unwrap();
    if !first.is_ascii_alphanumeric() {
        return Err("first character of 'task_id' must be ASCII alphanumeric".to_string());
    }
    for c in task_id.chars() {
        if !c.is_ascii_alphanumeric() && c != '_' && c != '-' {
            return Err(format!("invalid character '{}' in 'task_id'", c));
        }
    }

    let goal_val = raw
        .get("goal")
        .ok_or_else(|| "missing 'goal' in draft".to_string())?;
    let goal = goal_val
        .as_str()
        .ok_or_else(|| "'goal' must be a string".to_string())?;
    if goal.trim().is_empty() {
        return Err("'goal' cannot be blank".to_string());
    }
    if goal.chars().count() > MAX_GOAL_CHARS {
        return Err(format!(
            "'goal' exceeds maximum length of {} characters",
            MAX_GOAL_CHARS
        ));
    }

    let inputs_val = raw
        .get("inputs")
        .ok_or_else(|| "missing 'inputs' in draft".to_string())?;
    let inputs_arr = inputs_val
        .as_array()
        .ok_or_else(|| "'inputs' must be an array".to_string())?;
    if inputs_arr.len() > 2048 {
        return Err("'inputs' exceeds maximum count of 2048".to_string());
    }
    let mut inputs = Vec::new();
    let mut seen_inputs = HashSet::new();
    for item in inputs_arr {
        let p = item
            .as_str()
            .ok_or_else(|| "each item in 'inputs' must be a string".to_string())?;
        validate_path_syntax(p, false)?;
        if !seen_inputs.insert(p.to_string()) {
            return Err(format!("duplicate path in 'inputs': '{}'", p));
        }
        inputs.push(p.to_string());
    }

    let scope_val = raw
        .get("scope")
        .ok_or_else(|| "missing 'scope' in draft".to_string())?;
    let scope_obj = scope_val
        .as_object()
        .ok_or_else(|| "'scope' must be a JSON object".to_string())?;
    for (k, _) in scope_obj {
        if k != "write" {
            return Err(format!("unknown key in 'scope': '{}'", k));
        }
    }
    let write_val = scope_val
        .get("write")
        .ok_or_else(|| "missing 'write' in 'scope'".to_string())?;
    let write_arr = write_val
        .as_array()
        .ok_or_else(|| "'scope.write' must be an array".to_string())?;
    if write_arr.is_empty() || write_arr.len() > 64 {
        return Err("'scope.write' count must be between 1 and 64".to_string());
    }
    let mut write_scope = Vec::new();
    let mut seen_writes = HashSet::new();
    for item in write_arr {
        let p = item
            .as_str()
            .ok_or_else(|| "each item in 'scope.write' must be a string".to_string())?;
        validate_path_syntax(p, true)?;
        if !seen_writes.insert(p.to_string()) {
            return Err(format!("duplicate path in 'scope.write': '{}'", p));
        }
        write_scope.push(p.to_string());
    }

    let mut all_selected_paths = inputs.clone();
    for w in &write_scope {
        if !all_selected_paths.contains(w) {
            all_selected_paths.push(w.clone());
        }
    }
    check_file_parent_conflicts(&all_selected_paths)?;

    let checks_val = raw
        .get("checks")
        .ok_or_else(|| "missing 'checks' in draft".to_string())?;
    let checks_arr = checks_val
        .as_array()
        .ok_or_else(|| "'checks' must be an array".to_string())?;
    if checks_arr.is_empty() || checks_arr.len() > 16 {
        return Err("'checks' count must be between 1 and 16".to_string());
    }
    let mut checks = Vec::new();
    let mut seen_checks = HashSet::new();
    for item in checks_arr {
        let id = item
            .as_str()
            .ok_or_else(|| "each item in 'checks' must be a string".to_string())?;
        validate_id_syntax(id)?;
        if !seen_checks.insert(id.to_string()) {
            return Err(format!("duplicate ID in 'checks': '{}'", id));
        }
        checks.push(id.to_string());
    }

    let commands_val = raw
        .get("commands")
        .ok_or_else(|| "missing 'commands' in draft".to_string())?;
    let commands_arr = commands_val
        .as_array()
        .ok_or_else(|| "'commands' must be an array".to_string())?;
    if commands_arr.len() > 16 {
        return Err("'commands' count must be between 0 and 16".to_string());
    }
    let mut commands = Vec::new();
    let mut seen_commands = HashSet::new();
    for item in commands_arr {
        let id = item
            .as_str()
            .ok_or_else(|| "each item in 'commands' must be a string".to_string())?;
        validate_id_syntax(id)?;
        if !seen_commands.insert(id.to_string()) {
            return Err(format!("duplicate ID in 'commands': '{}'", id));
        }
        if seen_checks.contains(id) {
            return Err(format!(
                "ID '{}' cannot be used in both 'checks' and 'commands'",
                id
            ));
        }
        commands.push(id.to_string());
    }

    let ctx_val = raw
        .get("context")
        .ok_or_else(|| "missing 'context' in draft".to_string())?;
    let ctx_obj = ctx_val
        .as_object()
        .ok_or_else(|| "'context' must be a JSON object".to_string())?;
    for (k, _) in ctx_obj {
        if k != "summary" {
            return Err(format!("unknown key in 'context': '{}'", k));
        }
    }
    let summary_val = ctx_val
        .get("summary")
        .ok_or_else(|| "missing 'summary' in 'context'".to_string())?;
    let summary = summary_val
        .as_str()
        .ok_or_else(|| "'context.summary' must be a string".to_string())?;
    if summary.chars().count() > MAX_CONTEXT_SUMMARY_CHARS {
        return Err(format!(
            "'context.summary' exceeds maximum allowed length of {} Unicode characters",
            MAX_CONTEXT_SUMMARY_CHARS
        ));
    }

    let budgets_val = raw
        .get("budgets")
        .ok_or_else(|| "missing 'budgets' in draft".to_string())?;
    let budgets = parse_budgets(budgets_val)?;

    if summary.chars().count() as u64 > budgets.context_chars {
        return Err(format!(
            "'context.summary' length ({} chars) exceeds draft context_chars budget ({})",
            summary.chars().count(),
            budgets.context_chars
        ));
    }

    let reqs_val = raw
        .get("requirements")
        .ok_or_else(|| "missing 'requirements' in draft".to_string())?;
    let reqs_arr = reqs_val
        .as_array()
        .ok_or_else(|| "'requirements' must be an array".to_string())?;
    if reqs_arr.is_empty() || reqs_arr.len() > 24 {
        return Err("'requirements' count must be between 1 and 24".to_string());
    }
    let mut requirements = Vec::new();
    let mut bound_checks = HashSet::new();

    let allowed_req_keys = ["text", "source", "checks"];
    for (idx, r_item) in reqs_arr.iter().enumerate() {
        let r_obj = r_item
            .as_object()
            .ok_or_else(|| format!("requirement at index {} must be a JSON object", idx))?;
        for (k, _) in r_obj {
            if !allowed_req_keys.contains(&k.as_str()) {
                return Err(format!("unknown key in requirement: '{}'", k));
            }
        }

        let text_val = r_item
            .get("text")
            .ok_or_else(|| "missing 'text' in requirement".to_string())?;
        let text = text_val
            .as_str()
            .ok_or_else(|| "'text' in requirement must be a string".to_string())?;
        if text.trim().is_empty() {
            return Err("requirement 'text' cannot be blank".to_string());
        }
        if text.chars().count() > MAX_REQUIREMENT_TEXT_CHARS {
            return Err(format!(
                "requirement 'text' exceeds maximum length of {} Unicode characters",
                MAX_REQUIREMENT_TEXT_CHARS
            ));
        }

        let source_val = r_item
            .get("source")
            .ok_or_else(|| "missing 'source' in requirement".to_string())?;
        let source = source_val
            .as_str()
            .ok_or_else(|| "'source' in requirement must be a string".to_string())?;
        if source != "user" && !seen_inputs.contains(source) {
            return Err(format!(
                "requirement 'source' must be literal 'user' or a declared input path, got '{}'",
                source
            ));
        }

        let r_checks_val = r_item
            .get("checks")
            .ok_or_else(|| "missing 'checks' in requirement".to_string())?;
        let r_checks_arr = r_checks_val
            .as_array()
            .ok_or_else(|| "'checks' in requirement must be an array".to_string())?;
        if r_checks_arr.is_empty() {
            return Err("requirement 'checks' array cannot be empty".to_string());
        }
        let mut r_checks = Vec::new();
        let mut seen_r_checks = HashSet::new();
        for ch_val in r_checks_arr {
            let ch_id = ch_val
                .as_str()
                .ok_or_else(|| "each item in requirement 'checks' must be a string".to_string())?;
            if !seen_checks.contains(ch_id) {
                return Err(format!(
                    "requirement check '{}' not in selected draft checks",
                    ch_id
                ));
            }
            if !seen_r_checks.insert(ch_id.to_string()) {
                return Err(format!(
                    "duplicate check '{}' in requirement checks",
                    ch_id
                ));
            }
            bound_checks.insert(ch_id.to_string());
            r_checks.push(ch_id.to_string());
        }

        requirements.push(Requirement {
            text: text.to_string(),
            source: source.to_string(),
            checks: r_checks,
        });
    }

    for ch in &checks {
        if !bound_checks.contains(ch) {
            return Err(format!(
                "selected check '{}' is not bound by any requirement",
                ch
            ));
        }
    }

    Ok(Draft {
        schema_version: 2,
        task_id: task_id.to_string(),
        goal: goal.to_string(),
        inputs,
        write_scope,
        checks,
        commands,
        context: DraftContext {
            summary: summary.to_string(),
        },
        requirements,
        budgets,
        raw_json: raw,
    })
}

fn parse_policy_row(val: &JsonValue, list_name: &str, idx: usize) -> Result<PolicyRow, String> {
    let obj = val
        .as_object()
        .ok_or_else(|| format!("item at index {} in policy '{}' must be an object", idx, list_name))?;

    let allowed = ["id", "argv", "cwd", "timeout"];
    for (k, _) in obj {
        if !allowed.contains(&k.as_str()) {
            return Err(format!("unknown key in policy {}: '{}'", list_name, k));
        }
    }

    let id_val = val
        .get("id")
        .ok_or_else(|| format!("missing 'id' in policy {} row", list_name))?;
    let id = id_val
        .as_str()
        .ok_or_else(|| format!("'id' in policy {} row must be a string", list_name))?;
    validate_id_syntax(id)?;

    let argv_val = val
        .get("argv")
        .ok_or_else(|| format!("missing 'argv' in policy {} row", list_name))?;
    let argv_arr = argv_val
        .as_array()
        .ok_or_else(|| format!("'argv' in policy {} row must be an array", list_name))?;
    if argv_arr.is_empty() || argv_arr.len() > 32 {
        return Err(format!(
            "'argv' in policy {} row must have between 1 and 32 items",
            list_name
        ));
    }
    let mut argv = Vec::new();
    for (arg_idx, arg_item) in argv_arr.iter().enumerate() {
        let arg_str = arg_item
            .as_str()
            .ok_or_else(|| format!("item {} in 'argv' must be a string", arg_idx))?;
        if arg_str.is_empty() {
            return Err(format!("item {} in 'argv' cannot be empty", arg_idx));
        }
        if arg_str.chars().count() > MAX_ARGV_CHARS {
            return Err(format!(
                "item {} in 'argv' exceeds maximum length of {} characters",
                arg_idx, MAX_ARGV_CHARS
            ));
        }
        if arg_str.contains('\0') {
            return Err(format!("item {} in 'argv' contains NUL byte", arg_idx));
        }
        if arg_idx == 0 {
            if arg_str.contains('/') || arg_str.contains('\\') || arg_str == "." || arg_str == ".." {
                return Err(format!(
                    "argv[0] must be basename only (no '/', '\\', '.', '..'), got '{}'",
                    arg_str
                ));
            }
        }
        argv.push(arg_str.to_string());
    }

    let cwd_val = val
        .get("cwd")
        .ok_or_else(|| format!("missing 'cwd' in policy {} row", list_name))?;
    let cwd = cwd_val
        .as_str()
        .ok_or_else(|| format!("'cwd' in policy {} row must be a string", list_name))?;
    if cwd != "." {
        validate_path_syntax(cwd, false)?;
    }

    let timeout_val = val
        .get("timeout")
        .ok_or_else(|| format!("missing 'timeout' in policy {} row", list_name))?;
    let timeout = parse_positive_int_lexeme(timeout_val, "timeout", 120)?;

    Ok(PolicyRow {
        id: id.to_string(),
        argv,
        cwd: cwd.to_string(),
        timeout,
    })
}

pub fn parse_policy(json_str: &str) -> Result<Policy, String> {
    let raw = parse(json_str)?;
    let obj = raw
        .as_object()
        .ok_or_else(|| "policy root must be a JSON object".to_string())?;

    let allowed_keys = ["read", "write", "checks", "commands", "budgets"];
    for (k, _) in obj {
        if !allowed_keys.contains(&k.as_str()) {
            return Err(format!("unknown key in policy: '{}'", k));
        }
    }

    let read_val = raw
        .get("read")
        .ok_or_else(|| "missing 'read' in policy".to_string())?;
    let read_arr = read_val
        .as_array()
        .ok_or_else(|| "'read' in policy must be an array".to_string())?;
    if read_arr.len() > 2048 {
        return Err("'read' in policy exceeds maximum count of 2048".to_string());
    }
    let mut read = Vec::new();
    let mut seen_read = HashSet::new();
    for item in read_arr {
        let p = item
            .as_str()
            .ok_or_else(|| "each item in policy 'read' must be a string".to_string())?;
        validate_path_syntax(p, false)?;
        if !seen_read.insert(p.to_string()) {
            return Err(format!("duplicate path in policy 'read': '{}'", p));
        }
        read.push(p.to_string());
    }

    let write_val = raw
        .get("write")
        .ok_or_else(|| "missing 'write' in policy".to_string())?;
    let write_arr = write_val
        .as_array()
        .ok_or_else(|| "'write' in policy must be an array".to_string())?;
    if write_arr.len() > 256 {
        return Err("'write' in policy exceeds maximum count of 256".to_string());
    }
    let mut write = Vec::new();
    let mut seen_write = HashSet::new();
    for item in write_arr {
        let p = item
            .as_str()
            .ok_or_else(|| "each item in policy 'write' must be a string".to_string())?;
        validate_path_syntax(p, true)?;
        if !seen_write.insert(p.to_string()) {
            return Err(format!("duplicate path in policy 'write': '{}'", p));
        }
        write.push(p.to_string());
    }

    let mut policy_union = read.clone();
    for w in &write {
        if !policy_union.contains(w) {
            policy_union.push(w.clone());
        }
    }
    check_file_parent_conflicts(&policy_union)?;

    let mut seen_global_ids = HashSet::new();

    let checks_val = raw
        .get("checks")
        .ok_or_else(|| "missing 'checks' in policy".to_string())?;
    let checks_arr = checks_val
        .as_array()
        .ok_or_else(|| "'checks' in policy must be an array".to_string())?;
    if checks_arr.len() > 32 {
        return Err("policy 'checks' exceeds maximum count of 32".to_string());
    }
    let mut checks = Vec::new();
    for (idx, item) in checks_arr.iter().enumerate() {
        let row = parse_policy_row(item, "checks", idx)?;
        if !seen_global_ids.insert(row.id.clone()) {
            return Err(format!("duplicate ID '{}' across policy lists", row.id));
        }
        checks.push(row);
    }

    let commands_val = raw
        .get("commands")
        .ok_or_else(|| "missing 'commands' in policy".to_string())?;
    let commands_arr = commands_val
        .as_array()
        .ok_or_else(|| "'commands' in policy must be an array".to_string())?;
    if commands_arr.len() > 32 {
        return Err("policy 'commands' exceeds maximum count of 32".to_string());
    }
    let mut commands = Vec::new();
    for (idx, item) in commands_arr.iter().enumerate() {
        let row = parse_policy_row(item, "commands", idx)?;
        if !seen_global_ids.insert(row.id.clone()) {
            return Err(format!("duplicate ID '{}' across policy lists", row.id));
        }
        commands.push(row);
    }

    let budgets_val = raw
        .get("budgets")
        .ok_or_else(|| "missing 'budgets' in policy".to_string())?;
    let budgets = parse_budgets(budgets_val)?;

    Ok(Policy {
        read,
        write,
        checks,
        commands,
        budgets,
        raw_json: raw,
    })
}

pub fn validate_draft_authority(draft: &Draft, policy: &Policy) -> Result<(), String> {
    let policy_read_set: HashSet<&str> = policy.read.iter().map(|s| s.as_str()).collect();
    for inp in &draft.inputs {
        if !policy_read_set.contains(inp.as_str()) {
            return Err(format!(
                "draft input '{}' not permitted by policy read capabilities",
                inp
            ));
        }
    }

    let policy_write_set: HashSet<&str> = policy.write.iter().map(|s| s.as_str()).collect();
    for wr in &draft.write_scope {
        if !policy_write_set.contains(wr.as_str()) {
            return Err(format!(
                "draft write '{}' not permitted by policy write capabilities",
                wr
            ));
        }
    }

    if draft.budgets.model_calls == 0 && policy.budgets.model_calls != 0 {
        return Err("draft model_calls (unlimited) exceeds policy limit".to_string());
    }
    if draft.budgets.model_calls != 0 && policy.budgets.model_calls != 0 && draft.budgets.model_calls > policy.budgets.model_calls {
        return Err(format!(
            "draft model_calls ({}) exceeds policy limit ({})",
            draft.budgets.model_calls, policy.budgets.model_calls
        ));
    }
    if draft.budgets.tool_calls > policy.budgets.tool_calls {
        return Err(format!(
            "draft tool_calls ({}) exceeds policy limit ({})",
            draft.budgets.tool_calls, policy.budgets.tool_calls
        ));
    }
    if draft.budgets.seconds == 0 && policy.budgets.seconds != 0 {
        return Err("draft seconds (unlimited) exceeds policy limit".to_string());
    }
    if draft.budgets.seconds != 0 && policy.budgets.seconds != 0 && draft.budgets.seconds > policy.budgets.seconds {
        return Err(format!(
            "draft seconds ({}) exceeds policy limit ({})",
            draft.budgets.seconds, policy.budgets.seconds
        ));
    }
    if draft.budgets.context_chars > policy.budgets.context_chars {
        return Err(format!(
            "draft context_chars ({}) exceeds policy limit ({})",
            draft.budgets.context_chars, policy.budgets.context_chars
        ));
    }

    let mut policy_checks_map: HashMap<&str, &PolicyRow> = HashMap::new();
    for row in &policy.checks {
        policy_checks_map.insert(row.id.as_str(), row);
    }

    let mut policy_commands_map: HashMap<&str, &PolicyRow> = HashMap::new();
    for row in &policy.commands {
        policy_commands_map.insert(row.id.as_str(), row);
    }

    let mut all_declared_paths = Vec::new();
    all_declared_paths.extend(draft.inputs.iter());
    for w in &draft.write_scope {
        if !all_declared_paths.contains(&w) {
            all_declared_paths.push(w);
        }
    }

    for ch_id in &draft.checks {
        let row = match policy_checks_map.get(ch_id.as_str()) {
            Some(r) => r,
            None => {
                return Err(format!(
                    "selected check '{}' not declared in policy checks",
                    ch_id
                ))
            }
        };
        validate_row_cwd(row, &all_declared_paths)?;
    }

    for cmd_id in &draft.commands {
        let row = match policy_commands_map.get(cmd_id.as_str()) {
            Some(r) => r,
            None => {
                return Err(format!(
                    "selected command '{}' not declared in policy commands",
                    cmd_id
                ))
            }
        };
        validate_row_cwd(row, &all_declared_paths)?;
    }

    Ok(())
}

fn validate_row_cwd(row: &PolicyRow, declared_paths: &[&String]) -> Result<(), String> {
    if row.cwd == "." {
        return Ok(());
    }

    let prefix = format!("{}/", row.cwd);
    let is_ancestor = declared_paths.iter().any(|p| p.starts_with(&prefix));

    if !is_ancestor {
        return Err(format!(
            "selected row '{}' cwd '{}' is not '.' or an ancestor of any declared input/output",
            row.id, row.cwd
        ));
    }
    Ok(())
}

pub fn validate_draft_filesystem(project_dir: &Path, draft: &Draft) -> Result<(), String> {
    let dummy_contract = Contract {
        schema_version: 1,
        task_id: draft.task_id.clone(),
        goal: draft.goal.clone(),
        inputs: draft.inputs.clone(),
        write_scope: draft.write_scope.clone(),
    };
    validate_filesystem(project_dir, &dummy_contract)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_valid_draft_and_policy() {
        let draft_json = r#"{
            "schema_version": 2,
            "task_id": "draft-1",
            "goal": "Build schema tests",
            "inputs": ["src/main.rs"],
            "scope": {
                "write": ["src/main.rs", "src/new.rs"]
            },
            "checks": ["unit-test"],
            "commands": ["build-cmd"],
            "context": {
                "summary": "Valid summary 🚀"
            },
            "requirements": [
                {
                    "text": "Unit tests must pass",
                    "source": "user",
                    "checks": ["unit-test"]
                }
            ],
            "budgets": {
                "model_calls": 10,
                "tool_calls": 20,
                "seconds": 300,
                "context_chars": 8000
            }
        }"#;

        let policy_json = r#"{
            "read": ["src/main.rs"],
            "write": ["src/main.rs", "src/new.rs"],
            "checks": [
                {
                    "id": "unit-test",
                    "argv": ["cargo", "test"],
                    "cwd": ".",
                    "timeout": 60
                }
            ],
            "commands": [
                {
                    "id": "build-cmd",
                    "argv": ["cargo", "build"],
                    "cwd": "src",
                    "timeout": 30
                }
            ],
            "budgets": {
                "model_calls": 10,
                "tool_calls": 20,
                "seconds": 300,
                "context_chars": 8000
            }
        }"#;

        let draft = parse_draft(draft_json).expect("draft should parse");
        let policy = parse_policy(policy_json).expect("policy should parse");
        assert!(validate_draft_authority(&draft, &policy).is_ok());
    }

    #[test]
    fn test_draft_unknown_key_rejected() {
        let draft_json = r#"{
            "schema_version": 2,
            "task_id": "draft-1",
            "goal": "Build schema tests",
            "inputs": ["src/main.rs"],
            "scope": {
                "write": ["src/main.rs"]
            },
            "checks": ["unit-test"],
            "commands": [],
            "context": {
                "summary": "Valid"
            },
            "requirements": [
                {
                    "text": "Unit tests must pass",
                    "source": "user",
                    "checks": ["unit-test"]
                }
            ],
            "budgets": {
                "model_calls": 10,
                "tool_calls": 20,
                "seconds": 300,
                "context_chars": 8000
            },
            "extra_key": "forbidden"
        }"#;

        assert!(parse_draft(draft_json).is_err());
    }

    #[test]
    fn test_draft_duplicate_check_command_id() {
        let draft_json = r#"{
            "schema_version": 2,
            "task_id": "draft-1",
            "goal": "Build schema tests",
            "inputs": ["src/main.rs"],
            "scope": {
                "write": ["src/main.rs"]
            },
            "checks": ["same-id"],
            "commands": ["same-id"],
            "context": {
                "summary": "Valid"
            },
            "requirements": [
                {
                    "text": "Unit tests must pass",
                    "source": "user",
                    "checks": ["same-id"]
                }
            ],
            "budgets": {
                "model_calls": 10,
                "tool_calls": 20,
                "seconds": 300,
                "context_chars": 8000
            }
        }"#;

        assert!(parse_draft(draft_json).is_err());
    }

    #[test]
    fn test_draft_summary_exceeds_budget() {
        let draft_json = r#"{
            "schema_version": 2,
            "task_id": "draft-1",
            "goal": "Build schema tests",
            "inputs": ["src/main.rs"],
            "scope": {
                "write": ["src/main.rs"]
            },
            "checks": ["unit-test"],
            "commands": [],
            "context": {
                "summary": "This summary has length 34 chars."
            },
            "requirements": [
                {
                    "text": "Unit tests must pass",
                    "source": "user",
                    "checks": ["unit-test"]
                }
            ],
            "budgets": {
                "model_calls": 10,
                "tool_calls": 20,
                "seconds": 300,
                "context_chars": 10
            }
        }"#;

        assert!(parse_draft(draft_json).is_err());
    }

    #[test]
    fn test_policy_cwd_ancestor_validation() {
        let draft_json = r#"{
            "schema_version": 2,
            "task_id": "draft-1",
            "goal": "Build schema tests",
            "inputs": ["src/main.rs"],
            "scope": {
                "write": ["src/main.rs"]
            },
            "checks": ["unit-test"],
            "commands": [],
            "context": {
                "summary": "Valid"
            },
            "requirements": [
                {
                    "text": "Unit tests must pass",
                    "source": "user",
                    "checks": ["unit-test"]
                }
            ],
            "budgets": {
                "model_calls": 10,
                "tool_calls": 20,
                "seconds": 300,
                "context_chars": 8000
            }
        }"#;

        let policy_invalid_cwd = r#"{
            "read": ["src/main.rs"],
            "write": ["src/main.rs"],
            "checks": [
                {
                    "id": "unit-test",
                    "argv": ["cargo", "test"],
                    "cwd": "other_dir",
                    "timeout": 60
                }
            ],
            "commands": [],
            "budgets": {
                "model_calls": 10,
                "tool_calls": 20,
                "seconds": 300,
                "context_chars": 8000
            }
        }"#;

        let draft = parse_draft(draft_json).unwrap();
        let policy = parse_policy(policy_invalid_cwd).unwrap();
        assert!(validate_draft_authority(&draft, &policy).is_err());
    }

    #[test]
    fn test_policy_file_parent_conflict() {
        let policy_json = r#"{
            "read": ["src/foo", "src/foo/bar.txt"],
            "write": [],
            "checks": [],
            "commands": [],
            "budgets": {
                "model_calls": 10,
                "tool_calls": 20,
                "seconds": 300,
                "context_chars": 8000
            }
        }"#;

        assert!(parse_policy(policy_json).is_err());
    }

    #[test]
    fn test_argv0_basename_only() {
        let policy_json = r#"{
            "read": [],
            "write": [],
            "checks": [
                {
                    "id": "unit-test",
                    "argv": ["/bin/sh", "test"],
                    "cwd": ".",
                    "timeout": 60
                }
            ],
            "commands": [],
            "budgets": {
                "model_calls": 10,
                "tool_calls": 20,
                "seconds": 300,
                "context_chars": 8000
            }
        }"#;

        assert!(parse_policy(policy_json).is_err());
    }

    #[test]
    fn test_draft_schema_version_must_be_2() {
        let v1 = r#"{
            "schema_version": 1,
            "task_id": "draft-1",
            "goal": "Build schema tests",
            "inputs": ["src/main.rs"],
            "scope": {"write": ["src/main.rs"]},
            "checks": ["unit-test"],
            "commands": [],
            "context": {"summary": "Valid"},
            "requirements": [{"text": "Pass", "source": "user", "checks": ["unit-test"]}],
            "budgets": {"model_calls": 10, "tool_calls": 20, "seconds": 300, "context_chars": 8000}
        }"#;
        assert!(parse_draft(v1).is_err());

        let v3 = r#"{
            "schema_version": 3,
            "task_id": "draft-1",
            "goal": "Build schema tests",
            "inputs": ["src/main.rs"],
            "scope": {"write": ["src/main.rs"]},
            "checks": ["unit-test"],
            "commands": [],
            "context": {"summary": "Valid"},
            "requirements": [{"text": "Pass", "source": "user", "checks": ["unit-test"]}],
            "budgets": {"model_calls": 10, "tool_calls": 20, "seconds": 300, "context_chars": 8000}
        }"#;
        assert!(parse_draft(v3).is_err());
    }

    #[test]
    fn test_unbound_check_rejected() {
        let draft_json = r#"{
            "schema_version": 2,
            "task_id": "draft-1",
            "goal": "Build schema tests",
            "inputs": ["src/main.rs"],
            "scope": {"write": ["src/main.rs"]},
            "checks": ["unit-test", "extra-check"],
            "commands": [],
            "context": {"summary": "Valid"},
            "requirements": [{"text": "Pass", "source": "user", "checks": ["unit-test"]}],
            "budgets": {"model_calls": 10, "tool_calls": 20, "seconds": 300, "context_chars": 8000}
        }"#;
        assert!(parse_draft(draft_json).is_err());
    }

    #[test]
    fn test_policy_write_agents_md_prohibited() {
        let policy_json = r#"{
            "read": [],
            "write": ["AGENTS.md"],
            "checks": [],
            "commands": [],
            "budgets": {"model_calls": 10, "tool_calls": 20, "seconds": 300, "context_chars": 8000}
        }"#;
        assert!(parse_policy(policy_json).is_err());
    }

    #[test]
    fn test_policy_duplicate_id_across_checks_and_commands() {
        let policy_json = r#"{
            "read": [],
            "write": [],
            "checks": [{"id": "shared-id", "argv": ["cargo", "test"], "cwd": ".", "timeout": 30}],
            "commands": [{"id": "shared-id", "argv": ["cargo", "build"], "cwd": ".", "timeout": 30}],
            "budgets": {"model_calls": 10, "tool_calls": 20, "seconds": 300, "context_chars": 8000}
        }"#;
        assert!(parse_policy(policy_json).is_err());
    }

    #[test]
    fn test_budgets_cap_exceeded() {
        let draft_json = r#"{
            "schema_version": 2,
            "task_id": "draft-1",
            "goal": "Build schema tests",
            "inputs": ["src/main.rs"],
            "scope": {"write": ["src/main.rs"]},
            "checks": ["unit-test"],
            "commands": [],
            "context": {"summary": "Valid"},
            "requirements": [{"text": "Pass", "source": "user", "checks": ["unit-test"]}],
            "budgets": {"model_calls": 41, "tool_calls": 20, "seconds": 300, "context_chars": 8000}
        }"#;
        assert!(parse_draft(draft_json).is_err());
    }

    #[test]
    fn test_authority_budget_exceeded() {
        let draft_json = r#"{
            "schema_version": 2,
            "task_id": "draft-1",
            "goal": "Build schema tests",
            "inputs": ["src/main.rs"],
            "scope": {"write": ["src/main.rs"]},
            "checks": ["unit-test"],
            "commands": [],
            "context": {"summary": "Valid"},
            "requirements": [{"text": "Pass", "source": "user", "checks": ["unit-test"]}],
            "budgets": {"model_calls": 10, "tool_calls": 20, "seconds": 300, "context_chars": 8000}
        }"#;
        let policy_json = r#"{
            "read": ["src/main.rs"],
            "write": ["src/main.rs"],
            "checks": [{"id": "unit-test", "argv": ["cargo", "test"], "cwd": ".", "timeout": 30}],
            "commands": [],
            "budgets": {"model_calls": 5, "tool_calls": 20, "seconds": 300, "context_chars": 8000}
        }"#;
        let draft = parse_draft(draft_json).unwrap();
        let policy = parse_policy(policy_json).unwrap();
        assert!(validate_draft_authority(&draft, &policy).is_err());
    }

    #[test]
    fn test_to_json_value_roundtrip() {
        let draft_json = r#"{
            "schema_version": 2,
            "task_id": "draft-1",
            "goal": "Build schema tests",
            "inputs": ["src/main.rs"],
            "scope": {"write": ["src/main.rs"]},
            "checks": ["unit-test"],
            "commands": [],
            "context": {"summary": "Valid"},
            "requirements": [{"text": "Pass", "source": "user", "checks": ["unit-test"]}],
            "budgets": {"model_calls": 10, "tool_calls": 20, "seconds": 300, "context_chars": 8000}
        }"#;
        let draft = parse_draft(draft_json).unwrap();
        let serialized = draft.to_json_value().to_string();
        let re_parsed = parse_draft(&serialized).unwrap();
        assert_eq!(draft.task_id, re_parsed.task_id);
        assert_eq!(draft.budgets, re_parsed.budgets);
    }
}
