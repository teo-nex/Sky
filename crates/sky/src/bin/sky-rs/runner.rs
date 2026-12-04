// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

//! `run` orchestration for the draft launcher.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ring::rand::{SecureRandom, SystemRandom};
use sky::command::host_check_supported;
use sky::json::JsonValue;

use super::config;
use super::contract;
use super::engine::{self, Engine};
use super::receipt;
use super::selection::{self, Selection};
use super::util::{self, n, obj, opt_s, s, save_json};
use super::{Opts, VERSION};

const MAX_RUN_SECONDS: u64 = 630;

fn new_run_id() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| "Cannot generate a run ID")?;
    Ok(format!(
        "run-{}",
        bytes.iter().map(|byte| format!("{byte:02x}")).collect::<String>()
    ))
}

pub(super) fn run_event(trace: &Path, event: &str, fields: Vec<(&str, JsonValue)>) {
    let ts_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0);
    let mut row = vec![
        ("schema".to_string(), n(1)),
        ("ts_ms".to_string(), n(ts_ms)),
        ("event".to_string(), s(event)),
    ];
    row.extend(
        fields
            .into_iter()
            .map(|(key, value)| (key.to_string(), value)),
    );
    let line = sky::json::stringify(&JsonValue::Object(row)) + "\n";
    if let Ok(mut file) = OpenOptions::new().append(true).open(trace) {
        let _ = file.write_all(line.as_bytes());
    }
}

fn phase_done(trace: &Path, phase: &str, started: Instant, ok: bool) {
    run_event(
        trace,
        &format!("{phase}_done"),
        vec![
            ("ok", JsonValue::Bool(ok)),
            ("elapsed_ms", n(started.elapsed().as_millis() as u64)),
        ],
    );
}

fn parse_check_timeout(opts: &Opts) -> Result<u64, String> {
    let timeout: u64 = opts
        .one("check-timeout")
        .unwrap_or("120")
        .parse()
        .map_err(|_| "--check-timeout must be an integer")?;
    if !(1..=120).contains(&timeout) {
        return Err("--check-timeout must be in 1..120".into());
    }
    Ok(timeout)
}

pub(super) fn parse_budget_preset(opts: &Opts) -> Result<sky::sealed::BudgetPreset, String> {
    match opts.one("budget-preset") {
        None => Ok(sky::sealed::BudgetPreset::Standard),
        Some(raw) => sky::sealed::BudgetPreset::parse(raw),
    }
}

pub(super) fn parse_max_context_bytes(opts: &Opts) -> Result<u64, String> {
    let max = sky::sealed::MAX_CONTEXT_BUDGET;
    let value: u64 = match opts.one("max-context-bytes") {
        None => sky::sealed::DEFAULT_CONTEXT_BUDGET,
        Some(raw) => raw
            .parse()
            .map_err(|_| "--max-context-bytes must be an integer")?,
    };
    if !(1..=max).contains(&value) {
        return Err(format!("--max-context-bytes must be in 1..{max}"));
    }
    Ok(value)
}

fn parse_budget(opts: &Opts) -> Result<(sky::sealed::BudgetPreset, sky::sealed::Budgets), String> {
    let preset = parse_budget_preset(opts)?;
    let context_override = if opts.one("max-context-bytes").is_some() {
        Some(parse_max_context_bytes(opts)?)
    } else {
        None
    };
    Ok((preset, preset.budgets(context_override)))
}

fn decode_task_stdin(bytes: &[u8]) -> Result<String, String> {
    if bytes.len() > 4000 {
        return Err("Task input exceeds 4000 UTF-8 bytes".into());
    }
    String::from_utf8(bytes.to_vec()).map_err(|_| "Task input must be valid UTF-8".into())
}

fn print_result(result: &JsonValue, stdio: bool) {
    if stdio {
        println!(
            "{}",
            sky::json::stringify(&obj(vec![
                ("v", n(1)),
                ("type", s("result")),
                ("result", result.clone())
            ]))
        );
    } else {
        println!("{}", sky::json::stringify(result));
    }
}

fn terminal_error_code(error: &str) -> Option<&str> {
    ((1..=64).contains(&error.len())
        && error
            .bytes()
            .all(|byte| byte == b'_' || byte.is_ascii_uppercase() || byte.is_ascii_digit()))
    .then_some(error)
}

fn terminal_failure_result(
    run: &Path,
    config: &config::ConfigFile,
    check_backend: &str,
    started: Instant,
    error: &str,
) -> JsonValue {
    let (attempts, worker_telemetry) =
        worker_observations(&run.join("stderr.log"), Some(error), |_| {});
    let usage = run_usage(run, &JsonValue::Null, attempts);
    let seconds = started.elapsed().as_secs_f64();
    let mut result = obj(vec![
        ("ok", JsonValue::Bool(false)),
        ("version", s(VERSION)),
        ("submitted", JsonValue::Bool(false)),
        ("applied", JsonValue::Bool(false)),
        ("candidate", JsonValue::Null),
        ("artifacts", s(run.display().to_string())),
        ("seconds", JsonValue::Number(format!("{seconds:.3}"))),
        ("error", s(error)),
        ("model", s(config.model.clone())),
        ("model_source", s(config.model_source)),
        (
            "model_provider",
            s(&config.provider_name),
        ),
        (
            "run_id",
            s(run.file_name().unwrap_or_default().to_string_lossy()),
        ),
        ("check_backend", s(check_backend)),
        ("telemetry_file", s("events.jsonl")),
        ("worker_telemetry", worker_telemetry),
        ("source_changed_without_apply", JsonValue::Null),
        ("usage", usage),
        ("status", s("FAILED")),
    ]);
    if let Some(code) = terminal_error_code(error) {
        util::set_field(&mut result, "error_code", s(code));
    }
    result
}

fn write_terminal_failure(
    run: &Path,
    trace: &Path,
    config: &config::ConfigFile,
    check_backend: &str,
    started: Instant,
    error: &str,
    stdio: bool,
) -> Result<(), String> {
    let result = terminal_failure_result(run, config, check_backend, started, error);
    let written = persist_terminal_failure(run, trace, &result);
    if stdio {
        print_result(&result, true);
    }
    written
}

fn persist_terminal_failure(run: &Path, trace: &Path, result: &JsonValue) -> Result<(), String> {
    let written = save_json(&run.join("RESULT.json"), result);
    let elapsed_ms = match result.get("seconds") {
        Some(JsonValue::Number(seconds)) => seconds
            .parse::<f64>()
            .unwrap_or_default(),
        _ => 0.0,
    } * 1000.0;
    run_event(
        trace,
        "run_done",
        vec![
            ("status", result.get("status").cloned().unwrap_or_else(|| s("FAILED"))),
            ("error_code", result.get("error_code").cloned().unwrap_or(JsonValue::Null)),
            ("submitted", JsonValue::Bool(false)),
            ("applied", JsonValue::Bool(false)),
            ("ok", JsonValue::Bool(false)),
            (
                "usage",
                result
                    .get("usage")
                    .cloned()
                    .unwrap_or(JsonValue::Null),
            ),
            ("elapsed_ms", n(elapsed_ms.round().max(0.0) as u64)),
        ],
    );
    written
}

fn cancellable_preflight<T>(
    run: &Path,
    external: Option<&Path>,
    deadline: Instant,
    probe: impl FnOnce(&std::sync::atomic::AtomicBool) -> Result<T, String>,
) -> Result<T, String> {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{channel, RecvTimeoutError};
    let marker = run.join("cancel");
    let requested = || marker.exists() || external.is_some_and(Path::exists);
    if requested() {
        return Err("CANCELLED".into());
    }
    if Instant::now() >= deadline {
        return Err("DEADLINE_EXCEEDED".into());
    }
    let cancel = AtomicBool::new(false);
    let result = std::thread::scope(|scope| {
        let (finished, wait) = channel::<()>();
        let flag = &cancel;
        scope.spawn(move || {
            while matches!(wait.recv_timeout(Duration::from_millis(25)), Err(RecvTimeoutError::Timeout)) {
                if requested() {
                    flag.store(true, Ordering::Release);
                    break;
                }
            }
        });
        let result = probe(&cancel);
        drop(finished);
        result
    });
    if cancel.load(Ordering::Acquire) || requested() {
        Err("CANCELLED".into())
    } else if Instant::now() >= deadline {
        Err("DEADLINE_EXCEEDED".into())
    } else {
        result
    }
}

const MISSING_TOOL_HINT: &str =
    "Choose a check executable installed in the pinned image, or configure an image containing this tool.";

fn before_worker_usage() -> JsonValue {
    // At admission the worker has not been started. Zero use is known even
    // though there are no per-request usage receipts.
    let mut usage = worker_usage(&JsonValue::Null, 0);
    util::set_field(&mut usage, "state", s("complete"));
    let mut known = Vec::new();
    for field in ["input_tokens", "output_tokens", "cached_input_tokens"] {
        util::set_field(&mut usage, field, n(0));
        known.push((field.to_owned(), n(0)));
    }
    util::set_field(&mut usage, "known_tokens", JsonValue::Object(known));
    usage
}


