// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use sky::contract::read_control_file;
pub(super) fn model_cli_input_paths<'a>(
    config: &'a str,
    request: &'a str,
) -> Result<(&'a std::path::Path, &'a str, &'a str), &'static str> {
    const INVALID_INPUT: &str = "INVALID_INPUT";

    #[cfg(target_os = "windows")]
    {
        let cp = std::path::Path::new(config);
        let rp = std::path::Path::new(request);
        for raw in [config, request] {
            if raw.is_empty() || raw.len() > 4096 || raw.chars().any(char::is_control) {
                return Err(INVALID_INPUT);
            }
            sky::private_state::validate_lexical_path(std::path::Path::new(raw))
                .map_err(|_| INVALID_INPUT)?;
        }
        let c_parent = cp.parent().ok_or(INVALID_INPUT)?;
        let r_parent = rp.parent().ok_or(INVALID_INPUT)?;
        let c_leaf = cp
            .file_name()
            .and_then(|v| v.to_str())
            .ok_or(INVALID_INPUT)?;
        let r_leaf = rp
            .file_name()
            .and_then(|v| v.to_str())
            .ok_or(INVALID_INPUT)?;
        if c_parent != r_parent || c_leaf.eq_ignore_ascii_case(r_leaf) {
            return Err(INVALID_INPUT);
        }
        // Root applies the strict local-drive/no-reparse native admission.
        sky::native_fs::Root::open(c_parent).map_err(|_| INVALID_INPUT)?;
        return Ok((c_parent, c_leaf, r_leaf));
    }
    if config.is_empty() || config.len() > 4096 || request.is_empty() || request.len() > 4096 {
        return Err(INVALID_INPUT);
    }
    if !config.starts_with('/') || !request.starts_with('/') {
        return Err(INVALID_INPUT);
    }
    for c in config.chars().chain(request.chars()) {
        if c.is_control() {
            return Err(INVALID_INPUT);
        }
    }

    let validate_components = |s: &'a str| -> Result<&'a str, &'static str> {
        let parts = s.split('/');
        let mut count = 0;
        let mut last = "";
        for (i, part) in parts.enumerate() {
            if i == 0 {
                if !part.is_empty() {
                    return Err(INVALID_INPUT);
                }
                continue;
            }
            if part.is_empty() || part == "." || part == ".." {
                return Err(INVALID_INPUT);
            }
            count += 1;
            last = part;
        }
        if count == 0 {
            return Err(INVALID_INPUT);
        }
        Ok(last)
    };

    let c_last = validate_components(config)?;
    let r_last = validate_components(request)?;

    let cp = std::path::Path::new(config);
    let rp = std::path::Path::new(request);

    if !cp.is_absolute() || !rp.is_absolute() {
        return Err(INVALID_INPUT);
    }

    let c_parent = cp.parent().ok_or(INVALID_INPUT)?;
    let r_parent = rp.parent().ok_or(INVALID_INPUT)?;

    let c_leaf = cp
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or(INVALID_INPUT)?;
    let r_leaf = rp
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or(INVALID_INPUT)?;

    if c_leaf != c_last || r_leaf != r_last {
        return Err(INVALID_INPUT);
    }

    if c_parent != r_parent || c_leaf == r_leaf {
        return Err(INVALID_INPUT);
    }

    Ok((c_parent, c_leaf, r_leaf))
}

pub(super) fn model_cli_prepare(
    args: &[String],
) -> Result<
    (
        std::path::PathBuf,
        String,
        sky::sealed::Policy,
        sky::model_cli_input::Inputs,
    ),
    &'static str,
