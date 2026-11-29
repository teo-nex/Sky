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

fn run_event(trace: &Path, event: &str, fields: Vec<(&str, JsonValue)>) {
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
        worker_observations(&run.join("stderr.log"), Some(error));
    let usage = worker_usage(&JsonValue::Null, attempts);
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
        (
            "model_provider",
            s(if config.chatgpt {
                "chatgpt"
            } else if config.base_url.starts_with("https://") {
                "custom"
            } else {
                "gateway"
            }),
        ),
        (
            "run_id",
            s(run.file_name().unwrap_or_default().to_string_lossy()),
        ),
        ("check_backend", s(check_backend)),
        ("telemetry_file", s("events.jsonl")),
        ("worker_telemetry", worker_telemetry),
        ("source_changed_without_apply", JsonValue::Bool(false)),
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
    let written = save_json(&run.join("RESULT.json"), &result);
    let elapsed_ms = match result.get("seconds") {
        Some(JsonValue::Number(seconds)) => seconds
            .parse::<f64>()
            .unwrap_or_else(|_| started.elapsed().as_secs_f64()),
        _ => started.elapsed().as_secs_f64(),
    } * 1000.0;
    run_event(
        trace,
        "run_done",
        vec![
            ("status", s("FAILED")),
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
    if stdio {
        print_result(&result, true);
    }
    written
}

pub fn run(base: &Path, opts: &Opts) -> Result<(JsonValue, i32), String> {
    if cfg!(windows) && opts.flag("apply") {
        return Err("Windows supports verified candidates only. Rerun without --apply and review the candidate.".into());
    }
    let started = Instant::now();
    let timeout = parse_check_timeout(opts)?;
    let project = PathBuf::from(opts.one("project").ok_or("--project is required")?);
    let project =
        fs::canonicalize(&project).map_err(|e| format!("--project does not resolve: {e}"))?;
    let base = fs::canonicalize(base).map_err(|e| format!("--base does not resolve: {e}"))?;
    if project == base || project.starts_with(&base) || base.starts_with(&project) {
        return Err("Project and installation must be disjoint".into());
    }
    let free_space = util::available_space(&base)?;
    if free_space < 5 * 1024 * 1024 * 1024 {
        return Err(format!(
            "Sky needs at least 5 GiB free on its installation volume ({:.2} GiB available at {})",
            free_space as f64 / 1024_f64.powi(3),
            base.display()
        ));
    }
    let config = config::load(&base)?;
    let engine = engine::resolve(opts.one("engine"), engine::installed(&base).as_deref())?;

    let task_file = opts.one("task-file");
    let task_stdin = if opts.flag("task-stdin") {
        use std::io::Read;
        if opts.one("task").is_some() || opts.flag("stdio") {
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
    let task = task_stdin.as_deref().or_else(|| opts.one("task"));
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
    let pinned = parse_pinned(opts.one("pinned-check-inputs").unwrap_or("{}"))?;
    let scoped = opts.flag("scoped");
    let reads = opts.all("read");
    let input_names = scoped_names(opts, &reads, &writes, task_file, &pinned, scoped)?;
    let selection = selection::select_with(
        &project,
        input_names.as_deref(),
        opts.flag("exclude-media"),
        &opts.all("include-build-file"),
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

    let (goal, requirement) = match task_file {
        Some(name) => {
            let mut goal = contract::task_file_goal(name, &selection, &scope.writable)?;
            if let Some(report) = opts.one("workspace-report") {
                goal.push_str(&format!(
                    " Deliver the answer as UTF-8 Markdown at {report}."
                ));
            }
            (goal.clone(), goal)
        }
        None => {
            let task = task.unwrap();
            selection::validate_task(task)?;
            (contract::inline_goal(task), task.to_string())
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
    run_event(
        &trace,
        "run_start",
        vec![
            ("check_backend", s(check_backend)),
            ("apply_requested", JsonValue::Bool(opts.flag("apply"))),
            ("checks", n(commands.len() as u64)),
        ],
    );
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
        &contract::selection_document(&project, &baseline_pairs, scoped, &commands, engine.name()),
    )?;

    let docs = contract::build(
        &selection.names(),
        &scope.writable,
        &commands,
        timeout,
        &requirement,
        &goal,
    )?;
    util::save_json_unsynced(&run.join("draft.json"), &docs.draft.to_json_value())?;
    util::save_json_unsynced(&run.join("operator.json"), &docs.policy.to_json_value())?;
    let seal_started = Instant::now();
    run_event(&trace, "seal_start", vec![]);
    let sealed_result = contract::seal(&public, &docs, &baselines);
    phase_done(&trace, "seal", seal_started, sealed_result.is_ok());
    let sealed = sealed_result?;
    util::write_new_unsynced(&run.join("task.contract"), sealed.as_bytes(), 0o600)?;
    let mut request = contract::request(&goal);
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

    let cancel_path = opts
        .one("cancel-file")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("SKY_CANCEL_FILE").map(PathBuf::from));
    let (exit_code, timed_out, cancelled) = spawn_worker(
        &run,
        &trace,
        &config.api_key_env,
        bridge.as_ref(),
        engine,
        &base,
        cancel_path.as_deref(),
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

    let (attempts, worker_telemetry) =
        worker_observations(&run.join("stderr.log"), error.as_deref());
    let usage = worker_usage(&response, attempts);
    let seconds = started.elapsed().as_secs_f64();
    let mut result = obj(vec![
        ("ok", JsonValue::Bool(ok && apply_error.is_none())),
        ("version", s(VERSION)),
        ("submitted", JsonValue::Bool(ok)),
        ("applied", JsonValue::Bool(applied)),
        (
            "candidate",
            if ok {
                s(run.join("state/prepared/workspace").display().to_string())
            } else {
                JsonValue::Null
            },
        ),
        ("artifacts", s(run.display().to_string())),
        ("seconds", JsonValue::Number(format!("{seconds:.3}"))),
        ("error", opt_s(apply_error.as_deref().or(error.as_deref()))),
        ("model", s(config.model.clone())),
        (
            "model_provider",
            s(if config.chatgpt {
                "chatgpt"
            } else if config.base_url.starts_with("https://") {
                "custom"
            } else {
                "gateway"
            }),
        ),
        (
            "run_id",
            s(run.file_name().unwrap_or_default().to_string_lossy()),
        ),
        ("check_backend", s(check_backend)),
        ("telemetry_file", s("events.jsonl")),
        ("worker_telemetry", worker_telemetry),
        ("source_changed_without_apply", JsonValue::Bool(false)),
        ("usage", usage),
    ]);
    if let Some(status) = status {
        util::set_field(&mut result, "status", s(status));
    }
    if let Some(code) = error_code {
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
        let changed = writable_snaps
            .iter()
            .filter(|(name, candidate)| {
                selection
                    .files
                    .get(*name)
                    .is_none_or(|original| original.sha256 != candidate.sha256)
            })
            .count();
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
    if !checks_exceeded.is_empty() {
        util::set_field(
            &mut result,
            "timed_out_checks",
            JsonValue::Array(checks_exceeded.iter().map(|id| s(id.clone())).collect()),
        );
    }
    if let Some(name) = task_file {
        if result.get("status").is_none() {
            util::set_field(
                &mut result,
                "status",
                s(if ok && apply_error.is_none() {
                    "DONE"
                } else {
                    "FAILED"
                }),
            );
        }
        util::set_field(&mut result, "task_input_sha256", s(baselines[name].clone()));
    }
    save_json(&run.join("RESULT.json"), &result)?;
    let result_ok = result.get("ok") == Some(&JsonValue::Bool(true));
    run_event(
        &trace,
        "run_done",
        vec![
            (
                "status",
                s(status.unwrap_or(if result_ok { "DONE" } else { "FAILED" })),
            ),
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

fn parse_pinned(text: &str) -> Result<BTreeMap<String, String>, String> {
    let value = util::parse_json(text)?;
    let fields = value
        .as_object()
        .ok_or("Invalid pinned acceptance inputs")?;
    let mut pinned = BTreeMap::new();
    for (name, hash) in fields {
        selection::validate_relative(name)?;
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

pub(super) fn host_check_supported(argv: &[String]) -> Result<(), String> {
    if sky::builtin_check::supported(argv) {
        return Ok(());
    }
    if argv.first().map(String::as_str) != Some("python3") {
        return Err(
            "Host checks currently support python3 -I [-B] -c ...; use --engine native on macOS \
             for arbitrary tools."
                .into(),
        );
    }
    let mut index = 1;
    let mut saw_c = false;
    while index < argv.len() {
        match argv[index].as_str() {
            "-B" | "-I" => index += 1,
            "-c" if !saw_c => {
                saw_c = true;
                index += 1;
                break;
            }
            _ => break,
        }
    }
    if !saw_c || index + 1 != argv.len() {
        return Err(
            "Host checks currently support python3 -I [-B] -c <literal> with no extra arguments."
                .into(),
        );
    }
    Ok(())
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

fn spawn_worker(
    run: &Path,
    events: &Path,
    key_env: &str,
    bridge: Option<&super::provider::Bridge>,
    engine: Engine,
    base: &Path,
    external_cancel: Option<&Path>,
) -> Result<(Option<i32>, bool, bool), String> {
    if external_cancel.is_some_and(Path::exists) {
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
        "SKY_CEILING_OPEN",
        "SKY_CEILING_ROOTVERIFY",
        "SKY_DIRFD_CACHE",
        "SKY_OPENAT2",
        "SKY_ROOTVERIFY_MS",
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
        if let Ok(text) = fs::read_to_string(base.join("runtime/python.path")) {
            if let Some(path) = text.lines().next().map(str::trim).filter(|p| !p.is_empty()) {
                let variable = if engine == Engine::NativeMacos {
                    "SKY_STANDALONE_PYTHON"
                } else {
                    "SKY_NATIVE_PYTHON"
                };
                command.env(variable, path);
            }
        }
    }
    let child = command
        .spawn()
        .map_err(|e| format!("cannot start model worker: {e}"))?;
    let started = Instant::now();
    let cancel_file = run.join("state/cancel");
    let cancel_source = run.join("cancel");
    #[cfg(unix)]
    {
        let mut waiter = WorkerExit::start(child);
        let mut poll_ms = 2u64;
        loop {
            if let Some(status) = waiter
                .try_now()
                .map_err(|e| format!("cannot wait for model worker: {e}"))?
            {
                return Ok((status.code(), false, false));
            }
            if started.elapsed() > Duration::from_secs(MAX_RUN_SECONDS) {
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
                .wait_within(Duration::from_millis(poll_ms))
                .map_err(|e| format!("cannot wait for model worker: {e}"))?
            {
                return Ok((status.code(), false, false));
            }
            poll_ms = (poll_ms * 2).min(25);
        }
    }
    #[cfg(not(unix))]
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
            if started.elapsed() > Duration::from_secs(MAX_RUN_SECONDS) {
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

/// Exit-aware worker wait: a reaper thread owns the child and blocks in
/// wait(2) while the supervisor keeps kill authority through the pid. The
/// supervisor wakes the instant the worker exits instead of after the
/// current poll quantum; cancel-marker and deadline cadence is unchanged
/// because the supervisor waits exactly where it previously slept.
#[cfg(unix)]
struct WorkerExit {
    pid: i32,
    rx: std::sync::mpsc::Receiver<std::io::Result<std::process::ExitStatus>>,
    status: Option<std::process::ExitStatus>,
}

#[cfg(unix)]
impl WorkerExit {
    fn start(mut child: std::process::Child) -> WorkerExit {
        let pid = child.id() as i32;
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(child.wait());
        });
        WorkerExit { pid, rx, status: None }
    }

    fn wait_within(&mut self, dur: Duration) -> std::io::Result<Option<std::process::ExitStatus>> {
        if let Some(status) = self.status {
            return Ok(Some(status));
        }
        match self.rx.recv_timeout(dur) {
            Ok(Ok(status)) => {
                self.status = Some(status);
                Ok(Some(status))
            }
            Ok(Err(error)) => Err(error),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Ok(None),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Err(std::io::Error::new(
                std::io::ErrorKind::Other,
                "worker reaper thread lost",
            )),
        }
    }

    fn try_now(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
        self.wait_within(Duration::from_millis(0))
    }

    fn term(&self) {
        if let Some(pid) = rustix::process::Pid::from_raw(self.pid) {
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
        }
    }

    fn kill(&self) {
        if let Some(pid) = rustix::process::Pid::from_raw(self.pid) {
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
        }
    }

    /// Reap after SIGKILL: the kill is decisive, so the reaper posts the
    /// status; mirrors the previous unbounded child.wait().
    fn wait_final(&mut self) {
        if self.status.is_none() {
            if let Ok(Ok(status)) = self.rx.recv() {
                self.status = Some(status);
            }
        }
    }
}

#[cfg(unix)]
fn wait_for_exit(waiter: &mut WorkerExit, timeout: Duration) -> bool {
    let until = Instant::now() + timeout;
    while Instant::now() < until {
        if let Ok(Some(_)) = waiter.wait_within(Duration::from_millis(50)) {
            return true;
        }
    }
    matches!(waiter.try_now(), Ok(Some(_)))
}

#[cfg(unix)]
fn terminate(waiter: &mut WorkerExit, cancel: &Path) {
    let grace_until = Instant::now() + Duration::from_secs(25);
    let mut signalled = false;
    while Instant::now() < grace_until {
        if matches!(waiter.try_now(), Ok(Some(_))) {
            return;
        }
        if !signalled && write_cancel_marker(cancel) {
            signalled = true;
        }
        if let Ok(Some(_)) = waiter.wait_within(Duration::from_millis(50)) {
            return;
        }
    }
    if matches!(waiter.try_now(), Ok(Some(_))) {
        return;
    }
    waiter.term();
    if wait_for_exit(waiter, Duration::from_secs(20)) {
        return;
    }
    waiter.kill();
    waiter.wait_final();
}

#[cfg(not(unix))]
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

#[cfg(not(unix))]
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
    let expected_files: BTreeSet<&str> = selection
        .files
        .keys()
        .map(String::as_str)
        .chain(creates.iter().map(String::as_str))
        .collect();
    let actual_files: BTreeSet<&str> = receipt.files.keys().map(String::as_str).collect();
    if actual_files != expected_files {
        return Err("Candidate file set changed".into());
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
    for name in writable {
        if !snaps.contains_key(name) {
            return Err(format!("Candidate is missing writable file: {name}"));
        }
    }
    Ok((receipt, snaps))
}

fn timed_out_checks(response: &JsonValue, check_ids: &[String]) -> Vec<String> {
    let mut latest = BTreeMap::new();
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
            if call.get("name").and_then(JsonValue::as_str) != Some("code_verify")
                || call.get("id").and_then(JsonValue::as_str)
                    != result.get("id").and_then(JsonValue::as_str)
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
                if let Some(id) = check.get("id").and_then(JsonValue::as_str) {
                    latest.insert(id.to_string(), check.clone());
                }
            }
        }
    }
    check_ids
        .iter()
        .filter(|id| {
            latest.get(*id).is_some_and(|check| {
                check.get("passed") == Some(&JsonValue::Bool(false))
                    && check
                        .get("command")
                        .and_then(|command| command.get("timed_out"))
                        == Some(&JsonValue::Bool(true))
            })
        })
        .cloned()
        .collect()
}

fn valid_protocol_reason(reason: &str) -> bool {
    (1..=64).contains(&reason.len())
        && reason
            .bytes()
            .all(|byte| byte == b'_' || byte.is_ascii_uppercase())
}

fn worker_observations(stderr: &Path, error: Option<&str>) -> (u64, JsonValue) {
    let mut attempts = 0u64;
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
            let stage = event.get("stage").and_then(JsonValue::as_str);
            if kind == "reasoning_route" {
                attempts = attempts.saturating_add(1);
                if let Some(size) = event
                    .get("request_bytes")
                    .and_then(JsonValue::as_u64)
                    .filter(|size| (1..=256_000).contains(size))
                {
                    measured = measured.saturating_add(1);
                    total = total.saturating_add(size);
                    peak = peak.max(size);
                }
            } else if error == Some("CONTEXT_LIMIT")
                && kind == "context_limit"
                && stage == Some("append_tool_history")
            {
                let limit = event.get("limit_bytes").and_then(JsonValue::as_u64);
                let history = event.get("history_bytes").and_then(JsonValue::as_u64);
                if let (Some(limit), Some(history)) = (limit, history) {
                    if history <= limit && limit <= 192_000 {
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
    if let Some(diagnostic) = diagnostic {
        telemetry.push(("diagnostic".to_string(), diagnostic));
    }
    (attempts, JsonValue::Object(telemetry))
}

fn worker_usage(response: &JsonValue, observed_attempts: u64) -> JsonValue {
    let turns = response.get("turns").and_then(JsonValue::as_array);
    let mut known = [0u64; 3];
    let mut counts = [0u64; 3];
    if let Some(turns) = turns {
        for turn in turns {
            let Some(usage) = turn.get("usage") else {
                continue;
            };
            let details = usage
                .get("prompt_tokens_details")
                .filter(|details| json_truthy(*details))
                .or_else(|| usage.get("input_tokens_details"));
            let cached = details
                .and_then(|d| d.get("cached_tokens"))
                .and_then(JsonValue::as_u64);
            let input_tokens = match usage.get("prompt_tokens") {
                Some(value) => Some(value),
                None => usage.get("input_tokens"),
            };
            let output_tokens = match usage.get("completion_tokens") {
                Some(value) => Some(value),
                None => usage.get("output_tokens"),
            };
            let values = [
                input_tokens.and_then(JsonValue::as_u64),
                output_tokens.and_then(JsonValue::as_u64),
                cached,
            ];
            for (index, value) in values.into_iter().enumerate() {
                if let Some(value) = value {
                    known[index] = known[index].saturating_add(value);
                    counts[index] = counts[index].saturating_add(1);
                }
            }
        }
    }
    let attempts = observed_attempts.max(turns.map(Vec::len).unwrap_or(0) as u64);
    let complete = attempts > 0 && counts[0] == attempts && counts[1] == attempts;
    let state = if complete {
        "complete"
    } else if counts.iter().any(|c| *c > 0) {
        "partial"
    } else {
        "unknown"
    };
    let val = |index: usize| {
        if complete {
            n(known[index])
        } else {
            JsonValue::Null
        }
    };
    let names = ["input_tokens", "output_tokens", "cached_input_tokens"];
    let mut known_rows = Vec::new();
    for index in 0..3 {
        if counts[index] > 0 {
            known_rows.push((names[index].to_string(), n(known[index])));
        }
    }
    obj(vec![
        ("state", s(state)),
        ("observed_attempts", n(attempts)),
        ("input_tokens", val(0)),
        ("output_tokens", val(1)),
        (
            "cached_input_tokens",
            if attempts > 0 && counts[2] == attempts {
                n(known[2])
            } else {
                JsonValue::Null
            },
        ),
        ("known_tokens", JsonValue::Object(known_rows)),
        (
            "usage_counts",
            obj(vec![
                ("input_tokens", n(counts[0])),
                ("output_tokens", n(counts[1])),
                ("cached_input_tokens", n(counts[2])),
            ]),
        ),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_checks_require_python_shape() {
        let ok = vec![
            "python3".into(),
            "-I".into(),
            "-B".into(),
            "-c".into(),
            "print(1)".into(),
        ];
        assert!(host_check_supported(&ok).is_ok());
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
        let (attempts, telemetry) = worker_observations(&path, Some("CONTEXT_LIMIT"));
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