pub fn run(base: &Path, opts: &Opts) -> Result<(JsonValue, i32), String> {
    if cfg!(windows) && opts.flag("apply") {
        return Err("Windows supports verified candidates only. Rerun without --apply and review the candidate.".into());
    }
    let started = Instant::now();
    let timeout = parse_check_timeout(opts)?;
    let (budget_preset, budget) = parse_budget(opts)?;
    let budget_notice = budget_preset.notice(&budget);
    let project = PathBuf::from(opts.one("project").ok_or("--project is required")?);
    let project =
        fs::canonicalize(&project).map_err(|e| format!("--project does not resolve: {e}"))?;
    let base = fs::canonicalize(base).map_err(|e| format!("--base does not resolve: {e}"))?;
    if project == base || project.starts_with(&base) || base.starts_with(&project) {
        return Err("Project and installation must be disjoint".into());
    }
    let base_config = config::load(&base)?;
    let free_space = util::available_space(&base)?;
    if free_space < 5 * 1024 * 1024 * 1024 {
        return Err(format!(
            "Sky needs at least 5 GiB free on its installation volume ({:.2} GiB available at {})",
            free_space as f64 / 1024_f64.powi(3),
            base.display()
        ));
    }
    let config = match opts.one("model") {
        Some(model) => base_config.with_model(model)?,
        None => base_config,
    };
    let engine = engine::resolve(opts.one("engine"), engine::installed(&base).as_deref())?;

    let task_file = opts.one("task-file");
    let task_stdin = if opts.flag("task-stdin") {
        use std::io::Read;
        if task_file.is_some() || opts.one("task").is_some() || opts.flag("stdio") {
            return Err("Conflicting task input modes".into());
        }
        let mut bytes = Vec::new();
        std::io::stdin()
            .take(4001)
            .read_to_end(&mut bytes)
            .map_err(|_| "Cannot read task input")?;
        Some(decode_task_stdin(&bytes)?)
    } else {
        None
    };
    let task = task_stdin.as_deref().or_else(|| opts.one("task"))
        .map(|text| text.strip_prefix('\u{feff}').unwrap_or(text));
    if task.is_some() == task_file.is_some() {
        return Err("Use exactly one of --task or --task-file".into());
    }
    if opts.flag("stdio") && (config.chatgpt || config.base_url.starts_with("https://")) {
        return Err("Provider installations use their own authenticated transport".into());
    }

    let writes = opts.all("write");
    let creates = opts.all("create");
    let checks = opts.all("check");
    if checks.is_empty() {
        return Err("--check is required".into());
    }
    if checks.len() > selection::MAX_CHECKS {
        return Err(format!(
            "Declare 1-{} acceptance checks",
            selection::MAX_CHECKS
        ));
    }
    let build_files = opts.all("include-build-file");
    let pinned = parse_pinned(opts.one("pinned-check-inputs").unwrap_or("{}"), &build_files)?;
    let scoped = opts.flag("scoped");
    let reads = opts.all("read");
    let input_names = scoped_names(opts, &reads, &writes, task_file, &pinned, scoped)?;
    let selection = selection::select_with(
        &project,
        input_names.as_deref(),
        opts.flag("exclude-media"),
        &build_files,
    )?;
    let scope = selection::validate_scope(&project, &selection, &writes, &creates, scoped)?;

    let commands: Vec<Vec<String>> = checks
        .iter()
        .map(|check| selection::parse_command(check))
        .collect::<Result<_, _>>()?;
    if engine == Engine::Host {
        for argv in &commands {
            host_check_supported(argv)?;
        }
    }

    let (goal, task_text) = match task_file {
        Some(name) => {
            let text = contract::task_file_text(name, &selection, &scope.writable)?;
            let mut goal = format!(
                "Implement the supplied task specification from {} within the sealed writable scope. {}",
                s(name), contract::VERIFY_CANDIDATE
            );
            if let Some(report) = opts.one("workspace-report") {
                goal.push_str(&format!(
                    " Deliver the answer as UTF-8 Markdown at {report}."
                ));
            }
            (goal, text)
        }
        None => {
            let task = task.unwrap();
            selection::validate_task(task)?;
            (contract::inline_goal(task), task)
        }
    };
    let baselines = selection.baselines();
    for (name, expected) in &pinned {
        if scope.writable.contains(name) || baselines.get(name) != Some(expected) {
            return Err("Pinned acceptance inputs changed before snapshot".into());
        }
    }

    // worker_route depends on the installation and environment, not on the run
    // directory. Hoisting it keeps ordinary credential failures outside the
    // post-run_start terminal-evidence protocol entirely.
    let routed = if opts.flag("stdio") {
        None
    } else {
        Some(config.worker_route(&base)?)
    };

    let run = base.join("runs").join(new_run_id()?);
    util::ensure_dir(&run, 0o700)?;
    let public = run.join("project");
    util::ensure_dir(&public, 0o700)?;
    let trace = run.join("events.jsonl");
    util::write_new_unsynced(&trace, b"", 0o600)?;
    let check_backend = match engine {
        Engine::NativeMacos => "macos-seatbelt",
        Engine::Host => "host",
        Engine::Docker | Engine::Podman => "oci",
    };
    sky::live_log::eprint_line(&format!(
        "sky: using model {} (provider: {}, source: {})",
        config.model, config.provider_name, config.model_source
    ));
    if let Some(notice) = &budget_notice {
        sky::live_log::eprint_line(&format!("sky: WARNING: {notice}"));
    }
    let mut run_start_fields = vec![
        ("version", s(VERSION)),
        ("check_backend", s(check_backend)),
        ("apply_requested", JsonValue::Bool(opts.flag("apply"))),
        ("checks", n(commands.len() as u64)),
        ("model", s(&config.model)),
        ("model_provider", s(&config.provider_name)),
        ("model_source", s(config.model_source)),
        ("budget_preset", s(budget_preset.as_str())),
    ];
    if let Some(notice) = &budget_notice {
        run_start_fields.push(("budget_notice", s(notice)));
    }
    run_event(&trace, "run_start", run_start_fields);
    let outcome = (|| -> Result<(JsonValue, i32), String> {
    let snapshot_started = Instant::now();
    run_event(
        &trace,
        "snapshot_start",
        vec![
            ("selected_files", n(selection.files.len() as u64)),
            ("writable_files", n(scope.writable.len() as u64)),
        ],
    );
    let snapshot_result = snapshot_files(&public, &selection);
    phase_done(&trace, "snapshot", snapshot_started, snapshot_result.is_ok());
    snapshot_result?;
    if let Some(name) = task_file {
        if baselines.get(name) != selection.files.get(name).map(|v| &v.sha256) {
            return Err("Task file changed during snapshot".into());
        }
        util::save_json_unsynced(
            &run.join("TASK-INPUT.json"),
            &contract::task_input_document(name, &baselines[name]),
        )?;
    }
    let baseline_pairs: Vec<(String, String)> = baselines
        .iter()
        .map(|(name, sha)| (name.clone(), sha.clone()))
        .collect();
    util::save_json_unsynced(
        &run.join("SELECTION.json"),
        &contract::selection_document(&project, &baseline_pairs, selection.snapshot_scope(), &commands, engine),
    )?;

    let docs = contract::build_with_budget(
        &selection.names(),
        &scope.writable,
        &commands,
        timeout,
        task.unwrap_or(&goal),
        task_file.unwrap_or("user"),
        &goal,
        budget.clone(),
    )?;
    util::save_json_unsynced(&run.join("draft.json"), &docs.draft.to_json_value())?;
    util::save_json_unsynced(&run.join("operator.json"), &docs.policy.to_json_value())?;
    let seal_started = Instant::now();
    run_event(&trace, "seal_start", vec![]);
    let sealed_result = contract::seal(&public, &docs, &baselines);
    phase_done(&trace, "seal", seal_started, sealed_result.is_ok());
    let sealed = sealed_result?;
    util::write_new_unsynced(&run.join("task.contract"), sealed.as_bytes(), 0o600)?;
    let cancel_path = opts
        .one("cancel-file")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("SKY_CANCEL_FILE").map(PathBuf::from));
    let run_deadline = started
        + Duration::from_secs(budget.seconds.saturating_add(30).max(MAX_RUN_SECONDS));
    if matches!(engine, Engine::Podman | Engine::Docker) && docs.policy.checks.iter()
        .any(|row| !sky::builtin_check::supported(&row.argv))
    {
        let paths = sky::command::CommandPaths {
            workspace: public.clone(),
            scratch: run.clone(),
            extra_read: Vec::new(),
        };
        let observed = Instant::now();
        let preflight = cancellable_preflight(&run, cancel_path.as_deref(), run_deadline, |cancel| {
            sky::container_engine::missing_check_executable(
                &docs.policy.checks, &paths, cancel,
                sky::model_client::Deadline::At(run_deadline), &base.join("runtime/engine.json"),
            )
        });
        phase_done(&trace, "check_preflight", observed, matches!(preflight, Ok(None)));
        let failure = match preflight {
            Ok(None) => None,
            Ok(Some(row)) => {
                let code = sky::checks::CHECK_EXECUTABLE_MISSING;
                let mut result = terminal_failure_result(&run, &config, check_backend, started, code);
                util::set_field(&mut result, "check_id", s(&row.id));
                util::set_field(&mut result, "executable", s(&row.argv[0]));
                util::set_field(&mut result, "next_step", s(MISSING_TOOL_HINT));
                run_event(&trace, "check_executable_missing", vec![
                    ("check_id", s(&row.id)), ("executable", s(&row.argv[0])),
                    ("stage", s("preflight")),
                ]);
                Some((result, 1))
            }
            Err(reason) => {
                let (code, status, exit) = match reason.as_str() {
                    "CANCELLED" => ("CANCELLED", "CANCELLED", 2),
                    "DEADLINE_EXCEEDED" | "BUDGET_EXHAUSTED" => ("DEADLINE_EXCEEDED", "TIMEOUT", 2),
                    "CHECK_TIMEOUT" => ("CHECK_TIMEOUT", "TIMEOUT", 1),
                    _ => ("CHECK_BACKEND_FAILED", "FAILED", 1),
                };
                let mut result = terminal_failure_result(&run, &config, check_backend, started, code);
                util::set_field(&mut result, "status", s(status));
                if code == "CHECK_BACKEND_FAILED" {
                    util::set_field(&mut result, "error", s(reason));
                    util::set_field(&mut result, "next_step", s("Run sky doctor and verify the configured OCI engine and image."));
                }
                Some((result, exit))
            }
        };
        if let Some((mut result, exit)) = failure {
            util::set_field(&mut result, "usage", before_worker_usage());
            let written = persist_terminal_failure(&run, &trace, &result);
            print_result(&result, opts.flag("stdio"));
            written?;
            return Ok((result, exit));
        }
    }

    let mut request = contract::request_with_budget(task_text, &budget);
    if let Some(control) = opts.one("parent-feedback-control") {
        if !cfg!(feature = "study-parent-feedback") {
            return Err("Build sky-rs with study-parent-feedback".into());
        }
        let folder = Path::new(control);
        let held = sky::native_fs::Root::open(folder)?;
        if !folder.starts_with(base.join("runs")) {
            return Err("Invalid parent feedback directory".into());
        }
        let channel = obj(vec![
            ("schema", n(1)),
            ("run", s(run.display().to_string())),
            ("state", s(run.join("state").display().to_string())),
        ]);
        held.create(
            "PARENT-CHANNEL.json",
            sky::json::stringify(&channel).as_bytes(),
            0o600,
        )?;
        util::set_field(&mut request, "parent_feedback", JsonValue::Bool(true));
    }
    util::save_json_unsynced(&run.join("request.json"), &request)?;
    let (worker_config, bridge) = if opts.flag("stdio") {
        let bridge = super::provider::Bridge::relay(run.join("relay"), &config.model)?;
        let mut worker = config.clone();
        worker.base_url = bridge.url.clone();
        worker.api_key_env = "SKY_WORKER_ROUTE_TOKEN".into();
        (worker, Some(bridge))
    } else {
        routed.expect("non-stdio worker route was prepared before run creation")
    };
    util::write_new_unsynced(
        &run.join("config.json"),
        worker_config.text().as_bytes(),
        0o600,
    )?;

    if let Some(active) = &bridge {
        active.trace.set(trace.clone()).map_err(|_| "Provider trace already set")?;
    }
    let (exit_code, timed_out, cancelled) = spawn_worker(
        &run,
        &trace,
        &config.api_key_env,
        bridge.as_ref(),
        engine,
        &base,
        cancel_path.as_deref(),
        run_deadline,
    )?;
    drop(bridge);
    let interruption = if timed_out {
        Some("DEADLINE_EXCEEDED")
    } else if cancelled {
        Some("CANCELLED")
    } else {
        None
    };
    let response = match read_response(&run) {
        Ok(value) => value,
        Err(error) if error == "OUTPUT_LIMIT" => obj(vec![
            ("ok", JsonValue::Bool(false)),
            ("error", s("OUTPUT_LIMIT")),
            ("turns", JsonValue::Array(Vec::new())),
        ]),
        Err(_) => obj(vec![
            ("ok", JsonValue::Bool(false)),
            ("error", s("NATIVE_OUTPUT_UNAVAILABLE")),
            ("turns", JsonValue::Array(Vec::new())),
        ]),
    };

    let verification = if interruption.is_none() && exit_code == Some(0) {
        completed_verification(&response, &docs.check_ids)
    } else {
        None
    };
    let mut ok = verification.is_some();
    let mut error: Option<String> = interruption.map(str::to_string).or_else(|| {
        response
            .get("error")
            .and_then(JsonValue::as_str)
            .map(str::to_string)
    });
    let mut error_code = None;
    if !ok && error.as_deref() == Some("TOOL_FAILED") && check_backend_failed(&response) {
        error_code = Some("CHECK_BACKEND_FAILED");
    }
    let mut receipt: Option<receipt::Receipt> = None;
    let mut writable_snaps = BTreeMap::new();
    if let Some(verification) = verification {
        match validate_verified(
            &run,
            &response,
            verification,
            &selection,
            &scope.writable,
            &scope.creates,
            &docs.check_ids,
        ) {
            Ok((value, snaps)) => {
                receipt = Some(value);
                writable_snaps = snaps;
            }
            Err(failure) => {
                ok = false;
                error = Some(format!("CANDIDATE_INVALIDATED: {failure}"));
            }
        }
    }
    let mut status = match error.as_deref() {
        Some("CANCELLED") => Some("CANCELLED"),
        Some("DEADLINE_EXCEEDED" | "CHECK_TIMEOUT") => Some("TIMEOUT"),
        _ => None,
    };
    let handoff = if !ok && error.as_deref() == Some("SESSION_TERMINAL") {
        accepted_handoff(&response)
    } else {
        None
    };
    if let Some((reason, _)) = handoff {
        status = Some(reason);
        error = Some(reason.into());
    }
    let mut checks_exceeded = Vec::new();
    if !ok && error.as_deref().is_none_or(|code| code == "INCOMPLETE_SUBMISSION") {
        checks_exceeded = timed_out_checks(&response, &docs.check_ids);
        if checks_exceeded.is_empty() {
            status = Some("INCOMPLETE_SUBMISSION");
            if error.is_none() {
                error = Some(
                    "INCOMPLETE_SUBMISSION: worker did not complete all acceptance checks".into(),
                );
            }
        } else {
            error = Some("CHECK_TIMEOUT".into());
            status = Some("TIMEOUT");
        }
    }

    let mut applied = false;
    let mut apply_error = None;
    if ok && opts.flag("apply") {
        match receipt::apply(
            &project,
            &run,
            &writable_snaps,
            &selection,
            receipt.as_ref().unwrap(),
            &scope.writable,
            &scope.creates,
        ) {
            Ok(()) => {
                applied = true;
            }
            Err(failure) => apply_error = Some(failure),
        }
    }

    let mut failed_checks = FailedChecks::new(&docs.check_ids);
    let (attempts, worker_telemetry) =
        worker_observations(&run.join("stderr.log"), error.as_deref(), |event| {
            if !ok {
                failed_checks.observe_live(event);
            }
        });
    let usage = run_usage(&run, &response, attempts);
    let source_changed = if applied {
        JsonValue::Bool(false)
    } else {
        sky::native_fs::Root::open(&project)
            .and_then(|root| selection.source_change(&project, &root, &scope.creates))
            .map(|change| JsonValue::Bool(change.is_some()))
            .unwrap_or(JsonValue::Null)
    };
    let seconds = started.elapsed().as_secs_f64();
    let candidate = run.join("state/prepared/workspace");
    let result_ok = ok && apply_error.is_none();
    let status = status.unwrap_or(if result_ok { "DONE" } else { "FAILED" });
    let mut result = obj(vec![
        ("ok", JsonValue::Bool(result_ok)),
        ("status", s(status)),
        ("version", s(VERSION)),
        ("submitted", JsonValue::Bool(ok)),
        ("applied", JsonValue::Bool(applied)),
        (
            "candidate",
            if ok {
                s(candidate.display().to_string())
            } else {
                JsonValue::Null
            },
        ),
        ("artifacts", s(run.display().to_string())),
        ("seconds", JsonValue::Number(format!("{seconds:.3}"))),
        ("error", opt_s(apply_error.as_deref().or(error.as_deref()))),
        ("model", s(config.model.clone())),
        ("model_source", s(config.model_source)),
        (
            "model_provider",
            s(&config.provider_name),
        ),
        ("budget_preset", s(budget_preset.as_str())),
        (
            "run_id",
            s(run.file_name().unwrap_or_default().to_string_lossy()),
        ),
        ("check_backend", s(check_backend)),
        ("telemetry_file", s("events.jsonl")),
        ("worker_telemetry", worker_telemetry),
        ("source_changed_without_apply", source_changed),
        ("usage", usage),
    ]);
    if let Some(notice) = &budget_notice {
        util::set_field(&mut result, "budget_notice", s(notice));
    }
    if let Some((_, text)) = handoff {
        util::set_field(&mut result, "handoff_text", s(text));
    }
    if error.as_deref() == Some(sky::checks::CHECK_EXECUTABLE_MISSING) {
        error_code = Some(sky::checks::CHECK_EXECUTABLE_MISSING);
        let diagnostic = result.get("worker_telemetry").and_then(|v| v.get("diagnostic"));
        // Accept only the check/tool pair declared by this sealed contract.
        if let Some(row) = docs.policy.checks.iter().find(|row| {
            diagnostic.and_then(|v| v.get("check_id")).and_then(JsonValue::as_str) == Some(&row.id)
                && diagnostic.and_then(|v| v.get("executable")).and_then(JsonValue::as_str)
                    == row.argv.first().map(String::as_str)
        }) {
            util::set_field(&mut result, "check_id", s(&row.id));
            util::set_field(&mut result, "executable", s(&row.argv[0]));
        }
        util::set_field(&mut result, "next_step", s(MISSING_TOOL_HINT));
    }
    if ok && apply_error.is_none()
        && let Some(report) = opts.one("workspace-report")
        && writable_snaps.contains_key(report)
    {
        let directory = if applied { &project } else { &candidate };
        util::set_field(&mut result, "report", s(directory.join(report).display().to_string()));
    }
    if let Some(code) = error_code.or_else(|| apply_error.as_deref().or(error.as_deref()).and_then(|message| terminal_error_code(message.split(':').next()?))) {
        util::set_field(&mut result, "error_code", s(code));
        if code == "CHECK_BACKEND_FAILED" {
            util::set_field(
                &mut result,
                "next_step",
                s("Run sky doctor and inspect check_start/check_done in the run events."),
            );
        }
    }
    if ok {
        if let Some(receipt) = &receipt {
            util::set_field(
                &mut result,
                "candidate_revision",
                s(receipt.revision.clone()),
            );
            util::set_field(
                &mut result,
                "candidate_receipt_sha256",
                s(receipt.sha256.clone()),
            );
        }
        let changed = scope.writable.iter().filter(|name| {
            selection.files.get(*name).map(|file| &file.sha256)
                != writable_snaps.get(*name).map(|file| &file.sha256)
        }).count();
        util::set_field(&mut result, "changed_file_count", n(changed as u64));
        if let Some(verification) = verification {
            let rows = verification
                .get("checks")
                .and_then(JsonValue::as_array)
                .into_iter()
                .flatten()
                .map(|check| {
                    obj(vec![
                        (
                            "id",
                            check.get("id").cloned().unwrap_or(JsonValue::Null),
                        ),
                        (
                            "passed",
                            check.get("passed").cloned().unwrap_or(JsonValue::Null),
                        ),
                    ])
                })
                .collect();
            util::set_field(&mut result, "checks", JsonValue::Array(rows));
        }
    }
    if !ok {
        if let Some(check) = failed_checks.last(&response) {
            util::set_field(&mut result, "last_failed_check", check);
        }
    }
    if !checks_exceeded.is_empty() {
        util::set_field(
            &mut result,
            "timed_out_checks",
            JsonValue::Array(checks_exceeded.iter().map(|id| s(id.clone())).collect()),
        );
    }
    if let Some(name) = task_file {
        util::set_field(&mut result, "task_input_sha256", s(baselines[name].clone()));
    }
    if result_ok && result.get("report").is_some()
        && let Some(key) = super::work::record_key(opts, &base, &project, &config, engine, &selection, &result)
    {
        util::set_field(&mut result, "work_reuse_key_v1", s(key));
    }
    save_json(&run.join("RESULT.json"), &result)?;
    run_event(
        &trace,
        "run_done",
        vec![
            ("status", s(status)),
            ("error_code", result.get("error_code").cloned().unwrap_or(JsonValue::Null)),
            ("submitted", JsonValue::Bool(ok)),
            ("applied", JsonValue::Bool(applied)),
            ("ok", JsonValue::Bool(result_ok)),
            (
                "usage",
                result
                    .get("usage")
                    .cloned()
                    .unwrap_or(JsonValue::Null),
            ),
            (
                "elapsed_ms",
                n((seconds * 1000.0).round().max(0.0) as u64),
            ),
        ],
    );
    print_result(&result, opts.flag("stdio"));
    let code = if interruption.is_some() {
        2
    } else if result.get("ok") == Some(&JsonValue::Bool(true)) {
        0
    } else {
        1
    };
    Ok((result, code))
    })();

    match outcome {
        Ok(value) => Ok(value),
        Err(error) => {
            // beta/sky.py can orphan a run when provider setup or another
            // mid-run operation fails after run_start. This port intentionally
            // improves on Python: once run_start exists, a fallible exit still
            // writes the same terminal RESULT.json/run_done shape before the
            // caller receives the error.
            if let Err(terminal) = write_terminal_failure(
                &run,
                &trace,
                &config,
                check_backend,
                started,
                &error,
                opts.flag("stdio"),
            ) {
                return Err(format!(
                    "{error}; terminal evidence could not be written: {terminal}"
                ));
            }
            Err(error)
        }
    }
}

