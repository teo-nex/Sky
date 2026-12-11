// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use super::input::{model_cli_input_paths, model_cli_prepare};
use super::output::model_cli_encode_delivery;
use super::run::{model_cli_run_backend, validate_profile_components};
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

    if deliver_count > 1 || profile_count != 1 {
        let outcome = sky::model_loop::Outcome {
            messages: JsonValue::Null,
            turns: Vec::new(),
            error: Some("INVALID_ARGUMENT".to_string()),
        };
        return match model_cli_encode_delivery(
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
        };
    }

    model_cli_run_delivery_native(&filtered_args)
}

fn model_cli_run_delivery_native(args: &[String]) -> i32 {
    let mut profile_path: Option<String> = None;
    let mut filtered_args: Vec<String> = Vec::with_capacity(args.len());
    let mut i = 0;
    let mut has_native_profile = false;

    while i < args.len() {
        if args[i] == "--native-profile" {
            if has_native_profile {
                let outcome = sky::model_loop::Outcome {
                    messages: JsonValue::Null,
                    turns: Vec::new(),
                    error: Some("INVALID_ARGUMENT".to_string()),
                };
                return match model_cli_encode_delivery(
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
                };
            }
            has_native_profile = true;
            if i + 1 >= args.len() {
                let outcome = sky::model_loop::Outcome {
                    messages: JsonValue::Null,
                    turns: Vec::new(),
                    error: Some("INVALID_ARGUMENT".to_string()),
                };
                return match model_cli_encode_delivery(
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
                };
            }
            let val = &args[i + 1];
            if val.is_empty()
                || val.len() > 4096
                || val.starts_with('-')
                || val.chars().any(|c| c.is_control())
            {
                let outcome = sky::model_loop::Outcome {
                    messages: JsonValue::Null,
                    turns: Vec::new(),
                    error: Some("INVALID_ARGUMENT".to_string()),
                };
                return match model_cli_encode_delivery(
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
                };
            }
            profile_path = Some(val.clone());
            i += 2;
        } else {
            filtered_args.push(args[i].clone());
            i += 1;
        }
    }

    let emit_err = |err_msg: &str| -> i32 {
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
    };

    let profile_str = match profile_path {
        None => return emit_err("INVALID_INPUT"),
        Some(p) => p,
    };

    let opts = match sky::model_cli_args::parse_native(&filtered_args) {
        Ok(o) => o,
        Err(err) => return emit_err(err),
    };

    let route_path = match opts.route {
        sky::model_cli_args::Route::Config(cfg) => cfg,
        sky::model_cli_args::Route::Catalog { path, .. } => path,
    };

    let prof_leaf = match validate_profile_components(&profile_str) {
        Ok(leaf) => leaf,
        Err(e) => return emit_err(e),
    };

    let prof_p = std::path::Path::new(&profile_str);
    if !prof_p.is_absolute() {
        return emit_err("INVALID_INPUT");
    }
    let prof_parent = match prof_p.parent() {
        Some(p) => p,
        None => return emit_err("INVALID_INPUT"),
    };

    let (expected_parent, route_leaf, request_leaf) =
        match model_cli_input_paths(route_path, opts.request) {
            Ok(res) => res,
            Err(e) => return emit_err(e),
        };

    if prof_parent != expected_parent || prof_leaf == route_leaf || prof_leaf == request_leaf {
        return emit_err("INVALID_INPUT");
    }

    let (project, sealed, policy, inputs) = match model_cli_prepare(&filtered_args) {
        Ok(t) => t,
        Err(err) => return emit_err(err),
    };

    let root = match sky::native_fs::Root::open(prof_parent) {
        Ok(r) => r,
        Err(_) => return emit_err("INVALID_INPUT"),
    };

    let prof_snap1 = match sky::model_cli_input::read_public_input(&root, prof_leaf, 16384) {
        Ok(s) => s,
        Err(_) => return emit_err("INVALID_INPUT"),
    };

    if prof_snap1.bytes.is_empty() || prof_snap1.bytes.len() > 16384 {
        return emit_err("INVALID_INPUT");
    }

    let mode_bits = prof_snap1.mode & 0o7777;
    if mode_bits != 0o400 && mode_bits != 0o600 {
        return emit_err("INVALID_INPUT");
    }

    let route_snap = match sky::model_cli_input::read_public_input(&root, route_leaf, 16384) {
        Ok(s) => s,
        Err(_) => return emit_err("INVALID_INPUT"),
    };
    let req_snap = match sky::model_cli_input::read_public_input(&root, request_leaf, 131072) {
        Ok(s) => s,
        Err(_) => return emit_err("INVALID_INPUT"),
    };

    if (prof_snap1.dev, prof_snap1.inode) == (route_snap.dev, route_snap.inode)
        || (prof_snap1.dev, prof_snap1.inode) == (req_snap.dev, req_snap.inode)
    {
        return emit_err("INVALID_INPUT");
    }

    let prof_snap2 = match sky::model_cli_input::read_public_input(&root, prof_leaf, 16384) {
        Ok(s) => s,
        Err(_) => return emit_err("INVALID_INPUT"),
    };

    if prof_snap1 != prof_snap2 {
        return emit_err("INVALID_INPUT");
    }

    let prof_text = match std::str::from_utf8(&prof_snap1.bytes) {
        Ok(s) => s,
        Err(_) => return emit_err("INVALID_INPUT"),
    };

    let state_path = std::path::Path::new(opts.state);
    let run_res = sky::model_cli_runtime::run_native_delivery(
        &project, &sealed, &policy, inputs, state_path, prof_text,
    );

    drop(root);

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
