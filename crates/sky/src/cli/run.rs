// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use super::input::{model_cli_prepare, prepare_native, split_profile};
use super::output::model_cli_encode;
use sky::json::JsonValue;

pub(super) fn model_cli_run_backend(args: &[String]) -> i32 {
    let run_res = match split_profile(args) {
        Err(err) => Err(err),
        Ok(None) => run_local(args),
        Ok(Some((profile, filtered))) => prepare_native(profile, &filtered).and_then(|req| {
            sky::model_cli_runtime::run_native(
                &req.project,
                &req.sealed,
                &req.policy,
                req.inputs,
                req.state,
                &req.profile,
            )
        }),
    };
    let (outcome, tools_used, terminal, exit_code) = match run_res {
        Ok(rt_outcome) => {
            let code = if rt_outcome.outcome.error.is_some() {
                1
            } else {
                0
            };
            (
                rt_outcome.outcome,
                rt_outcome.tools_used,
                rt_outcome.terminal,
                code,
            )
        }
        Err(err) => {
            let outcome = sky::model_loop::Outcome {
                messages: JsonValue::Null,
                turns: Vec::new(),
                error: Some(err.to_string()),
            };
            (outcome, 0, false, 2)
        }
    };

    match model_cli_encode(outcome, tools_used, terminal, 4194304) {
        Ok(json) => {
            println!("{}", json);
            exit_code
        }
        Err(_) => {
            println!(
                "{{\"ok\":false,\"error\":\"OUTPUT_LIMIT\",\"turns\":[],\"tools_used\":0,\"terminal\":false}}"
            );
            1
        }
    }
}

fn run_local(args: &[String]) -> Result<sky::model_cli_runtime::Outcome, &'static str> {
    let opts = sky::model_cli_args::parse_native(args).inspect_err(|err| {
        sky::model_cli_runtime::report_startup_failure("parse_model_arguments", err);
    })?;
    let (project, sealed, policy, inputs) = model_cli_prepare(args)?;
    sky::model_cli_runtime::run(
        &project,
        &sealed,
        &policy,
        inputs,
        std::path::Path::new(opts.state),
    )
}