/// Expand only input-selection options from the exact policy admitted by the parent.
pub(super) fn expand_mcp_inputs(opts: &mut Opts) -> Result<(), String> {
    let (path, sha) = match (opts.one("mcp-input-policy"), opts.one("mcp-input-policy-sha256")) {
        (None, None) => return Ok(()),
        (Some(path), Some(sha)) => (path, sha),
        _ => return Err("Missing MCP input policy or digest".into()),
    };
    let bytes = sky::contract::read_control_file(Path::new(path))?;
    if sky::sha256::hex(bytes.as_bytes()) != sha {
        return Err("MCP input policy digest mismatch".into());
    }
    let raw = util::parse_json(&bytes)?;
    raw.as_object().ok_or("Invalid MCP input policy")?;
    for (field, flag) in [("scoped_inputs", "read"), ("include_build_files", "include-build-file")] {
        if let Some(value) = raw.get(field) {
            let names = value.as_array().ok_or("Invalid MCP input list")?.iter()
                .map(|row| row.as_str().map(str::to_owned).ok_or("Invalid MCP input path"))
                .collect::<Result<Vec<_>, _>>()?;
            opts.values.insert(flag.into(), names);
            if field == "scoped_inputs" {
                opts.flags.insert("scoped".into());
            }
        }
    }
    if let Some(pins) = raw.get("check_inputs") {
        opts.values.insert("pinned-check-inputs".into(), vec![sky::json::stringify(pins)]);
    }
    if raw.get("exclude_media").and_then(JsonValue::as_bool) == Some(true) {
        opts.flags.insert("exclude-media".into());
    }
    Ok(())
}

