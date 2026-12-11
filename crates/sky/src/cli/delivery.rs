// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use super::input::{prepare_native, split_profile};
use super::output::model_cli_encode_delivery;
use super::run::model_cli_run_backend;
use sky::json::JsonValue;

pub(super) fn model_cli_run_delivery_backend(args: &[String]) -> i32 {
    let mut deliver_count = 0;
    let mut profile_count = 0;
    let mut filtered_args = Vec::with_capacity(args.len());
    let mut i = 0;

    while i < args.len() {
        if args[i] == "--deliver-native" {
            deliver_count += 1;
            i += 1;
        } else if args[i] == "--native-profile" {
            profile_count += 1;
            filtered_args.push(args[i].clone());
            if i + 1 < args.len() {
                filtered_args.push(args[i + 1].clone());
                i += 2;
            } else {
                i += 1;
            }
        } else {
            filtered_args.push(args[i].clone());
            i += 1;
        }
    }

    if deliver_count == 0 {
        return model_cli_run_backend(args);
    }

    let Ok(Some((profile, args))) = split_profile(&filtered_args) else {
        return invalid_arguments();
    };
    if deliver_count > 1 || profile_count != 1 {
        return invalid_arguments();
    }
    let req = match prepare_native(profile, &args) {
        Ok(request) => request,
        Err(err) => return startup_failure(err),
    };
    let run_res = sky::model_cli_runtime::run_native_delivery(
        &req.project,
        &req.sealed,
        &req.policy,
        req.inputs,
        req.state,
        &req.profile,
    );
    let (outcome, tools_used, terminal, delivery, delivery_error, exit_code) = match run_res {
        Ok(deliv_outcome) => {
            let model_ok = deliv_outcome.runtime.outcome.error.is_none();
            let delivery_ok = deliv_outcome.delivery_error.is_none()
                && deliv_outcome
                    .delivery
                    .as_ref()
                    .and_then(|d| match d {
                        JsonValue::Object(fields) => {
                            let mut status_applied = false;
                            let mut err_null = false;
                            for (k, v) in fields {
                                if k == "status" && v == &JsonValue::String("applied".to_string()) {
                                    status_applied = true;
                                }
                                if k == "error" && v == &JsonValue::Null {
                                    err_null = true;
                                }
                            }
                            Some(status_applied && err_null)
                        }
                        _ => None,
                    })
                    .unwrap_or(false);

            let code = if model_ok && delivery_ok { 0 } else { 1 };
            (
                deliv_outcome.runtime.outcome,
                deliv_outcome.runtime.tools_used,
                deliv_outcome.runtime.terminal,
                deliv_outcome.delivery,
                deliv_outcome.delivery_error,
                code,
            )
        }
        Err(err) => {
            let outcome = sky::model_loop::Outcome {
                messages: JsonValue::Null,
                turns: Vec::new(),
                error: Some(err.to_string()),
            };
            (
                outcome,
                0,
                false,
                None,
                Some("NATIVE_DELIVERY_NOT_ELIGIBLE".to_string()),
                2,
            )
        }
    };

    match model_cli_encode_delivery(
        outcome,
        tools_used,
        terminal,
        delivery,
        delivery_error,
        4194304,
    ) {
        Ok(json) => {
            println!("{}", json);
            exit_code
        }
        Err(_) => {
            println!(
                "{{\"ok\":false,\"model_ok\":false,\"error\":\"OUTPUT_LIMIT\",\"delivery\":null,\"delivery_error\":\"NATIVE_DELIVERY_NOT_ELIGIBLE\",\"turns\":[],\"tools_used\":0,\"terminal\":false}}"
            );
            1
        }
    }
}

fn invalid_arguments() -> i32 {
    let outcome = sky::model_loop::Outcome {
        messages: JsonValue::Null,
        turns: Vec::new(),
        error: Some("INVALID_ARGUMENT".to_string()),
    };
    match model_cli_encode_delivery(
        outcome,
        0,
        false,
        None,
        Some("INVALID_ARGUMENT".to_string()),
        4194304,
    ) {
        Ok(json) => {
            println!("{}", json);
            2
        }
        Err(_) => {
            println!(
                "{{\"ok\":false,\"model_ok\":false,\"error\":\"OUTPUT_LIMIT\",\"delivery\":null,\"delivery_error\":\"INVALID_ARGUMENT\",\"turns\":[],\"tools_used\":0,\"terminal\":false}}"
            );
            1
        }
    }
}
fn startup_failure(err_msg: &str) -> i32 {
    let outcome = sky::model_loop::Outcome {
        messages: JsonValue::Null,
        turns: Vec::new(),
        error: Some(err_msg.to_string()),
    };
    match model_cli_encode_delivery(
        outcome,
        0,
        false,
        None,
        Some("NATIVE_DELIVERY_NOT_ELIGIBLE".to_string()),
        4194304,
    ) {
        Ok(json) => {
            println!("{}", json);
            2
        }
        Err(_) => {
            println!(
                "{{\"ok\":false,\"model_ok\":false,\"error\":\"OUTPUT_LIMIT\",\"delivery\":null,\"delivery_error\":\"NATIVE_DELIVERY_NOT_ELIGIBLE\",\"turns\":[],\"tools_used\":0,\"terminal\":false}}"
            );
            1
        }
    }
}
