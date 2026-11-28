// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

//! `run` orchestration for the draft launcher.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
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

pub fn run(base: &Path, opts: &Opts) -> Result<(JsonValue, i32), String> {
    let started = Instant::now();
    let timeout = parse_check_timeout(opts)?;
    let project = PathBuf::from(opts.one("project").ok_or("--project is required")?);
    let project =
        fs::canonicalize(&project).map_err(|e| format!("--project does not resolve: {e}"))?;
    let base = fs::canonicalize(base).map_err(|e| format!("--base does not resolve: {e}"))?;
    if project == base || project.starts_with(&base) || base.starts_with(&project) {
        return Err("Project and installation must be disjoint".into());
    }
    if util::available_space(&base)?
        < 5 * 1024 * 1024 * 1024
    {
        return Err("At least 5 GiB must be available on the installation volume".into());
    }
    let config = config::load(&base)?;
    let engine = engine::resolve(opts.one("engine"), engine::installed(&base).as_deref())?;

    let task_file = opts.one("task-file");
    let mut task_stdin = String::new();
    let task = if opts.flag("task-stdin") {
        use std::io::Read;
        if opts.one("task").is_some() || opts.flag("stdio") {
            return Err("Conflicting task input modes".into());
        }
        std::io::stdin()
            .take(4001)
            .read_to_string(&mut task_stdin)
            .map_err(|_| "Invalid UTF-8 task")?;
        if task_stdin.len() > 4000 {
            return Err("Task exceeds byte limit".into());
        }
        Some(task_stdin.trim())
    } else {
        opts.one("task")
    };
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

    let run = base.join("runs").join(new_run_id()?);
    util::ensure_dir(&run, 0o700)?;
    let public = run.join("project");
    util::ensure_dir(&public, 0o700)?;
    let trace = run.join("events.jsonl");
    util::write_new(&trace, b"", 0o600)?;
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
    let snapshot_started = Instant::now();
    run_event(
        &trace,
        "snapshot_start",
        vec![
            ("selected_files", n(selection.files.len() as u64)),
            ("writable_files", n(scope.writable.len() as u64)),
        ],
    );
    let snapshot_result = snapshot_files(&public, &selection, &baselines);
    phase_done(&trace, "snapshot", snapshot_started, snapshot_result.is_ok());
    snapshot_result?;
    if let Some(name) = task_file {
        if baselines.get(name) != selection.files.get(name).map(|v| &v.sha256) {
            return Err("Task file changed during snapshot".into());
        }
        save_json(
            &run.join("TASK-INPUT.json"),
            &contract::task_input_document(name, &baselines[name]),
        )?;
    }
    let baseline_pairs: Vec<(String, String)> = baselines
        .iter()
        .map(|(name, sha)| (name.clone(), sha.clone()))
        .collect();
    save_json(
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
    save_json(&run.join("draft.json"), &docs.draft.to_json_value())?;
    save_json(&run.join("operator.json"), &docs.policy.to_json_value())?;
    let seal_started = Instant::now();
    run_event(&trace, "seal_start", vec![]);
    let sealed_result = contract::seal(&public, &docs);
    phase_done(&trace, "seal", seal_started, sealed_result.is_ok());
    let sealed = sealed_result?;
    util::write_new(&run.join("task.contract"), sealed.as_bytes(), 0o600)?;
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
    save_json(&run.join("request.json"), &request)?;
    let (worker_config, bridge) = if opts.flag("stdio") {
        let bridge = super::provider::Bridge::relay(run.join("relay"), &config.model)?;
        let mut worker = config.clone();
        worker.base_url = bridge.url.clone();
        worker.api_key_env = "SKY_WORKER_ROUTE_TOKEN".into();
        (worker, Some(bridge))
    } else {
        config.worker_route(&base)?
    };
    util::write_new(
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
    let response = read_response(&run).unwrap_or_else(|_| {
        obj(vec![
            ("ok", JsonValue::Bool(false)),
            ("error", s("NATIVE_OUTPUT_UNAVAILABLE")),
            ("turns", JsonValue::Array(Vec::new())),
        ])
    });

    let mut ok = interruption.is_none()
        && exit_code == Some(0)
        && response.get("ok") == Some(&JsonValue::Bool(true))
        && response
            .get("error")
            .is_none_or(|v| matches!(v, JsonValue::Null));
    let mut error: Option<String> = interruption.map(str::to_string).or_else(|| {
        response
            .get("error")
            .and_then(JsonValue::as_str)
            .map(str::to_string)
    });
    let mut receipt: Option<receipt::Receipt> = None;
    let mut writable_snaps = BTreeMap::new();
    if ok {
        match validate_verified(
            &run,
            &response,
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
    let mut checks_exceeded = Vec::new();
    if !ok && error.as_deref().is_none_or(|code| code == "INCOMPLETE_SUBMISSION") {
        checks_exceeded = timed_out_checks(&response, &docs.check_ids);
        if checks_exceeded.is_empty() {
            if error.is_none() {
                error = Some(
                    "INCOMPLETE_SUBMISSION: worker did not complete all acceptance checks".into(),
                );
            }
        } else {
            error = Some("CHECK_TIMEOUT".into());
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

    let terminal_status = match error.as_deref() {
        Some("CANCELLED") => Some("CANCELLED"),
        Some("DEADLINE_EXCEEDED" | "CHECK_TIMEOUT") => Some("TIMEOUT"),
        _ => None,
    };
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
        ("source_changed_without_apply", JsonValue::Bool(false)),
        ("usage", worker_usage(&response)),
    ]);
    if let Some(status) = terminal_status {
        util::set_field(&mut result, "status", s(status));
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
                s(terminal_status.unwrap_or(if result_ok { "DONE" } else { "FAILED" })),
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
    if opts.flag("stdio") {
        println!(
            "{}",
            sky::json::stringify(&obj(vec![
                ("v", n(1)),
                ("type", s("result")),
                ("result", result.clone())
            ]))
        );
    } else {
        println!("{}", sky::json::stringify(&result));
    }
    let code = if interruption.is_some() {
        2
    } else if result.get("ok") == Some(&JsonValue::Bool(true)) {
        0
    } else {
        1
    };
    Ok((result, code))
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
    baselines: &BTreeMap<String, String>,
) -> Result<(), String> {
    for (name, snapshot) in &selection.files {
        let target = public.join(name);
        if let Some(parent) = target.parent() {
            util::ensure_dir(parent, 0o755)?;
        }
        let mode = 0o644 | (snapshot.mode & 0o111);
        util::write_new(&target, &snapshot.bytes, mode)?;
        let copied = fs::read(&target).map_err(|e| format!("cannot verify snapshot: {e}"))?;
        if sky::sha256::hex(&copied) != baselines[name] {
            return Err(format!("Source file changed during snapshot: {name}"));
        }
    }
    Ok(())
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
    let mut child = command
        .spawn()
        .map_err(|e| format!("cannot start model worker: {e}"))?;
    let started = Instant::now();
    let cancel_file = run.join("state/cancel");
    let cancel_source = run.join("cancel");
    loop {
        match child
            .try_wait()
            .map_err(|e| format!("cannot wait for model worker: {e}"))?
        {
            Some(status) => return Ok((status.code(), false, false)),
            None => {}
        }
        if started.elapsed() > Duration::from_secs(MAX_RUN_SECONDS) {
            let _ = write_cancel(&cancel_file, &cancel_source);
            terminate(&mut child, cancel_file);
            return Ok((None, true, false));
        }
        if cancel_source.exists() || external_cancel.is_some_and(Path::exists) {
            let _ = write_cancel(&cancel_file, &cancel_source);
            terminate(&mut child, cancel_file);
            return Ok((None, false, true));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn write_cancel(cancel: &Path, source: &Path) -> Result<(), String> {
    if source.exists() {
        fs::write(cancel, b"1").map_err(|e| format!("cannot write cancel marker: {e}"))?;
        return Ok(());
    }
    if let Some(parent) = cancel.parent() {
        if !parent.exists() {
            let _ = fs::create_dir_all(parent);
        }
    }
    fs::write(cancel, b"1").map_err(|e| format!("cannot write cancel marker: {e}"))
}

fn terminate(child: &mut std::process::Child, cancel: PathBuf) {
    let until = Instant::now() + Duration::from_secs(25);
    while Instant::now() < until {
        if let Ok(Some(_)) = child.try_wait() {
            let _ = fs::write(&cancel, b"1");
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn read_response(run: &Path) -> Result<JsonValue, String> {
    util::read_json(&run.join("stdout.json"), 4_194_304)
}

fn validate_verified(
    run: &Path,
    response: &JsonValue,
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
    if receipt::last_verification_revision(response) != Some(receipt.revision.as_str()) {
        return Err("Candidate receipt does not match the acceptance revision".into());
    }
    let observed = receipt::last_check_ids(response);
    if observed != check_ids.iter().cloned().collect() {
        return Err("Acceptance checks differ from the sealed selection".into());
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
    for name in receipt.files.keys() {
        if !selection.files.contains_key(name) && !creates.contains(name) {
            return Err(format!(
                "Candidate contains a file outside the sealed scope: {name}"
            ));
        }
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

fn worker_usage(response: &JsonValue) -> JsonValue {
    let turns = response.get("turns").and_then(JsonValue::as_array);
    let attempts = turns.map(Vec::len).unwrap_or(0) as u64;
    let mut known = [0u64; 3];
    let mut counts = [0u64; 3];
    if let Some(turns) = turns {
        for turn in turns {
            let Some(usage) = turn.get("usage") else {
                continue;
            };
            let details = usage
                .get("prompt_tokens_details")
                .or_else(|| usage.get("input_tokens_details"));
            let cached = details
                .and_then(|d| d.get("cached_tokens"))
                .and_then(JsonValue::as_u64);
            let values = [
                usage
                    .get("prompt_tokens")
                    .or_else(|| usage.get("input_tokens"))
                    .and_then(JsonValue::as_u64),
                usage
                    .get("completion_tokens")
                    .or_else(|| usage.get("output_tokens"))
                    .and_then(JsonValue::as_u64),
                cached,
            ];
            for (index, value) in values.into_iter().enumerate() {
                if let Some(value) = value {
                    known[index] += value;
                    counts[index] += 1;
                }
            }
        }
    }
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
        (
            "known_tokens",
            obj(vec![
                ("input_tokens", n(known[0])),
                ("output_tokens", n(known[1])),
                ("cached_input_tokens", n(known[2])),
            ]),
        ),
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
}