fn parse_pinned(text: &str, build_files: &[String]) -> Result<BTreeMap<String, String>, String> {
    let value = util::parse_json(text)?;
    let fields = value
        .as_object()
        .ok_or("Invalid pinned acceptance inputs")?;
    let mut pinned = BTreeMap::new();
    for (name, hash) in fields {
        selection::validate_input(name, build_files.contains(name))?;
        pinned.insert(
            name.clone(),
            hash.as_str()
                .ok_or("Invalid pinned acceptance inputs")?
                .to_string(),
        );
    }
    Ok(pinned)
}

fn scoped_names(
    opts: &Opts,
    reads: &[String],
    writes: &[String],
    task_file: Option<&str>,
    pinned: &BTreeMap<String, String>,
    scoped: bool,
) -> Result<Option<Vec<String>>, String> {
    let manifest = opts.one("scoped-input-manifest");
    if !scoped {
        if !reads.is_empty() || manifest.is_some() {
            return Err("--read requires --scoped".into());
        }
        return Ok(None);
    }
    let mut names: Vec<String> = reads.to_vec();
    if let Some(path) = manifest {
        let value = util::read_json(Path::new(path), 1_048_576)?;
        let rows = value.as_array().ok_or("Invalid scoped input manifest")?;
        for row in rows {
            names.push(
                row.as_str()
                    .ok_or("Invalid scoped input manifest")?
                    .to_string(),
            );
        }
    }
    if let Some(name) = task_file {
        names.push(name.to_string());
    }
    names.extend(writes.iter().cloned());
    names.extend(pinned.keys().cloned());
    names.sort();
    names.dedup();
    Ok(Some(names))
}

fn snapshot_files(
    public: &Path,
    selection: &Selection,
) -> Result<(), String> {
    let mut parents = BTreeSet::new();
    for name in selection.files.keys() {
        let target = public.join(name);
        if let Some(parent) = target.parent() {
            if parent != public {
                parents.insert(parent.to_path_buf());
            }
        }
    }
    for parent in &parents {
        util::ensure_dir(parent, 0o755)?;
    }

    let entries: Vec<_> = selection.files.iter().collect();
    if entries.len() < 16 {
        for (name, snapshot) in entries {
            let target = public.join(name);
            let mode = 0o644 | (snapshot.mode & 0o111);
            util::write_new_snapshot(&target, &snapshot.bytes, mode)?;
        }
        return Ok(());
    }

    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .clamp(1, 8);
    std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for chunk in entries.chunks(entries.len().div_ceil(workers)) {
            handles.push(scope.spawn(move || {
                for (name, snapshot) in chunk {
                    let target = public.join(name);
                    let mode = 0o644 | (snapshot.mode & 0o111);
                    util::write_new_snapshot(&target, &snapshot.bytes, mode)?;
                }
                Ok::<(), String>(())
            }));
        }
        let mut first_err: Option<String> = None;
        for handle in handles {
            match handle.join() {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    if first_err.is_none() {
                        first_err = Some(e);
                    }
                }
                Err(_) => {
                    if first_err.is_none() {
                        first_err = Some("snapshot worker panicked".to_string());
                    }
                }
            }
        }
        first_err.map_or(Ok(()), Err)
    })
}

fn configured_python(base: &Path) -> Result<Option<PathBuf>, String> {
    let file = base.join("runtime/python.path");
    let Some((bytes, _)) = util::read_operator_file(&file, 8192)? else {
        return Ok(None);
    };
    let text = std::str::from_utf8(&bytes).map_err(|_| format!("Invalid UTF-8 in {}", file.display()))?;
    let mut lines = text.lines();
    let path = lines.next().filter(|s| !s.is_empty() && lines.next().is_none())
        .ok_or_else(|| format!("Invalid configured Python path in {}", file.display()))?;
    Ok(Some(sky::command::checked_python(Path::new(path))?.to_owned()))
}

fn spawn_worker(
    run: &Path,
    events: &Path,
    key_env: &str,
    bridge: Option<&super::provider::Bridge>,
    engine: Engine,
    base: &Path,
    external_cancel: Option<&Path>,
    deadline: Instant,
) -> Result<(Option<i32>, bool, bool), String> {
    if Instant::now() >= deadline {
        return Ok((None, true, false));
    }
    if run.join("cancel").exists() || external_cancel.is_some_and(Path::exists) {
        return Ok((None, false, true));
    }
    let exe =
        std::env::current_exe().map_err(|e| format!("cannot resolve sky-rs executable: {e}"))?;
    let stdout = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(run.join("stdout.json"))
        .map_err(|e| format!("cannot create stdout.json: {e}"))?;
    let stderr = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(run.join("stderr.log"))
        .map_err(|e| format!("cannot create stderr.log: {e}"))?;
    let mut command = Command::new(exe);
    command
        .arg("__model-worker")
        .arg("--run")
        .arg(run)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::from(stderr));
    for name in [
        "PATH",
        "HOME",
        "USER",
        "LOGNAME",
        "TMPDIR",
        "TMP",
        "TEMP",
        "LANG",
        "LC_ALL",
        "TZ",
        "XDG_RUNTIME_DIR",
        "SystemRoot",
        "USERPROFILE",
        "SKY_STATUS_FILE",
    ] {
        if name == key_env {
            continue;
        }
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    command.env("SKY_RUN_EVENTS", events);
    if let Some(bridge) = bridge {
        command.env("SKY_WORKER_ROUTE_TOKEN", &bridge.token);
    } else {
        return Err("Missing isolated worker route".into());
    }
    if engine == Engine::NativeMacos {
        command.env("SKY_NATIVE_SANDBOX", "1");
    }
    if engine == Engine::Host {
        command.env("SKY_HOST_CHECKS", "1");
    }
    if matches!(engine, Engine::Docker | Engine::Podman) {
        command.env("SKY_STANDALONE_OCI", base.join("runtime/engine.json"));
    }
    if matches!(engine, Engine::NativeMacos | Engine::Host) {
        if let Some(python) = configured_python(base)? {
            let variable = if engine == Engine::NativeMacos {
                "SKY_STANDALONE_PYTHON"
            } else {
                "SKY_NATIVE_PYTHON"
            };
            command.env(variable, python);
        }
    }
    let child = command
        .spawn()
        .map_err(|e| format!("cannot start model worker: {e}"))?;
    let cancel_file = run.join("state/cancel");
    let cancel_source = run.join("cancel");
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        let mut waiter = sky::child_exit::ChildExit::start(child);
        let mut poll_ms = 2u64;
        loop {
            if let Some(status) = waiter
                .wait_within(Duration::ZERO, || {})
                .map_err(|e| format!("cannot wait for model worker: {e}"))?
            {
                return Ok((status.code(), false, false));
            }
            if Instant::now() >= deadline {
                terminate(&mut waiter, &cancel_file);
                return Ok((None, true, false));
            }
            if cancel_source.exists() || external_cancel.is_some_and(Path::exists) {
                terminate(&mut waiter, &cancel_file);
                return Ok((None, false, true));
            }
            // Exit-aware wait in place of the poll sleep: identical 2..=25 ms
            // backoff cadence, immediate wake when the worker exits.
            if let Some(status) = waiter
                .wait_within(Duration::from_millis(poll_ms), || {})
                .map_err(|e| format!("cannot wait for model worker: {e}"))?
            {
                return Ok((status.code(), false, false));
            }
            poll_ms = (poll_ms * 2).min(25);
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let mut child = child;
        let mut poll_ms = 2u64;
        loop {
            match child
                .try_wait()
                .map_err(|e| format!("cannot wait for model worker: {e}"))?
            {
                Some(status) => return Ok((status.code(), false, false)),
                None => {}
            }
            if Instant::now() >= deadline {
                terminate(&mut child, &cancel_file);
                return Ok((None, true, false));
            }
            if cancel_source.exists() || external_cancel.is_some_and(Path::exists) {
                terminate(&mut child, &cancel_file);
                return Ok((None, false, true));
            }
            std::thread::sleep(Duration::from_millis(poll_ms));
            poll_ms = (poll_ms * 2).min(25);
        }
    }
}

fn ordinary_single_link(path: &Path) -> bool {
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return false;
    };
    if !metadata.file_type().is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        metadata.nlink() == 1
    }
    #[cfg(not(unix))]
    {
        // Stable Windows metadata cannot expose the link count without an
        // unsafe BY_HANDLE_FILE_INFORMATION query, which this binary forbids.
        true
    }
}