> {
    const INVALID_INPUT: &str = "INVALID_INPUT";
    const CONTEXT_LIMIT: &str = "CONTEXT_LIMIT";
    use sky::model_cli_runtime::report_startup_failure;

    let opts = sky::model_cli_args::parse_native(args).map_err(|_| INVALID_INPUT)?;

    let contract_path = std::path::Path::new(opts.contract);
    let operator_path = std::path::Path::new(opts.operator);
    let project_path = std::path::Path::new(opts.project);

    if !contract_path.is_absolute() || !operator_path.is_absolute() || !project_path.is_absolute() {
        return Err(report_startup_failure("validate_control_paths", ""));
    }

    let contract_text = read_control_file(contract_path)
        .map_err(|_| report_startup_failure("read_contract", ""))?;
    let operator_text = read_control_file(operator_path)
        .map_err(|_| report_startup_failure("read_operator", ""))?;

    let policy = sky::sealed::parse_policy(&operator_text)
        .map_err(|e| report_startup_failure("parse_operator", &e))?;

    let validated = sky::envelope::validate(project_path, &contract_text, &policy)
        .map_err(|e| report_startup_failure("validate_envelope", &e))?;

    let route_path = match opts.route {
        sky::model_cli_args::Route::Config(cfg) => cfg,
        sky::model_cli_args::Route::Catalog { path, .. } => path,
    };

    let (parent_dir, route_leaf, request_leaf) = model_cli_input_paths(route_path, opts.request)
        .map_err(|e| report_startup_failure("validate_input_paths", e))?;

    let root = sky::native_fs::Root::open(parent_dir)
        .map_err(|e| report_startup_failure("open_input_root", &e))?;

    let req_snap = sky::model_cli_input::read_public_input(&root, request_leaf, 131072)
        .map_err(|e| report_startup_failure("read_request", e))?;
    let req_text = std::str::from_utf8(&req_snap.bytes)
        .map_err(|_| report_startup_failure("decode_request", ""))?;
    let mut parser = sky::json::Parser::new(req_text)
        .map_err(|_| report_startup_failure("parse_request", ""))?;
    let req_val = parser
        .parse()
        .map_err(|_| report_startup_failure("parse_request", ""))?;
    let request_error = |error| {
        if error == CONTEXT_LIMIT {
            CONTEXT_LIMIT
        } else {
            report_startup_failure("validate_request", error)
        }
    };
    sky::model_request::validate(&req_val, &validated.draft.budgets, &policy.budgets)
        .map_err(request_error)?;

    let inputs = match opts.route {
        sky::model_cli_args::Route::Config(_) => sky::model_cli_input::load(
            &root,
            route_leaf,
            request_leaf,
            &validated.draft.budgets,
            &policy.budgets,
        )
        .map_err(|e| report_startup_failure("load_route_and_request", e))?,
        sky::model_cli_args::Route::Catalog {
            model, reasoning, ..
        } => {
            let cat_snap = sky::model_cli_input::read_public_input(&root, route_leaf, 16384)
                .map_err(|_| INVALID_INPUT)?;
            if (cat_snap.dev, cat_snap.inode) == (req_snap.dev, req_snap.inode) {
                return Err(INVALID_INPUT);
            }
            let cat_text = std::str::from_utf8(&cat_snap.bytes).map_err(|_| INVALID_INPUT)?;
            let catalog = sky::model_catalog::parse(cat_text).map_err(|_| INVALID_INPUT)?;
            let res = sky::model_cli_input::select(
                &catalog,
                model,
                reasoning,
                req_val,
                &validated.draft.budgets,
                &policy.budgets,
            )
            .map_err(|e| {
                if e == CONTEXT_LIMIT {
                    CONTEXT_LIMIT
                } else {
                    INVALID_INPUT
                }
            })?;
            let cat_snap_fresh = sky::model_cli_input::read_public_input(&root, route_leaf, 16384)
                .map_err(|_| INVALID_INPUT)?;
            if cat_snap != cat_snap_fresh {
                return Err(INVALID_INPUT);
            }
            res
        }
    };

    let req_snap_fresh = sky::model_cli_input::read_public_input(&root, request_leaf, 131072)
        .map_err(|e| report_startup_failure("reread_request", e))?;
    if req_snap != req_snap_fresh {
        return Err(report_startup_failure("verify_request_snapshot", ""));
    }

    sky::model_request::validate(&inputs.request, &validated.draft.budgets, &policy.budgets)
        .map_err(request_error)?;

    Ok((project_path.to_path_buf(), contract_text, policy, inputs))
}
