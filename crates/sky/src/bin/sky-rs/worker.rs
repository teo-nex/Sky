// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

//! Internal `__model-worker` entry point.
//!
//! The parent launcher spawns this child with a bounded environment. The child
//! is the only place that runs the model loop, so engine-specific environment
//! (for example `SKY_NATIVE_SANDBOX=1`) is set without touching the parent.

use std::path::{Path, PathBuf};

use sky::json::JsonValue;
use sky::model_cli_input;
use sky::sealed::{parse_policy, Policy};

use super::util::{n, obj, opt_s, s};
use super::Opts;

fn encode(outcome: sky::model_loop::Outcome, tools_used: u64, terminal: bool) -> JsonValue {
    let ok = outcome.error.is_none();
    let turns = outcome
        .turns
        .into_iter()
        .map(|turn| {
            let calls = JsonValue::Array(
                turn.tool_calls
                    .into_iter()
                    .map(|call| {
                        obj(vec![
                            ("index", n(call.index)),
                            ("id", s(call.id)),
                            ("name", s(call.name)),
                            ("arguments", call.arguments),
                        ])
                    })
                    .collect(),
            );
            obj(vec![
                ("content", opt_s(turn.content.as_deref())),
                ("finish_reason", opt_s(turn.finish_reason.as_deref())),
                ("usage", turn.usage.unwrap_or(JsonValue::Null)),
                ("tool_calls", calls),
                ("tool_results", JsonValue::Array(turn.tool_results)),
                ("error", opt_s(turn.error.as_deref())),
            ])
        })
        .collect();
    obj(vec![
        ("ok", JsonValue::Bool(ok)),
        ("error", opt_s(outcome.error.as_deref())),
        ("turns", JsonValue::Array(turns)),
        ("tools_used", n(tools_used)),
        ("terminal", JsonValue::Bool(terminal)),
    ])
}

fn prepare(run: &Path) -> Result<
    (
        PathBuf,
        String,
        Policy,
        model_cli_input::Inputs,
    ),
    String,
> {
    let project = run.join("project");
    let contract_text = sky::contract::read_control_file(&run.join("task.contract"))?;
    let operator_text = sky::contract::read_control_file(&run.join("operator.json"))?;
    let policy = parse_policy(&operator_text)?;
    let validated = sky::envelope::validate(&project, &contract_text, &policy)?;
    let root = sky::native_fs::Root::open(run)?;
    let inputs = model_cli_input::load(
        &root,
        "config.json",
        "request.json",
        &validated.draft.budgets,
        &policy.budgets,
    )
    .map_err(str::to_string)?;
    Ok((project, contract_text, policy, inputs))
}

pub fn run(opts: &Opts) -> i32 {
    let run = match opts.one("run") {
        Some(path) => PathBuf::from(path),
        None => {
            eprintln!("__model-worker requires --run");
            return 2;
        }
    };
    let (project, contract, policy, inputs) = match prepare(&run) {
        Ok(value) => value,
        Err(error) => {
            println!(
                "{}",
                sky::json::stringify(&obj(vec![
                    ("ok", JsonValue::Bool(false)),
                    ("error", s(error)),
                    ("turns", JsonValue::Array(Vec::new())),
                    ("tools_used", n(0)),
                    ("terminal", JsonValue::Bool(false)),
                ]))
            );
            return 2;
        }
    };
    let state = run.join("state");
    match sky::model_cli_runtime::run(&project, &contract, &policy, inputs, &state) {
        Ok(result) => {
            let code = if result.outcome.error.is_some() { 1 } else { 0 };
            println!(
                "{}",
                sky::json::stringify(&encode(result.outcome, result.tools_used, result.terminal))
            );
            code
        }
        Err(error) => {
            println!(
                "{}",
                sky::json::stringify(&obj(vec![
                    ("ok", JsonValue::Bool(false)),
                    ("error", s(error)),
                    ("turns", JsonValue::Array(Vec::new())),
                    ("tools_used", n(0)),
                    ("terminal", JsonValue::Bool(false)),
                ]))
            );
            2
        }
    }
}