fn write_cancel_marker(cancel: &Path) -> bool {
    ordinary_single_link(cancel) && fs::write(cancel, b"1").is_ok()
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn terminate(waiter: &mut sky::child_exit::ChildExit, cancel: &Path) {
    use rustix::process::Signal;

    let grace_until = Instant::now() + Duration::from_secs(25);
    let mut signalled = false;
    while Instant::now() < grace_until {
        match waiter.wait_within(Duration::ZERO, || {}) {
            Ok(Some(_)) => return,
            Ok(None) => {}
            Err(_) => break,
        }
        if !signalled && write_cancel_marker(cancel) {
            signalled = true;
        }
        match waiter.wait_within(Duration::from_millis(50), || {}) {
            Ok(Some(_)) => return,
            Ok(None) => {}
            Err(_) => break,
        }
    }
    waiter.signal(Signal::TERM);
    if matches!(waiter.wait_within(Duration::from_secs(20), || {}), Ok(Some(_))) {
        return;
    }
    waiter.signal(Signal::KILL);
    let _ = waiter.reap();
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn wait_for_child(child: &mut std::process::Child, timeout: Duration) -> bool {
    let until = Instant::now() + timeout;
    while Instant::now() < until {
        if let Ok(Some(_)) = child.try_wait() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    matches!(child.try_wait(), Ok(Some(_)))
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn terminate(child: &mut std::process::Child, cancel: &Path) {
    let grace_until = Instant::now() + Duration::from_secs(25);
    let mut signalled = false;
    while Instant::now() < grace_until {
        if let Ok(Some(_)) = child.try_wait() {
            return;
        }
        if !signalled && write_cancel_marker(cancel) {
            signalled = true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    if matches!(child.try_wait(), Ok(Some(_))) {
        return;
    }
    #[cfg(unix)]
    let _ = rustix::process::kill_process(
        rustix::process::Pid::from_child(child),
        rustix::process::Signal::TERM,
    );
    #[cfg(not(unix))]
    let _ = child.kill();
    if wait_for_child(child, Duration::from_secs(20)) {
        return;
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn read_response(run: &Path) -> Result<JsonValue, String> {
    // The worker emits at most 4 MiB of JSON plus one trailing newline; the
    // dedicated parser budget covers exactly the legal emit contract, so a
    // well-formed large response is parsed rather than misclassified.
    let text = util::read_text(&run.join("stdout.json"), 4_194_304 + 1)?;
    if text.len() > sky::json::MAX_WORKER_OUTPUT_JSON_BYTES {
        return Err("OUTPUT_LIMIT".into());
    }
    sky::json::parse_worker_output(&text)
}

fn json_truthy(value: &JsonValue) -> bool {
    match value {
        JsonValue::Null => false,
        JsonValue::Bool(value) => *value,
        JsonValue::Number(value) => value.parse::<f64>().is_ok_and(|number| number != 0.0),
        JsonValue::String(value) => !value.is_empty(),
        JsonValue::Array(value) => !value.is_empty(),
        JsonValue::Object(value) => !value.is_empty(),
    }
}

fn completed_verification<'a>(
    response: &'a JsonValue,
    check_ids: &[String],
) -> Option<&'a JsonValue> {
    if response.get("error").is_some_and(json_truthy) {
        return None;
    }
    let turns = response.get("turns")?.as_array()?;
    let last = turns.last()?;
    if last
        .get("error")
        .is_some_and(|error| !matches!(error, JsonValue::Null))
    {
        return None;
    }
    let calls = last.get("tool_calls")?.as_array()?;
    let results = last.get("tool_results")?.as_array()?;
    if calls.is_empty()
        || calls.len() != results.len()
        || !results
            .iter()
            .all(|result| result.get("ok") == Some(&JsonValue::Bool(true)))
    {
        return None;
    }
    let call = calls.last()?;
    let result = results.last()?;
    if call.get("name").and_then(JsonValue::as_str) != Some("code_verify")
        || call
            .get("arguments")
            .and_then(|arguments| arguments.get("complete"))
            != Some(&JsonValue::Bool(true))
        || result.get("id") != call.get("id")
    {
        return None;
    }
    let checks = result.get("checks")?.as_array()?;
    if checks
        .iter()
        .any(|check| check.get("id").and_then(JsonValue::as_str).is_none())
    {
        return None;
    }
    let observed: BTreeSet<&str> = checks
        .iter()
        .filter_map(|check| check.get("id").and_then(JsonValue::as_str))
        .collect();
    let expected: BTreeSet<&str> = check_ids.iter().map(String::as_str).collect();
    if observed != expected
        || !checks
            .iter()
            .all(|check| check.get("passed") == Some(&JsonValue::Bool(true)))
    {
        return None;
    }
    Some(result)
}

fn verification_matches_receipt(verification: &JsonValue, revision: &str) -> bool {
    verification.get("revision").and_then(JsonValue::as_str) == Some(revision)
        && verification
            .get("checks")
            .and_then(JsonValue::as_array)
            .is_some_and(|checks| {
                checks.iter().all(|check| {
                    check.get("revision").and_then(JsonValue::as_str) == Some(revision)
                })
            })
}

/// Only an acknowledged terminal call can publish a worker message to the parent.
fn accepted_handoff(response: &JsonValue) -> Option<(&'static str, &str)> {
    let turn = response.get("turns")?.as_array()?.last()?;
    let calls = turn.get("tool_calls")?.as_array()?;
    let results = turn.get("tool_results")?.as_array()?;
    calls.iter().zip(results).find_map(|(call, result)| {
        let id = call.get("id")?.as_str()?;
        let args = call.get("arguments")?;
        if call.get("name")?.as_str()? != "code_task" || result.get("id")?.as_str()? != id
            || !result.get("ok")?.as_bool()? {
            return None;
        }
        let status = match (args.get("action")?.as_str()?, result.get("status")?.as_str()?) {
            ("request_context", "needs_context") => "NEEDS_CONTEXT",
            ("blocked", "blocked") => "BLOCKED",
            _ => return None,
        };
        let text = result.get("text")?.as_str()?;
        if text != args.get("text")?.as_str()? || text.is_empty()
            || text.chars().count() > sky::session::MAX_HANDOFF_TEXT_CHARS {
            return None;
        }
        Some((status, text))
    })
}

fn check_backend_failed(response: &JsonValue) -> bool {
    response
        .get("turns")
        .and_then(JsonValue::as_array)
        .and_then(|turns| turns.last())
        .and_then(|turn| turn.get("tool_results"))
        .and_then(JsonValue::as_array)
        .is_some_and(|results| {
            results.iter().any(|result| {
                result.get("code").and_then(JsonValue::as_str) == Some("CHECK_BACKEND_FAILED")
            })
        })
}

fn validate_verified(
    run: &Path,
    response: &JsonValue,
    verification: &JsonValue,
    selection: &Selection,
    writable: &[String],
    creates: &[String],
    check_ids: &[String],
) -> Result<
    (
        receipt::Receipt,
        BTreeMap<String, sky::native_fs::FileSnapshot>,
    ),
    String,
> {
    let receipt = receipt::load(&run.join("state"))?;
    if receipt::last_verification_revision(response) != Some(receipt.revision.as_str())
        || !verification_matches_receipt(verification, &receipt.revision)
    {
        return Err("Candidate receipt does not match the acceptance revision".into());
    }
    let observed = receipt::last_check_ids(response);
    if observed != check_ids.iter().cloned().collect() {
        return Err("Acceptance checks differ from the sealed selection".into());
    }
    if receipt.files.keys().any(|name| !selection.files.contains_key(name) && !creates.contains(name)) {
        return Err("Candidate contains a file outside the selected paths and create grants".into());
    }
    for (name, baseline) in selection.baselines() {
        if !writable.contains(&name) && receipt.files.get(&name) != Some(&baseline) {
            return Err(format!("Candidate changed read-only input: {name}"));
        }
    }
    let candidate = run.join("state/prepared/workspace");
    if !candidate.is_dir() {
        return Err("Candidate workspace missing".into());
    }
    let snaps = receipt.capture(&candidate, writable)?;
    Ok((receipt, snaps))
}

fn visit_verified_checks(response: &JsonValue, mut visit: impl FnMut(&JsonValue)) {
    for turn in response
        .get("turns")
        .and_then(JsonValue::as_array)
        .into_iter()
        .flatten()
    {
        let calls = turn.get("tool_calls").and_then(JsonValue::as_array);
        let results = turn.get("tool_results").and_then(JsonValue::as_array);
        let (Some(calls), Some(results)) = (calls, results) else {
            continue;
        };
        for (call, result) in calls.iter().zip(results.iter()) {
            let Some(call_id) = call.get("id").and_then(JsonValue::as_str) else { continue };
            if call.get("name").and_then(JsonValue::as_str) != Some("code_verify")
                || result.get("id").and_then(JsonValue::as_str) != Some(call_id)
                || result.get("ok") != Some(&JsonValue::Bool(true))
            {
                continue;
            }
            for check in result
                .get("checks")
                .and_then(JsonValue::as_array)
                .into_iter()
                .flatten()
            {
                visit(check);
            }
        }
    }
}

fn timed_out_checks(response: &JsonValue, check_ids: &[String]) -> Vec<String> {
    let mut latest = BTreeMap::new();
    visit_verified_checks(response, |check| {
        if let Some(id) = check.get("id").and_then(JsonValue::as_str) {
            let timed_out = check.get("passed") == Some(&JsonValue::Bool(false))
                && check.get("command").and_then(|cmd| cmd.get("timed_out")) == Some(&JsonValue::Bool(true));
            latest.insert(id.to_string(), timed_out);
        }
    });
    check_ids
        .iter()
        .filter(|id| latest.get(*id) == Some(&true))
        .cloned()
        .collect()
}

// Keep at most one unresolved failure per sealed check, in observation order.
struct FailedChecks<'a> {
    required: &'a [String],
    failures: Vec<(&'a str, i32)>,
    saw_live_attempt: bool,
}

impl<'a> FailedChecks<'a> {
    fn new(required: &'a [String]) -> Self {
        Self { required, failures: Vec::new(), saw_live_attempt: false }
    }

    fn observe(&mut self, id: &str, failed_exit: Option<i32>) -> bool {
        let Some(id) = self.required.iter().find(|required| required.as_str() == id) else {
            return false;
        };
        self.failures.retain(|(previous, _)| *previous != id.as_str());
        if let Some(code) = failed_exit {
            self.failures.push((id.as_str(), code));
        }
        true
    }

    fn observe_live(&mut self, event: &JsonValue) {
        let Some(id) = event.get("id").and_then(JsonValue::as_str) else { return };
        let failed_exit = match event.get("event").and_then(JsonValue::as_str) {
            Some("check_start" | "check_error") => None,
            Some("check_done") => event.get("exit_code").and_then(JsonValue::as_i64)
                .and_then(|code| i32::try_from(code).ok())
                .filter(|code| *code != 0 || event.get("timed_out").and_then(JsonValue::as_bool) == Some(true)),
            _ => return,
        };
        self.saw_live_attempt |= self.observe(id, failed_exit);
    }

    fn last(mut self, response: &JsonValue) -> Option<JsonValue> {
        // A terminal worker can stop before its latest turn reaches stdout.
        if !self.saw_live_attempt {
            visit_verified_checks(response, |check| {
                if let Some(id) = check.get("id").and_then(JsonValue::as_str) {
                    let failed_exit = check.get("command").and_then(|cmd| cmd.get("exit_code"))
                        .and_then(JsonValue::as_i64).and_then(|code| i32::try_from(code).ok())
                        .filter(|_| check.get("passed").and_then(JsonValue::as_bool) == Some(false));
                    self.observe(id, failed_exit);
                }
            });
        }
        let (id, code) = self.failures.last()?;
        Some(obj(vec![("id", s(*id)), ("exit_code", JsonValue::Number(code.to_string()))]))
    }
}

fn valid_protocol_reason(reason: &str) -> bool {
    (1..=64).contains(&reason.len())
        && reason
            .bytes()
            .all(|byte| byte == b'_' || byte.is_ascii_uppercase())
}

fn worker_observations(
    stderr: &Path,
    error: Option<&str>,
    mut observe: impl FnMut(&JsonValue),
) -> (u64, JsonValue) {
    let mut attempts = 0u64;
    let mut included_efforts = BTreeMap::<String, u64>::new();
    let mut omitted_efforts = 0u64;
    let mut unknown_efforts = 0u64;
    let mut measured = 0u64;
    let mut total = 0u64;
    let mut peak = 0u64;
    let mut diagnostic = None;
    if let Ok(file) = fs::File::open(stderr) {
        let mut reader = BufReader::new(file);
        let mut line = Vec::new();
        loop {
            line.clear();
            match reader.read_until(b'\n', &mut line) {
                Ok(0) => break,
                Ok(_) => {}
                Err(_) => break,
            }
            if !line.starts_with(b"{") || line.len() > 2048 {
                continue;
            }
            let Ok(text) = std::str::from_utf8(&line) else {
                continue;
            };
            let Ok(event) = util::parse_json(text) else {
                continue;
            };
            let Some(kind) = event.get("event").and_then(JsonValue::as_str) else {
                continue;
            };
            observe(&event);
            let stage = event.get("stage").and_then(JsonValue::as_str);
            if kind == "reasoning_route" {
                attempts = attempts.saturating_add(1);
                // This receipt describes the serialized client request. A literal
                // "none" is distinct from an absent field and from a legacy receipt.
                match event.get("effective_effort") {
                    Some(JsonValue::Null) => omitted_efforts += 1,
                    Some(JsonValue::String(level)) if sky::reasoning_routing::LEVELS.contains(&level.as_str()) => {
                        *included_efforts.entry(level.clone()).or_default() += 1;
                    }
                    _ => unknown_efforts += 1,
                }
                if let Some(size) = event
                    .get("request_bytes")
                    .and_then(JsonValue::as_u64)
                    .filter(|size| (1..=sky::model_client::MAX_REQUEST_BODY_BYTES as u64).contains(size))
                {
                    measured = measured.saturating_add(1);
                    total = total.saturating_add(size);
                    peak = peak.max(size);
                }
            } else if kind == "model_http_status" && matches!(error,
                Some("MODEL_HTTP_ERROR" | "MODEL_AUTH_ERROR" | "MODEL_RATE_LIMITED" | "MODEL_PROVIDER_UNAVAILABLE")
            ) {
                if let Some(status) = event.get("status").and_then(JsonValue::as_u64)
                    .filter(|status| (100..=599).contains(status))
                {
                    diagnostic = Some(obj(vec![("http_status", n(status))]));
                }
            } else if error == Some(sky::checks::CHECK_EXECUTABLE_MISSING)
                && kind == "check_executable_missing"
            {
                if let (Some(id), Some(tool)) = (
                    event.get("check_id").and_then(JsonValue::as_str),
                    event.get("executable").and_then(JsonValue::as_str),
                ) {
                    if sky::sealed::validate_id_syntax(id).is_ok() && tool.len() <= 256
                        && !tool.is_empty() && tool.bytes().all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b)) {
                        diagnostic = Some(obj(vec![("check_id", s(id)), ("executable", s(tool))]));
                    }
                }
            } else if error == Some("CONTEXT_LIMIT")
                && kind == "context_limit"
                && stage == Some("append_tool_history")
            {
                let limit = event.get("limit_bytes").and_then(JsonValue::as_u64);
                let history = event.get("history_bytes").and_then(JsonValue::as_u64);
                if let (Some(limit), Some(history)) = (limit, history) {
                    if history <= limit && limit <= sky::sealed::MAX_CONTEXT_BUDGET {
                        diagnostic = Some(obj(vec![
                            ("stage", s("append_tool_history")),
                            ("limit_bytes", n(limit)),
                            ("history_bytes", n(history)),
                        ]));
                    }
                }
            } else if error == Some("PROTOCOL_ERROR")
                && kind == "model_protocol_failure"
                && matches!(
                    stage,
                    Some("http_framing")
                        | Some("sse_decode")
                        | Some("sse_finish")
                        | Some("stream_event")
                        | Some("stream_finish")
                )
            {
                if let Some(reason) = event
                    .get("reason")
                    .and_then(JsonValue::as_str)
                    .filter(|reason| valid_protocol_reason(reason))
                {
                    diagnostic = Some(obj(vec![
                        ("stage", s(stage.unwrap_or_default())),
                        ("reason", s(reason)),
                    ]));
                }
            }
        }
    }
    let measured_requests = measured > 0;
    let mut telemetry = vec![
        (
            "request_bytes".to_string(),
            if measured_requests {
                n(total)
            } else {
                JsonValue::Null
            },
        ),
        (
            "peak_request_bytes".to_string(),
            if measured_requests {
                n(peak)
            } else {
                JsonValue::Null
            },
        ),
        ("measured_requests".to_string(), n(measured)),
    ];
    if attempts > 0 {
        telemetry.push(("reasoning_request_fields".into(), obj(vec![
            ("included", JsonValue::Object(included_efforts.into_iter()
                .map(|(level, count)| (level, n(count))).collect())),
            ("omitted", n(omitted_efforts)),
            ("unknown", n(unknown_efforts)),
        ])));
    }
    if let Some(diagnostic) = diagnostic {
        telemetry.push(("diagnostic".to_string(), diagnostic));
    }
    (attempts, JsonValue::Object(telemetry))
}

/// Recover paid attempts when the worker terminates before delivering its
/// final JSON. Transport and model events describe the same calls: never add
/// the two series. A missing receipt is an unknown counter, including on 5xx.
fn run_usage(run: &Path, response: &JsonValue, attempts: u64) -> JsonValue {
    let primary = worker_usage(response, attempts);
    if primary.get("state").and_then(JsonValue::as_str) == Some("complete") {
        return primary;
    }
    let Ok(file) = fs::File::open(run.join("events.jsonl")) else { return primary };
    let mut reader = BufReader::new(file);
    let mut line = Vec::new();
    let mut responses = BTreeMap::new();
    let mut worker = Vec::new();
    let mut dispatches = 0;
    loop {
        line.clear();
        // Ignore oversized, truncated and unrelated diagnostic rows.
        use std::io::Read;
        match reader.by_ref().take(8193).read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) if !line.ends_with(b"\n") => {
                if reader.skip_until(b'\n').is_err() { break; }
                continue;
            }
            Ok(_) => {}
        }
        let Some(row) = std::str::from_utf8(&line).ok().and_then(|v| util::parse_json(v).ok()) else { continue };
        match row.get("event").and_then(JsonValue::as_str) {
            Some("model_response") => worker.push(obj(vec![("usage", row.get("usage").cloned().unwrap_or(JsonValue::Null))])),
            Some("responses_prefix" | "responses_usage") => {
                let Some(id) = row.get("request").and_then(JsonValue::as_u64).filter(|id| *id > 0) else { continue };
                dispatches = dispatches.max(id);
                if row.get("event").and_then(JsonValue::as_str) == Some("responses_usage") {
                    responses.insert(id, obj(vec![("usage", row)]));
                }
            }
            _ => {}
        }
    }
    let observed = attempts.max(dispatches).max(worker.len() as u64)
        .max(response.get("turns").and_then(JsonValue::as_array).map_or(0, |v| v.len() as u64));
    let aggregate = |turns| worker_usage(&obj(vec![("turns", JsonValue::Array(turns))]), observed);
    let mut best = worker_usage(response, observed);
    // Compare independent receipts as whole series. This cannot double count
    // attempts or combine incompatible ordinals after a transport failure.
    let coverage = |v: &JsonValue| {
        let count = |k| v.get("usage_counts").and_then(|c| c.get(k)).and_then(JsonValue::as_u64).unwrap_or(0);
        (count("input_tokens").min(count("output_tokens")), count("input_tokens"), count("cached_input_tokens"))
    };
    for fallback in [aggregate(worker), aggregate(responses.into_values().collect())] {
        if coverage(&fallback) > coverage(&best) { best = fallback; }
    }
    best
}

fn worker_usage(response: &JsonValue, observed_attempts: u64) -> JsonValue {
    let turns = response.get("turns").and_then(JsonValue::as_array);
    let mut known = [0u128; 7];
    let mut counts = [0u64; 7];
    let mut estimated = 0u64;
    let mut reported = 0u64;
    if let Some(turns) = turns {
        for turn in turns {
            let Some(usage) = turn.get("usage") else {
                continue;
            };
            let normalized = sky::usage::Counts::from_provider(usage);
            match normalized.evidence() {
                "estimated" => estimated += 1,
                "reported" => reported += 1,
                _ => (),
            }
            let values = [normalized.input, normalized.output, normalized.cached, normalized.writes, normalized.writes_30m, normalized.writes_12h, normalized.reasoning];
            for (index, value) in values.into_iter().enumerate() {
                if let Some(value) = value {
                    known[index] += u128::from(value);
                    counts[index] = counts[index].saturating_add(1);
                }
            }
        }
    }
    let attempts = observed_attempts.max(turns.map(Vec::len).unwrap_or(0) as u64);
    let known = known.map(|sum| u64::try_from(sum).ok());
    let total = |i: usize| known[i].filter(|_| attempts > 0 && counts[i] == attempts);
    let complete = total(0).is_some() && total(1).is_some();
    let state = if complete {
        "complete"
    } else if counts.iter().any(|c| *c > 0) {
        "partial"
    } else {
        "unknown"
    };
    let names = ["input_tokens", "output_tokens", "cached_input_tokens", "cache_write_tokens", "cache_write_30m_tokens", "cache_write_12h_tokens", "reasoning_tokens"];
    let mut known_rows = Vec::new();
    for index in 0..names.len() {
        if let Some(sum) = known[index].filter(|_| counts[index] > 0) {
            known_rows.push((names[index].to_string(), n(sum)));
        }
    }
    let mut result = obj(vec![
        ("state", s(state)),
        ("usage_evidence", s(match (estimated > 0, reported > 0) {
            (true, true) => "mixed",
            (true, false) => "estimated",
            (false, true) if reported == attempts => "reported",
            _ => "unknown",
        })),
        ("estimated_attempts", n(estimated)),
        ("reported_attempts", n(reported)),
        ("unknown_usage_attempts", n(attempts - estimated - reported)),
        ("observed_attempts", n(attempts)),
        ("known_tokens", JsonValue::Object(known_rows)),
        (
            "usage_counts",
            JsonValue::Object(names.iter().zip(counts)
                .map(|(key, value)| (key.to_string(), n(value))).collect()),
        ),
    ]);
    for (index, key) in names.iter().enumerate() {
        util::set_field(&mut result, key, total(index).map(n).unwrap_or(JsonValue::Null));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_final_json_recovers_receipts_once_and_keeps_unfinished_usage_unknown() {
        let temp = util::TempDir::new().unwrap();
        let log = temp.path().join("events.jsonl");
        let usage = r#"{"event":"responses_usage","request":1,"input_tokens":1200,"output_tokens":10,"cached_input_tokens":512,"cache_write_tokens":256,"cache_write_30m_tokens":256,"cache_write_12h_tokens":0,"reasoning_tokens":8,"usage_evidence":"reported"}"#;
        fs::write(&log, format!("{usage}\n{usage}\n{{\"event\":\"responses_prefix\",\"request\":2}}\n")).unwrap();
        let got = run_usage(temp.path(), &JsonValue::Null, 0);
        let known = got.get("known_tokens").unwrap();
        assert_eq!(got.get("observed_attempts"), Some(&n(2)));
        assert_eq!(got.get("input_tokens"), Some(&JsonValue::Null));
        assert_eq!(known.get("input_tokens"), Some(&n(1200)));
        assert_eq!(known.get("cache_write_30m_tokens"), Some(&n(256)));
        assert_eq!(known.get("cache_write_12h_tokens"), Some(&n(0)));
        assert_eq!(known.get("reasoning_tokens"), Some(&n(8)));
        assert_eq!(got.get("unknown_usage_attempts"), Some(&n(1)));
        let direct = util::parse_json(r#"{"turns":[{"usage":{"input_tokens":1234,"output_tokens":10}}]}"#).unwrap();
        fs::write(&log, format!("{usage}\n")).unwrap();
        assert_eq!(run_usage(temp.path(), &direct, 1).get("input_tokens"), Some(&n(1234)));
        fs::write(&log, "{\"event\":\"model_response\",\"usage\":{\"input_tokens\":20,\"output_tokens\":5}}\n").unwrap();
        assert_eq!(run_usage(temp.path(), &JsonValue::Null, 2).get("known_tokens").unwrap().get("input_tokens"), Some(&n(20)));
    }

    #[test]
    fn handoff_requires_an_acknowledged_matching_terminal_call() {
        let valid = r#"{"turns":[{"tool_calls":[{"id":"t","name":"code_task","arguments":{"action":"request_context","text":"Which price?"}}],"tool_results":[{"id":"t","ok":true,"text":"Which price?","status":"needs_context"}]}]}"#;
        assert_eq!(accepted_handoff(&util::parse_json(valid).unwrap()), Some(("NEEDS_CONTEXT", "Which price?")));
        for (old, new) in [
            ("\"ok\":true", "\"ok\":false"),
            ("\"status\":\"needs_context\"", "\"status\":\"blocked\""),
            ("\"action\":\"request_context\"", "\"action\":\"status\""),
            ("\"ok\":true,\"text\":\"Which price?\"", "\"ok\":true,\"text\":\"other text\""),
            ("\"id\":\"t\",\"ok\"", "\"id\":\"other\",\"ok\""),
        ] {
            assert_eq!(accepted_handoff(&util::parse_json(&valid.replace(old, new)).unwrap()), None);
        }
    }

    #[test]
    fn a_disappeared_configured_python_is_reported_by_path() {
        let temp = util::TempDir::new().unwrap();
        let runtime = temp.path().join("runtime");
        fs::create_dir(&runtime).unwrap();
        let python = temp.path().join("chosen-python");
        fs::write(&python, b"fixture").unwrap();
        util::set_mode(&python, 0o700).unwrap();
        fs::write(runtime.join("python.path"), format!("{}\n", python.display())).unwrap();
        assert_eq!(configured_python(temp.path()).unwrap().as_ref(), Some(&python));
        fs::remove_file(&python).unwrap();
        assert!(configured_python(temp.path()).unwrap_err().contains(python.to_str().unwrap()));
    }

    #[test]
    fn host_checks_require_python_shape() {
        let ok = vec![
            "python3".into(),
            "-I".into(),
            "-B".into(),
            "-c".into(),
            "print(1)".into(),
        ];
        assert_eq!(host_check_supported(&ok).is_ok(), !cfg!(windows));
        let bad = vec!["cargo".into(), "test".into()];
        assert!(host_check_supported(&bad).is_err());
        let extra = vec![
            "python3".into(),
            "-I".into(),
            "-c".into(),
            "print(1)".into(),
            "x".into(),
        ];
        assert!(host_check_supported(&extra).is_err());
    }

    #[test]
    fn check_timeout_detection_follows_latest_matching_verify_result() {
        let response = util::parse_json(
            r#"{"turns":[{"tool_calls":[{"id":"v1","name":"code_verify"}],"tool_results":[{"id":"v1","ok":true,"checks":[{"id":"acceptance","passed":false,"command":{"timed_out":true}}]}]}]}"#,
        )
        .unwrap();
        assert_eq!(
            timed_out_checks(&response, &["acceptance".to_string()]),
            vec!["acceptance".to_string()]
        );
        assert!(timed_out_checks(&response, &["other".to_string()]).is_empty());
    }

    #[test]
    fn last_failed_check_uses_live_completion_past_the_terminal_turn() {
        let ids = vec!["first".to_string(), "second".to_string()];
        let response = util::parse_json(r#"{"error":"CONTEXT_LIMIT","turns":[{"tool_calls":[{"id":"v","name":"code_verify"}],"tool_results":[{"id":"v","ok":true,"checks":[{"id":"first","passed":false,"command":{"exit_code":1,"stderr":"private"}}]}]}]}"#).unwrap();
        let fallback = FailedChecks::new(&ids).last(&response).unwrap();
        assert_eq!(fallback, obj(vec![("id", s("first")), ("exit_code", n(1))]));

        let temp = util::TempDir::new().unwrap();
        let log = temp.path().join("stderr.log");
        fs::write(&log, concat!(
            "{\"event\":\"check_done\",\"id\":\"first\",\"exit_code\":1}\n",
            "{\"event\":\"check_done\",\"id\":\"second\",\"exit_code\":127}\n",
            "{\"event\":\"check_done\",\"id\":\"first\",\"exit_code\":0}\n",
            "{\"event\":\"check_done\",\"id\":\"undeclared\",\"exit_code\":2}\n",
        )).unwrap();
        let mut live = FailedChecks::new(&ids);
        worker_observations(&log, Some("CONTEXT_LIMIT"), |event| live.observe_live(event));
        assert_eq!(live.last(&response), Some(obj(vec![("id", s("second")), ("exit_code", n(127))])));

        let mut corrected = FailedChecks::new(&ids);
        worker_observations(&log, Some("CONTEXT_LIMIT"), |event| corrected.observe_live(event));
        corrected.observe_live(&util::parse_json(r#"{"event":"check_done","id":"second","exit_code":0}"#).unwrap());
        assert_eq!(corrected.last(&response), None);
    }

    #[test]
    fn last_failed_check_from_turns_requires_a_matching_verify_and_clears_after_success() {
        let ids = vec!["acceptance".to_string()];
        let response = util::parse_json(r#"{"error":"SESSION_TERMINAL","turns":[
            {"tool_calls":[{"id":"v1","name":"code_verify"}],"tool_results":[{"id":"v1","ok":true,"checks":[{"id":"acceptance","passed":false,"command":{"exit_code":127}}]}]},
            {"tool_calls":[{"id":"v2","name":"code_verify"}],"tool_results":[{"id":"v2","ok":true,"checks":[{"id":"acceptance","passed":true,"command":{"exit_code":0}}]}]},
            {"tool_calls":[{"id":"v3","name":"code_verify"}],"tool_results":[{"id":"unmatched","ok":true,"checks":[{"id":"acceptance","passed":false,"command":{"exit_code":1}}]}]}
        ]}"#).unwrap();
        assert_eq!(FailedChecks::new(&ids).last(&response), None);
    }

    #[test]
    fn check_timeout_range_is_validated_upfront() {
        let mut opts = Opts::default();
        opts.values
            .insert("check-timeout".into(), vec!["0".into()]);
        assert_eq!(parse_check_timeout(&opts).unwrap_err(), "--check-timeout must be in 1..120");
        opts.values
            .insert("check-timeout".into(), vec!["120".into()]);
        assert_eq!(parse_check_timeout(&opts).unwrap(), 120);
    }

    #[test]
    fn preflight_preserves_cancellation_before_and_during_lookup() {
        use std::sync::atomic::Ordering;
        let temp = util::TempDir::new().unwrap();
        let root = temp.path();
        let external = root.join("external-cancel");
        let later = Instant::now() + Duration::from_secs(5);
        let expired = cancellable_preflight::<()>(root, None, Instant::now(), |_| panic!("probe was called"));
        assert_eq!(expired.unwrap_err(), "DEADLINE_EXCEEDED");
        fs::write(&external, b"1").unwrap();
        let before = cancellable_preflight::<()>(root, Some(&external), later, |_| panic!("probe was called"));
        assert_eq!(before.unwrap_err(), "CANCELLED");
        let during = cancellable_preflight(root, None, later, |cancel| {
            fs::write(root.join("cancel"), b"1").unwrap();
            while !cancel.load(Ordering::Acquire) && Instant::now() < later {
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(cancel.load(Ordering::Acquire));
            Ok("missing")
        });
        assert_eq!(during.unwrap_err(), "CANCELLED");
        let usage = before_worker_usage();
        assert_eq!(usage.get("state").and_then(JsonValue::as_str), Some("complete"));
        for field in ["observed_attempts", "input_tokens", "output_tokens", "cached_input_tokens"] {
            assert_eq!(usage.get(field).and_then(JsonValue::as_u64), Some(0));
        }
    }

    #[test]
    fn generated_run_ids_match_the_python_shape() {
        let id = new_run_id().unwrap();
        assert_eq!(id.len(), 36);
        assert!(id.starts_with("run-"));
        assert!(id.as_bytes()[4..]
            .iter()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(byte)));
    }

    #[test]
    fn terminal_failure_writes_result_and_run_done() {
        let temp = util::TempDir::new().unwrap();
        let run = temp.path().join("run-0123456789abcdef0123456789abcdef");
        fs::create_dir(&run).unwrap();
        let trace = run.join("events.jsonl");
        fs::write(&trace, b"").unwrap();
        let config = config::parse_text(
            r#"{"base_url":"http://127.0.0.1:1/v1","model":"fixture","api_key_env":"SKY_TEST_KEY","max_output_tokens":1000,"reasoning_effort":"high"}"#,
        )
        .unwrap();

        write_terminal_failure(
            &run,
            &trace,
            &config,
            "host",
            Instant::now(),
            "PARENT_FEEDBACK_INTEGRITY",
            false,
        )
        .unwrap();

        let result = util::read_json(&run.join("RESULT.json"), 8192).unwrap();
        assert_eq!(result.get("ok"), Some(&JsonValue::Bool(false)));
        assert_eq!(
            result.get("error").and_then(JsonValue::as_str),
            Some("PARENT_FEEDBACK_INTEGRITY")
        );
        assert_eq!(
            result.get("error_code").and_then(JsonValue::as_str),
            Some("PARENT_FEEDBACK_INTEGRITY")
        );
        assert_eq!(result.get("status").and_then(JsonValue::as_str), Some("FAILED"));
        let events = fs::read_to_string(&trace).unwrap();
        let done = events.lines().last().unwrap();
        assert!(done.contains(r#""event":"run_done""#), "{done}");
        assert!(done.contains(r#""status":"FAILED""#), "{done}");
    }

    #[test]
    fn task_stdin_decode_checks_bytes_before_utf8_and_preserves_whitespace() {
        let mut too_long = vec![b'x'; 4001];
        too_long[4000] = 0xff;
        assert_eq!(
            decode_task_stdin(&too_long).unwrap_err(),
            "Task input exceeds 4000 UTF-8 bytes"
        );
        assert_eq!(
            decode_task_stdin(&[0xff]).unwrap_err(),
            "Task input must be valid UTF-8"
        );
        assert_eq!(
            decode_task_stdin("  task \n".as_bytes()).unwrap(),
            "  task \n"
        );
    }

    fn verification_response(checks: &str) -> JsonValue {
        let text = concat!(
            r#"{"error":null,"turns":[{"error":null,"#,
            r#""tool_calls":[{"id":"v","name":"code_verify","arguments":{"complete":true}}],"#,
            r#""tool_results":[{"id":"v","ok":true,"revision":"rev","checks":CHECKS}]}]}"#
        )
        .replace("CHECKS", checks);
        util::parse_json(&text).unwrap()
    }

    #[test]
    fn acceptance_validation_requires_a_complete_passing_final_verify() {
        let ids = vec!["acceptance".to_string()];
        let valid =
            verification_response(r#"[{"id":"acceptance","passed":true,"revision":"rev"}]"#);
        let verification = completed_verification(&valid, &ids).unwrap();
        assert!(verification_matches_receipt(verification, "rev"));

        let failed =
            verification_response(r#"[{"id":"acceptance","passed":false,"revision":"rev"}]"#);
        assert!(completed_verification(&failed, &ids).is_none());
        let wrong_ids = verification_response(concat!(
            r#"[{"id":"acceptance","passed":true,"revision":"rev"},"#,
            r#"{"id":"extra","passed":true,"revision":"rev"}]"#
        ));
        assert!(completed_verification(&wrong_ids, &ids).is_none());
        let mut top_level_error = valid.clone();
        util::set_field(&mut top_level_error, "error", s("TOOL_FAILED"));
        assert!(completed_verification(&top_level_error, &ids).is_none());
    }

    #[test]
    fn receipt_revision_must_match_every_acceptance_check() {
        let ids = vec!["acceptance".to_string()];
        let response =
            verification_response(r#"[{"id":"acceptance","passed":true,"revision":"older"}]"#);
        let verification = completed_verification(&response, &ids).unwrap();
        assert!(!verification_matches_receipt(verification, "rev"));
    }

    #[test]
    fn backend_failure_is_read_from_the_last_tool_results() {
        let response = util::parse_json(
            r#"{"turns":[{"tool_results":[{"ok":false,"code":"CHECK_BACKEND_FAILED"}]}]}"#,
        )
        .unwrap();
        assert!(check_backend_failed(&response));
        let response = util::parse_json(
            r#"{"turns":[{"tool_results":[{"ok":false,"code":"CHECK_FAILED"}]}]}"#,
        )
        .unwrap();
        assert!(!check_backend_failed(&response));
    }

    #[test]
    fn worker_usage_keeps_cache_alias_and_mixed_provenance() {
        let response = util::parse_json(r#"{"turns":[{"usage":{"prompt_tokens":100,"completion_tokens":20,"prompt_cache_hit_tokens":42,"prompt_cache_miss_tokens":58}},{"usage":{"prompt_tokens":100,"completion_tokens":20,"estimated":true,"prompt_tokens_details":{"cached_tokens":42}}}]}"#).unwrap();
        let usage = worker_usage(&response,2);
        for (key,n) in [("cached_input_tokens",84),("estimated_attempts",1),("reported_attempts",1)] {
            assert_eq!(usage.get(key).unwrap().as_u64(),Some(n));
        }
        assert_eq!(usage.get("state").unwrap().as_str(),Some("complete"));
        assert_eq!(usage.get("usage_evidence").unwrap().as_str(),Some("mixed"));
    }

    #[test]
    fn worker_usage_preserves_unknown_origin_even_with_complete_counts() {
        let response = util::parse_json(r#"{"turns":[{"usage":{"prompt_tokens":3,"completion_tokens":2}},
            {"usage":{"prompt_tokens":3,"completion_tokens":2,"usage_evidence":"unrecognized"}}]}"#).unwrap();
        let usage = worker_usage(&response, 2);
        assert_eq!(usage.get("state").unwrap().as_str(), Some("complete"));
        assert_eq!(usage.get("usage_evidence").unwrap().as_str(), Some("unknown"));
        assert_eq!(usage.get("unknown_usage_attempts").unwrap().as_u64(), Some(1));
    }

    #[test]
    fn worker_usage_exposes_a_total_only_when_that_counter_covers_all_attempts() {
        for missing in ["prompt_tokens", "completion_tokens", "prompt_cache_hit_tokens"] {
            let full = util::parse_json(r#"{"prompt_tokens":100,"completion_tokens":20,"prompt_cache_hit_tokens":13}"#).unwrap();
            let JsonValue::Object(mut partial) = full.clone() else { unreachable!() };
            partial.retain(|(field, _)| field != missing);
            let turns = vec![full.clone(), full, JsonValue::Object(partial)]
                .into_iter().map(|usage| obj(vec![("usage", usage)])).collect();
            let receipt = worker_usage(&obj(vec![("turns", JsonValue::Array(turns))]), 3);
            for (provider_field, counter, sum) in [
                ("prompt_tokens", "input_tokens", 300),
                ("completion_tokens", "output_tokens", 60),
                ("prompt_cache_hit_tokens", "cached_input_tokens", 39),
            ] {
                assert_eq!(receipt.get(counter).unwrap().as_u64(), (missing != provider_field).then_some(sum));
                let known = if provider_field == missing { sum * 2 / 3 } else { sum };
                assert_eq!(receipt.get("known_tokens").unwrap().get(counter).unwrap().as_u64(), Some(known));
            }
        }
    }

    #[test]
    fn worker_usage_counts_route_attempts_and_omits_unmeasured_known_tokens() {
        let response = util::parse_json(
            r#"{"turns":[{"usage":{"prompt_tokens":10,"completion_tokens":20}}]}"#,
        )
        .unwrap();
        let usage = worker_usage(&response, 2);
        assert_eq!(usage.get("observed_attempts").and_then(JsonValue::as_u64), Some(2));
        assert_eq!(usage.get("state").and_then(JsonValue::as_str), Some("partial"));
        assert_eq!(usage.get("input_tokens"), Some(&JsonValue::Null));
        let known = usage.get("known_tokens").unwrap();
        assert_eq!(known.get("input_tokens").and_then(JsonValue::as_u64), Some(10));
        assert_eq!(known.get("output_tokens").and_then(JsonValue::as_u64), Some(20));
        assert!(known.get("cached_input_tokens").is_none());
    }

    #[test]
    fn http_diagnostic_records_only_valid_numeric_status() {
        let temp = super::util::TempDir::new().unwrap();
        let path = temp.path().join("worker.stderr");
        for (status, error) in [(404, "MODEL_HTTP_ERROR"), (413, "MODEL_HTTP_ERROR"),
            (422, "MODEL_HTTP_ERROR"), (503, "MODEL_PROVIDER_UNAVAILABLE")] {
            fs::write(&path, format!(r#"{{"event":"model_http_status","status":{status},"body":"private"}}"#)).unwrap();
            let (_, telemetry) = worker_observations(&path, Some(error), |_| {});
            assert_eq!(telemetry.get("diagnostic"), Some(&obj(vec![("http_status", n(status))])));
        }
    }

    #[test]
    fn reasoning_effort_receipts_preserve_omission_and_explicit_values() {
        let temp = util::TempDir::new().unwrap();
        let log = temp.path().join("stderr.log");
        fs::write(&log, concat!(
            "{\"event\":\"reasoning_route\",\"requested_effort\":\"none\",\"effective_effort\":null}\n",
            "{\"event\":\"reasoning_route\",\"effective_effort\":\"none\"}\n",
            "{\"event\":\"reasoning_route\",\"effective_effort\":\"high\"}\n",
            "{\"event\":\"reasoning_route\",\"effective_effort\":\"high\"}\n",
            "{\"event\":\"reasoning_route\"}\n",
            "{\"event\":\"reasoning_route\",\"effective_effort\":\"unexpected\"}\n",
        )).unwrap();
        let (attempts, telemetry) = worker_observations(&log, None, |_| {});
        assert_eq!(attempts, 6);
        assert_eq!(telemetry.get("reasoning_request_fields"), Some(&obj(vec![
            ("included", obj(vec![("high", n(2)), ("none", n(1))])),
            ("omitted", n(1)),
            ("unknown", n(2)),
        ])));
        fs::write(&log, "").unwrap();
        assert!(worker_observations(&log, None, |_| {}).1.get("reasoning_request_fields").is_none());
    }

    #[test]
    fn worker_observations_read_reasoning_routes_and_context_diagnostics() {
        let temp = util::TempDir::new().unwrap();
        let path = temp.path().join("stderr.log");
        std::fs::write(
            &path,
            concat!(
                "{\"event\":\"reasoning_route\",\"request_bytes\":100}\n",
                "noise\n",
                "{\"event\":\"reasoning_route\",\"request_bytes\":250}\n",
                "{\"event\":\"reasoning_route\",\"request_bytes\":0}\n",
                "{\"event\":\"context_limit\",\"stage\":\"append_tool_history\",",
                "\"limit_bytes\":192000,\"history_bytes\":1000}\n"
            ),
        )
        .unwrap();
        let (attempts, telemetry) = worker_observations(&path, Some("CONTEXT_LIMIT"), |_| {});
        assert_eq!(attempts, 3);
        assert_eq!(telemetry.get("request_bytes").and_then(JsonValue::as_u64), Some(350));
        assert_eq!(
            telemetry.get("peak_request_bytes").and_then(JsonValue::as_u64),
            Some(250)
        );
        assert_eq!(
            telemetry.get("measured_requests").and_then(JsonValue::as_u64),
            Some(2)
        );
        let diagnostic = telemetry.get("diagnostic").unwrap();
        assert_eq!(
            diagnostic.get("history_bytes").and_then(JsonValue::as_u64),
            Some(1000)
        );
    }

    #[cfg(unix)]
    #[test]
    fn cancel_marker_requires_existing_ordinary_single_link_file() {
        use std::os::unix::fs::symlink;

        let temp = util::TempDir::new().unwrap();
        let cancel = temp.path().join("cancel");
        assert!(!write_cancel_marker(&cancel));
        assert!(!cancel.exists());

        std::fs::write(&cancel, b"0").unwrap();
        assert!(write_cancel_marker(&cancel));
        assert_eq!(std::fs::read(&cancel).unwrap(), b"1");

        let hardlinked = temp.path().join("hardlinked");
        std::fs::hard_link(&cancel, &hardlinked).unwrap();
        assert!(!write_cancel_marker(&cancel));
        std::fs::remove_file(&hardlinked).unwrap();

        std::fs::write(&cancel, b"0").unwrap();
        let linked = temp.path().join("linked");
        symlink(&cancel, &linked).unwrap();
        assert!(!write_cancel_marker(&linked));
        assert_eq!(std::fs::read(&cancel).unwrap(), b"0");
    }
}
