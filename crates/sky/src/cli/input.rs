// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use sky::contract::read_control_file;
fn model_cli_input_paths<'a>(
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
    #[cfg(not(target_os = "windows"))]
    {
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

fn validate_profile_components(s: &str) -> Result<&str, &'static str> {
    const INVALID_INPUT: &str = "INVALID_INPUT";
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
}

/// Consume only the profile flag and its value. Preserve the order and
/// values of every other argument for the model's own parser.
pub(super) fn split_profile(args: &[String]) -> Result<Option<(&str, Vec<String>)>, &'static str> {
    let Some(index) = args.iter().position(|v| v == "--native-profile") else {
        return Ok(None);
    };
    let path = args.get(index + 1).ok_or("INVALID_ARGUMENT")?;
    if path.is_empty()
        || path.len() > 4096
        || path.starts_with('-')
        || path.chars().any(char::is_control)
        || args[index + 2..].iter().any(|v| v == "--native-profile")
    {
        return Err("INVALID_ARGUMENT");
    }
    let mut filtered = Vec::with_capacity(args.len() - 2);
    filtered.extend_from_slice(&args[..index]);
    filtered.extend_from_slice(&args[index + 2..]);
    Ok(Some((path, filtered)))
}

pub(super) struct NativeRequest<'a> {
    pub project: std::path::PathBuf,
    pub sealed: String,
    pub policy: sky::sealed::Policy,
    pub inputs: sky::model_cli_input::Inputs,
    pub state: &'a std::path::Path,
    pub profile: String,
    // Pin the input directory for the lifetime of the runtime call.
    _root: sky::native_fs::Root,
}

pub(super) fn prepare_native<'a>(
    profile: &str,
    args: &'a [String],
) -> Result<NativeRequest<'a>, &'static str> {
    use sky::model_cli_input::read_public_input;
    const INVALID: &str = "INVALID_INPUT";
    let opts = sky::model_cli_args::parse_native(args)?;
    let route_path = match opts.route {
        sky::model_cli_args::Route::Config(cfg) => cfg,
        sky::model_cli_args::Route::Catalog { path, .. } => path,
    };

    let leaf = validate_profile_components(profile)?;
    let path = std::path::Path::new(profile);
    if !path.is_absolute() {
        return Err(INVALID);
    }
    let parent = path.parent().ok_or(INVALID)?;
    let (expected, route, request) = model_cli_input_paths(route_path, opts.request)?;
    if parent != expected || leaf == route || leaf == request {
        return Err(INVALID);
    }
    let (project, sealed, policy, inputs) = model_cli_prepare(args)?;
    let root = sky::native_fs::Root::open(parent).map_err(|_| INVALID)?;
    let read = |name: &str, limit| read_public_input(&root, name, limit).map_err(|_| INVALID);
    let first = read(leaf, 16384)?;
    if first.bytes.is_empty()
        || first.bytes.len() > 16384
        || !matches!(first.mode & 0o7777, 0o400 | 0o600)
    {
        return Err(INVALID);
    }
    let route_file = read(route, 16384)?;
    let request_file = read(request, 131072)?;
    if [&route_file, &request_file]
        .iter()
        .any(|file| (file.dev, file.inode) == (first.dev, first.inode))
        || first != read(leaf, 16384)?
    {
        return Err(INVALID);
    }
    let profile = String::from_utf8(first.bytes).map_err(|_| INVALID)?;
    Ok(NativeRequest {
        project,
        sealed,
        policy,
        inputs,
        state: std::path::Path::new(opts.state),
        profile,
        _root: root,
    })
}

#[cfg(test)]
mod tests {
    use super::split_profile;
    #[test]
    fn only_removes_the_profile_pair() {
        let args = ["run", "--native-profile", "/data/p", "--request", "in"].map(String::from);
        let (p, rest) = split_profile(&args).unwrap().unwrap();
        assert_eq!(p, "/data/p");
        assert_eq!(rest, ["run", "--request", "in"]);
        assert!(split_profile(&rest).unwrap().is_none());
    }
    #[test]
    fn malformed_or_repeated_profiles_are_terminal() {
        for tail in [
            vec![],
            vec![""],
            vec!["--request"],
            vec!["bad\npath"],
            vec!["a", "--native-profile", "b"],
        ] {
            let args = std::iter::once("--native-profile")
                .chain(tail)
                .map(String::from)
                .collect::<Vec<_>>();
            assert_eq!(split_profile(&args).unwrap_err(), "INVALID_ARGUMENT");
        }
    }
}
