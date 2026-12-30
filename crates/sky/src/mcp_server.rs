// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

//! Pure-Rust headless MCP stdio server (`sky mcp serve`), replacing the Python `agent.py` adapter.
//! Tracks job lifetimes, live status, terminal replies,
//! and structured JSONL logs to stderr.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[cfg(unix)]
use std::os::unix::process::ExitStatusExt;

use crate::admission::{
    MAX_CHECKS, MAX_TASK_CHARS, MAX_WRITABLE as MAX_WRITABLE_PATHS, valid_task,
};
use crate::json::{JsonValue, parse_control as parse_json, stringify};
use crate::live_log;
use crate::sha256;

mod jobs;
mod prepared;
mod review;

mod schema;
#[cfg(test)]
use diagnostics::RedactingWriter;
use schema::policy_tools;
#[cfg(test)]
use schema::tools_for_client;
pub use schema::{
    ClientGuide, TERMINAL_TOOL_TIMEOUT_SECONDS, codex_terminal_call, tools_list_json,
};
mod preflight;
use preflight::preflight_job;
mod diagnostics;
pub use diagnostics::{diagnostic_text, installation_key_env, redaction_secrets};
use diagnostics::{join_stderr_capture, spawn_stderr_capture};
mod delivery;
pub use delivery::append_failure_summary;
use delivery::{checked_delivery, job_status_json, status_fields, terminal_result};
pub mod rpc;
pub use rpc::negotiate_protocol;
#[cfg(test)]
use rpc::validate_envelope;
use rpc::{MAX_MESSAGE_BYTES, error_response, parse_frame, read_frame, result_response};
const MAX_PLAN_STEPS: usize = 8;
const JOB_STDERR_CAPTURE_BYTES: usize = MAX_MESSAGE_BYTES + 1;

mod policy;
#[cfg(all(test, unix))]
use policy::worker_binary_sha;
use policy::{Launcher, Policy};
pub use policy::{NATIVE_PINS, NATIVE_WORKER_BINARY_PIN};

mod execution;
pub use execution::{acquire_worker_lease, worker_job_folder, write_worker_final};
#[cfg(test)]
use execution::{child_result, classify_state, read_capped};
use execution::{complete_job, read_final, refresh_final_from_disk, spawn_job_thread};
type SharedOutput = Arc<Mutex<io::Stdout>>;

struct TerminalWaiter {
    rpc_id: JsonValue,
    out: SharedOutput,
    summary_only: bool,
    compact_reply: bool,
}

struct JobEntry {
    request_id: String,
    task: String,
    folder: PathBuf,
    status_file: PathBuf,
    final_receipt: Option<JsonValue>,
    waiting: Option<TerminalWaiter>,
    /// Native worker process owning its own terminal receipt, if one was
    /// spawned. Set for detached completion; `None` keeps server ownership.
    worker_owned: bool,
}

struct ServerState {
    launcher: Launcher,
    policy_path: PathBuf,
    policy_sha: String,
    policy: Policy,
    root: PathBuf,
    jobs: BTreeMap<String, JobEntry>,
    threads: Vec<(String, thread::JoinHandle<()>)>,
    closing: bool,
    seq: u64,
}

fn object(fields: Vec<(&str, JsonValue)>) -> JsonValue {
    JsonValue::Object(
        fields
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
    )
}

fn set_object_field(value: &mut JsonValue, key: &str, field: JsonValue) {
    if let JsonValue::Object(rows) = value {
        if let Some(index) = rows.iter().position(|(k, _)| k == key) {
            rows[index].1 = field;
        } else {
            rows.push((key.into(), field));
        }
    }
}

fn remove_object_field(value: &mut JsonValue, key: &str) {
    if let JsonValue::Object(rows) = value {
        rows.retain(|(k, _)| k != key);
    }
}

pub(super) fn write_new_control(folder: &Path, name: &str, bytes: &[u8]) -> Result<(), String> {
    crate::native_fs::Root::open(folder)?
        .create(name, bytes, 0o600)
        .map(|_| ())
}

fn valid_request_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

pub fn epoch_seconds_lexeme() -> String {
    let duration = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    format!("{}.{:03}", duration.as_secs(), duration.subsec_millis())
}

fn tool_value(result: &JsonValue) -> JsonValue {
    object(vec![
        (
            "content",
            JsonValue::Array(vec![object(vec![
                ("type", JsonValue::String("text".into())),
                ("text", JsonValue::String(stringify(result))),
            ])]),
        ),
        ("isError", JsonValue::Bool(false)),
    ])
}

/// Keep the compact response small even for hosts that forward every MCP
/// field to the model. The full terminal record is durable and queryable.
#[derive(Clone, Copy)]
pub enum ReplyView {
    Full,
    Policy,
    Receipt,
}

impl ReplyView {
    pub fn render(self, value: &JsonValue) -> JsonValue {
        let diagnostic_fields: &[&str] = match self {
            Self::Policy => &["config_sha256", "engine_sha256", "python_path_sha256"],
            Self::Receipt
                if value.get("state").and_then(JsonValue::as_str) == Some("SUCCEEDED") =>
            {
                &[
                    "usage",
                    "worker_telemetry",
                    "summary_json_bytes",
                    "model",
                    "model_source",
                    "run_id",
                    "final",
                ]
            }
            _ => return tool_value(value),
        };
        let Some(fields) = value.as_object() else {
            return tool_value(value);
        };
        let visible = fields
            .iter()
            .filter(|(key, _)| !diagnostic_fields.contains(&key.as_str()))
            .cloned()
            .collect();
        tool_value(&JsonValue::Object(visible))
    }

    fn terminal(compact: bool) -> Self {
        if compact { Self::Receipt } else { Self::Full }
    }
}

fn write_response(out: &SharedOutput, response: &JsonValue) -> Result<(), ()> {
    let mut guard = out.lock().map_err(|_| ())?;
    let line = stringify(response) + "\n";
    guard
        .write_all(line.as_bytes())
        .and_then(|_| guard.flush())
        .map_err(|_| ())
}

// ---- Tool admission and lifecycle handlers.

fn summary_only(args: &JsonValue) -> Result<bool, String> {
    match args.get("summary_only") {
        None => Ok(false),
        Some(value) => value
            .as_bool()
            .ok_or_else(|| "summary_only must be a boolean".into()),
    }
}

fn submission_from_arguments(
    name: &str,
    args: &JsonValue,
) -> Result<(String, String, bool), String> {
    let rows = args.as_object().ok_or("Expected object tool arguments")?;
    let has_format =
        matches!(name, "sky_run" | "sky_run_plan") && args.get("summary_only").is_some();
    let expected_fields = 2 + usize::from(has_format);
    let compact = has_format && summary_only(args)?;
    let ident = args
        .get("request_id")
        .and_then(JsonValue::as_str)
        .ok_or("Missing request_id")?
        .to_string();
    if name == "sky_run_plan" {
        if rows.len() != expected_fields || !rows.iter().any(|(k, _)| k == "steps") {
            return Err("Expected request_id, steps and optional summary_only; scope/model/checks cannot be overridden".into());
        }
        let steps = args
            .get("steps")
            .and_then(JsonValue::as_array)
            .filter(|a| (1..=MAX_PLAN_STEPS).contains(&a.len()))
            .ok_or("Plan must contain 1–8 ordered steps")?;
        let mut lines = Vec::new();
        for (i, step) in steps.iter().enumerate() {
            let text = step
                .as_str()
                .filter(|s| valid_task(s))
                .ok_or("Invalid plan step")?;
            lines.push(format!("{}. {}", i + 1, text.trim()));
        }
        let task = lines.join("\n");
        crate::admission::validate_task(&task)?;
        return Ok((ident, task, compact));
    }
    if rows.len() != expected_fields || !rows.iter().any(|(k, _)| k == "task") {
        return Err("Unexpected submission fields; scope/model/checks cannot be overridden".into());
    }
    let task = args
        .get("task")
        .and_then(JsonValue::as_str)
        .ok_or("Missing task")?
        .to_string();
    Ok((ident, task, compact))
}

fn submit_job(
    shared: &Arc<(Mutex<ServerState>, Condvar)>,
    guard: &mut ServerState,
    ident: &str,
    task: &str,
) -> Result<(), String> {
    if !valid_request_id(ident) {
        return Err("Invalid request identity".into());
    }
    crate::admission::validate_task(task)?;
    for job in guard.jobs.values_mut().filter(|j| j.worker_owned) {
        refresh_final_from_disk(job);
    }
    if let Some(existing) = guard.jobs.get(ident) {
        if existing.task != task {
            return Err("Request identity reused for a different task".into());
        }
        return Ok(());
    }
    // An explicit pre-spawn failure keeps its receipt for idempotent replay.
    // Missing or interrupted receipts still reserve a submission.
    if guard
        .jobs
        .values()
        .filter(|job| {
            !job.final_receipt.as_ref().is_some_and(|r| {
                r.get("state").and_then(JsonValue::as_str) == Some("FAILED")
                    && r.get("worker_started").and_then(JsonValue::as_bool) == Some(false)
            })
        })
        .count()
        >= guard.policy.max_jobs
    {
        return Err("Project submission budget exhausted; no automatic reset".into());
    }
    let active = guard
        .jobs
        .values()
        .filter(|j| j.final_receipt.is_none())
        .count();
    if active >= guard.policy.max_parallel {
        return Err("Parallel job limit reached; no hidden queue".into());
    }

    // Everything fallible that does not need a job identity happens before the
    // durable job directory exists. This is what keeps bad admissions from
    // spending the lifetime budget.
    preflight_job(&guard.policy, task)?;

    let folder = loop {
        guard.seq += 1;
        let folder = guard
            .root
            .join(format!("job-{}-{}", live_log::now_ms(), guard.seq));
        match fs::create_dir(&folder) {
            Ok(()) => break folder,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("Cannot create job folder: {e}")),
        }
    };
    let req_json = object(vec![
        ("request_id", JsonValue::String(ident.into())),
        ("task", JsonValue::String(task.into())),
        ("policy_sha256", JsonValue::String(guard.policy_sha.clone())),
        (
            "session_project",
            if guard.policy.raw.get("session").is_some() {
                JsonValue::String(guard.policy.project.clone())
            } else {
                JsonValue::Null
            },
        ),
        ("started_at", JsonValue::Number(epoch_seconds_lexeme())),
        ("retries", JsonValue::Number("0".into())),
    ]);
    write_new_control(
        &folder,
        "REQUEST.json",
        (stringify(&req_json) + "\n").as_bytes(),
    )
    .map_err(|e| format!("Cannot persist REQUEST.json: {e}"))?;
    let status_file = folder.join("status.json");
    guard.jobs.insert(
        ident.into(),
        JobEntry {
            request_id: ident.into(),
            task: task.into(),
            folder,
            status_file,
            final_receipt: None,
            waiting: None,
            worker_owned: false,
        },
    );
    guard.threads.retain(|(_, thread)| !thread.is_finished());
    let handle = spawn_job_thread(Arc::clone(shared), ident.into());
    guard.threads.push((ident.into(), handle));
    Ok(())
}

fn ensure_call_policy(guard: &mut ServerState, verify_binary: bool) -> Result<(), String> {
    guard.policy = Policy::load_and_verify(
        &guard.policy_path,
        &guard.policy_sha,
        &guard.launcher,
        verify_binary,
    )?;
    Ok(())
}

fn terminal_tool_call(
    shared: &Arc<(Mutex<ServerState>, Condvar)>,
    name: &str,
    args: &JsonValue,
    rpc_id: JsonValue,
    out: SharedOutput,
    compact_reply: bool,
) -> Result<Option<JsonValue>, String> {
    let mut guard = shared.0.lock().unwrap();
    ensure_call_policy(&mut guard, true)?;
    let install = guard.policy.installation.clone();
    let handoff = guard
        .policy
        .raw
        .get("handoff_only")
        .and_then(JsonValue::as_bool)
        == Some(true);
    let feedback = guard
        .policy
        .raw
        .get("parent_feedback")
        .and_then(JsonValue::as_bool)
        == Some(true);
    if handoff && name != "sky_run_plan" {
        return Err("Tool is unavailable in the handoff-only profile".into());
    }
    if feedback {
        return Err("Use asynchronous tools when parent feedback is enabled".into());
    }
    if guard.closing {
        return Err("Server is closing".into());
    }
    let (ident, task, summary_only) = submission_from_arguments(name, args)?;
    submit_job(shared, &mut guard, &ident, &task)?;
    let return_file = guard
        .policy
        .raw
        .get("return_file")
        .and_then(JsonValue::as_str)
        .map(str::to_owned);
    let entry = guard
        .jobs
        .get_mut(&ident)
        .ok_or("Unknown request identity")?;
    if entry.final_receipt.is_some() {
        return Ok(Some(terminal_result(
            entry,
            &install,
            !summary_only,
            return_file.as_deref(),
        )));
    }
    if entry.waiting.is_some() {
        return Err("A caller already awaits this job; use sky_status or sky_result".into());
    }
    entry.waiting = Some(TerminalWaiter {
        rpc_id,
        out,
        summary_only,
        compact_reply,
    });
    Ok(None)
}

fn exact_keys(args: &JsonValue, expected: &[&str]) -> bool {
    args.as_object().is_some_and(|rows| {
        rows.len() == expected.len()
            && expected
                .iter()
                .all(|key| rows.iter().any(|(k, _)| k == key))
    })
}

fn request_only(args: &JsonValue) -> Result<&str, String> {
    if !exact_keys(args, &["request_id"]) {
        return Err("Unknown tool or invalid arguments".into());
    }
    args.get("request_id")
        .and_then(JsonValue::as_str)
        .ok_or_else(|| "Unknown request identity".to_string())
}

fn handle_tool_call(
    shared: &Arc<(Mutex<ServerState>, Condvar)>,
    name: &str,
    args: &JsonValue,
) -> Result<JsonValue, String> {
    let mut guard = shared.0.lock().unwrap();
    ensure_call_policy(
        &mut guard,
        matches!(name, "sky_run" | "sky_run_plan" | "sky_submit"),
    )?;
    let install = guard.policy.installation.clone();
    let handoff = guard
        .policy
        .raw
        .get("handoff_only")
        .and_then(JsonValue::as_bool)
        == Some(true);
    let feedback = guard
        .policy
        .raw
        .get("parent_feedback")
        .and_then(JsonValue::as_bool)
        == Some(true);
    if handoff && !matches!(name, "sky_status" | "sky_result" | "sky_cancel") {
        return Err("Tool is unavailable in the handoff-only profile".into());
    }
    if feedback && matches!(name, "sky_run" | "sky_run_plan") {
        return Err("Use asynchronous tools when parent feedback is enabled".into());
    }

    match name {
        "sky_review" if feedback => {
            let ident = request_only(args)?;
            let job = guard.jobs.get(ident).ok_or("Unknown request identity")?;
            if job.final_receipt.is_some() {
                return Err("Worker has no pending parent review".into());
            }
            review::respond(&job.folder, &install, name, args)
        }
        "sky_feedback" if feedback => {
            let ident = args
                .get("request_id")
                .and_then(JsonValue::as_str)
                .ok_or("Unknown request identity")?
                .to_string();
            {
                let job = guard.jobs.get(&ident).ok_or("Unknown request identity")?;
                if job.final_receipt.is_some() {
                    return Err("Worker has no pending parent review".into());
                }
                review::respond(&job.folder, &install, name, args)?;
            }
            let job = guard.jobs.get(&ident).ok_or("Unknown request identity")?;
            Ok(job_status_json(job, &install))
        }
        "sky_policy" if args.as_object().is_some_and(|rows| rows.is_empty()) => {
            Ok(guard.policy.raw.clone())
        }
        "sky_submit" => {
            if feedback {
                // sky_submit is the normal parent-feedback submission path.
            } else if handoff {
                return Err("Tool is unavailable in the handoff-only profile".into());
            }
            if guard.closing {
                return Err("Server is closing".into());
            }
            let (ident, task, _) = submission_from_arguments(name, args)?;
            submit_job(shared, &mut guard, &ident, &task)?;
            // A standalone submit acknowledgement must survive immediate EOF.
            // wait_while releases the state lock during startup. The worker
            // notifies on ownership transfer and on every terminal failure.
            if matches!(guard.launcher, Launcher::Standalone(_)) {
                guard = shared
                    .1
                    .wait_while(guard, |state| {
                        let job = &state.jobs[&ident];
                        !job.worker_owned && job.final_receipt.is_none()
                    })
                    .unwrap();
            }
            Ok(job_status_json(&guard.jobs[&ident], &install))
        }
        "sky_status" => {
            let ident = request_only(args)?;
            let entry = guard
                .jobs
                .get_mut(ident)
                .ok_or("Unknown request identity")?;
            refresh_final_from_disk(entry);
            Ok(job_status_json(entry, &install))
        }
        "sky_cancel" => {
            let ident = request_only(args)?;
            let entry = guard
                .jobs
                .get_mut(ident)
                .ok_or("Unknown request identity")?;
            refresh_final_from_disk(entry);
            if entry.final_receipt.is_none() && !entry.folder.join("CANCEL").exists() {
                write_new_control(&entry.folder, "CANCEL", b"mcp_client")
                    .map_err(|e| format!("Cannot request cancellation: {e}"))?;
            }
            Ok(job_status_json(entry, &install))
        }
        "sky_result" => {
            let summary_only = summary_only(args)?;
            let ident = args
                .get("request_id")
                .and_then(JsonValue::as_str)
                .ok_or("Unknown request identity")?;
            if !exact_keys(
                args,
                if args.get("summary_only").is_some() {
                    &["request_id", "summary_only"]
                } else {
                    &["request_id"]
                },
            ) {
                return Err("Unknown tool or invalid arguments".into());
            }
            let return_file = guard
                .policy
                .raw
                .get("return_file")
                .and_then(JsonValue::as_str)
                .map(str::to_owned);
            let entry = guard
                .jobs
                .get_mut(ident)
                .ok_or("Unknown request identity")?;
            refresh_final_from_disk(entry);
            if summary_only && entry.final_receipt.is_some() {
                return Ok(terminal_result(
                    entry,
                    &install,
                    false,
                    return_file.as_deref(),
                ));
            }
            let (delivery, artifact) = checked_delivery(entry, &install, return_file.as_deref())
                .map_or((None, None), |(record, artifact)| (Some(record), artifact));
            let mut status_obj = match status_fields(entry, &install, delivery.as_deref()) {
                JsonValue::Object(f) => f,
                _ => vec![],
            };
            if let Some(artifact) = artifact {
                status_obj.push(("verified_artifact".into(), artifact));
            }
            status_obj.push((
                "evidence_directory".into(),
                JsonValue::String(entry.folder.display().to_string()),
            ));
            status_obj.push((
                "final".into(),
                delivery.map(Cow::into_owned).unwrap_or(JsonValue::Null),
            ));
            Ok(JsonValue::Object(status_obj))
        }
        _ => Err("Unknown tool or invalid arguments".into()),
    }
}

// ---- JSON-RPC framing, validation, and the nonblocking stdio loop.

fn tool_error_value(message: String) -> JsonValue {
    object(vec![
        (
            "content",
            JsonValue::Array(vec![object(vec![
                ("type", JsonValue::String("text".into())),
                ("text", JsonValue::String(message)),
            ])]),
        ),
        ("isError", JsonValue::Bool(true)),
    ])
}

fn rpc_id_key(id: &JsonValue) -> String {
    stringify(id)
}

fn cancel_notification(
    shared: &Arc<(Mutex<ServerState>, Condvar)>,
    params: &JsonValue,
    terminal_jobs: &BTreeMap<String, String>,
) {
    let Some(request_id) = params.get("requestId") else {
        return;
    };
    if !matches!(request_id, JsonValue::String(_)) && !matches!(request_id, JsonValue::Number(_)) {
        return;
    }
    let Some(job_id) = terminal_jobs.get(&rpc_id_key(request_id)) else {
        return;
    };
    let guard = shared.0.lock().unwrap();
    if let Some(job) = guard.jobs.get(job_id)
        && job.final_receipt.is_none()
        && !job.folder.join("CANCEL").exists()
    {
        let _ = write_new_control(&job.folder, "CANCEL", b"mcp_client");
    }
}

pub fn serve(policy_path: &Path, policy_sha: &str) -> i32 {
    serve_with(policy_path, policy_sha, Launcher::Package, false, None)
}

pub fn serve_standalone(policy_path: &Path, policy_sha: &str, binary: PathBuf) -> i32 {
    serve_standalone_with_replies(policy_path, policy_sha, binary, false)
}

pub fn serve_standalone_with_replies(
    policy_path: &Path,
    policy_sha: &str,
    binary: PathBuf,
    compact_replies: bool,
) -> i32 {
    serve_with(
        policy_path,
        policy_sha,
        Launcher::Standalone(binary),
        compact_replies,
        None,
    )
}

/// Bind this server to one operator-authored, content-addressed request.
/// Starting the server does not submit the request or apply any changes.
pub fn serve_standalone_prepared(
    policy_path: &Path,
    policy_sha: &str,
    binary: PathBuf,
    request_path: &Path,
    request_sha: &str,
) -> Result<i32, String> {
    let request = prepared::Request::load(request_path, request_sha, policy_sha)?;
    Ok(serve_with(
        policy_path,
        policy_sha,
        Launcher::Standalone(binary),
        true,
        Some(request),
    ))
}

pub fn verify_standalone(path: &Path, sha: &str, binary: PathBuf) -> Result<JsonValue, String> {
    Ok(Policy::load_and_verify(path, sha, &Launcher::Standalone(binary), true)?.raw)
}

fn serve_with(
    policy_path: &Path,
    policy_sha: &str,
    launcher: Launcher,
    compact_replies: bool,
    prepared: Option<prepared::Request>,
) -> i32 {
    // Policy and installation pins are checked at startup. The worker binary
    // digest is deferred until a job is admitted, so read-only sessions
    // (sky_policy/status/result) do not pay a multi-megabyte hash.
    let policy = match Policy::load_and_verify(policy_path, policy_sha, &launcher, false) {
        Ok(p) => p,
        Err(e) => {
            live_log::emit(vec![
                ("event".into(), JsonValue::String("mcp_error".into())),
                ("error".into(), JsonValue::String(e)),
            ]);
            return 2;
        }
    };
    if prepared.is_some()
        && ["parent_feedback", "handoff_only"]
            .iter()
            .any(|key| policy.raw.get(key).and_then(JsonValue::as_bool) == Some(true))
    {
        eprintln!("Prepared requests require a fixed single-task policy without parent feedback");
        return 2;
    }
    let prefix_len = policy_sha.len().min(24);
    let root = PathBuf::from(&policy.installation)
        .join("runs")
        .join(format!("agent-{}", &policy_sha[..prefix_len]));
    if let Err(e) = fs::create_dir_all(&root) {
        live_log::emit(vec![
            ("event".into(), JsonValue::String("mcp_error".into())),
            (
                "error".into(),
                JsonValue::String(format!("Cannot create runs root: {e}")),
            ),
        ]);
        return 2;
    }

    live_log::emit(vec![
        ("event".into(), JsonValue::String("mcp_start".into())),
        ("server".into(), JsonValue::String("sky-native-rust".into())),
        (
            "policy".into(),
            JsonValue::String(policy_path.display().to_string()),
        ),
    ]);

    let (_owner, jobs) = match jobs::open(&root, policy_sha) {
        Ok(state) => state,
        Err(error) => {
            eprintln!("{error}");
            return 2;
        }
    };
    if let Some(request) = &prepared
        && jobs
            .get(&request.id)
            .is_some_and(|job| job.task != request.task)
    {
        eprintln!("Prepared request conflicts with an existing task");
        return 2;
    }
    let shared = Arc::new((
        Mutex::new(ServerState {
            launcher,
            policy_path: policy_path.to_path_buf(),
            policy_sha: policy_sha.to_string(),
            policy,
            root,
            jobs,
            threads: Vec::new(),
            closing: false,
            seq: 0,
        }),
        Condvar::new(),
    ));

    // Restored jobs have no local wait thread. Deliver their terminal receipt to
    // synchronous subscribers too, including when a detached worker dies.
    let restored: Vec<_> = shared
        .0
        .lock()
        .unwrap()
        .jobs
        .values()
        .filter(|j| j.worker_owned)
        .map(|j| (j.request_id.clone(), j.folder.clone()))
        .collect();
    for (id, folder) in restored {
        let server = Arc::clone(&shared);
        let identity = id.clone();
        let handle = thread::spawn(move || {
            loop {
                {
                    let state = server.0.lock().unwrap();
                    if state.closing && state.jobs.get(&id).is_none_or(|j| j.waiting.is_none()) {
                        break;
                    }
                }
                if let Some(receipt) = read_final(&folder) {
                    complete_job(&server, &id, &folder, receipt);
                    break;
                }
                if let Ok(Some(_lease)) = jobs::try_guard(&folder, "WORKER.guard") {
                    let receipt = read_final(&folder).unwrap_or_else(|| {
                        object(vec![
                            ("state", JsonValue::String("INTERRUPTED".into())),
                            (
                                "error",
                                JsonValue::String("Worker exited before saving a result".into()),
                            ),
                            ("finished_at", JsonValue::Number(epoch_seconds_lexeme())),
                            (
                                "usage",
                                object(vec![("state", JsonValue::String("unknown".into()))]),
                            ),
                            ("retries", JsonValue::Number("0".into())),
                        ])
                    });
                    complete_job(&server, &id, &folder, receipt);
                    break;
                }
                thread::sleep(Duration::from_millis(100));
            }
        });
        shared.0.lock().unwrap().threads.push((identity, handle));
    }

    let stdin = io::stdin();
    let stdout: SharedOutput = Arc::new(Mutex::new(io::stdout()));
    let mut reader = io::BufReader::new(stdin.lock());
    let mut compact_replies = compact_replies;
    let mut initialized = false;
    let mut client_guide = ClientGuide::Codex;
    let mut terminal_jobs: BTreeMap<String, String> = BTreeMap::new();

    loop {
        let frame = match read_frame(&mut reader) {
            Ok(None) => break,
            Ok(Some(frame)) => frame,
            Err(_) => break,
        };
        let request = match parse_frame(&frame) {
            Ok(request) => request,
            Err(response) => {
                if write_response(&stdout, &response).is_err() {
                    break;
                }
                continue;
            }
        };
        let Some(id) = request.id else {
            if request.method == "notifications/cancelled" {
                cancel_notification(&shared, &request.params, &terminal_jobs);
            }
            continue;
        };

        let response = match request.method.as_str() {
            "initialize" => {
                let protocol = negotiate_protocol(
                    request
                        .params
                        .get("protocolVersion")
                        .and_then(JsonValue::as_str),
                );
                if !initialized {
                    client_guide = ClientGuide::negotiate(&request.params, &mut compact_replies);
                    initialized = true;
                }
                let instructions = {
                    let guard = shared.0.lock().unwrap();
                    if prepared.is_some() {
                        "Call sky_run with {} once for the operator-prepared task. Await SUCCEEDED before delivery. No retries or auto-apply.".to_owned()
                    } else if guard
                        .policy
                        .raw
                        .get("handoff_only")
                        .and_then(JsonValue::as_bool)
                        == Some(true)
                    {
                        client_guide.terminal("Submit the ordered plan with sky_run_plan and wait for its terminal result. Report the status and candidate. If the job fails, report the failure without retrying.")
                    } else if guard
                        .policy
                        .raw
                        .get("parent_feedback")
                        .and_then(JsonValue::as_bool)
                        == Some(true)
                    {
                        "Read sky_policy.".to_owned()
                    } else {
                        client_guide.terminal("Delegate only through Sky. Use sky_run once or sky_run_plan for related fixes. Check the terminal receipt and relevant diff. Expand review for risk, gaps or requirements. No hidden retries. The host controls its own tools.")
                    }
                };
                result_response(
                    id,
                    object(vec![
                        ("protocolVersion", JsonValue::String(protocol.into())),
                        (
                            "capabilities",
                            object(vec![(
                                "tools",
                                object(vec![("listChanged", JsonValue::Bool(false))]),
                            )]),
                        ),
                        (
                            "serverInfo",
                            object(vec![
                                ("name", JsonValue::String("sky".into())),
                                (
                                    "version",
                                    JsonValue::String(env!("CARGO_PKG_VERSION").into()),
                                ),
                            ]),
                        ),
                        ("instructions", JsonValue::String(instructions)),
                    ]),
                )
            }
            _ if !initialized => error_response(id, -32600, "Initialize before using tools"),
            "ping" => result_response(id, JsonValue::Object(vec![])),
            "tools/list" => result_response(
                id,
                if prepared.is_some() {
                    schema::prepared_tools()
                } else {
                    policy_tools(&shared.0.lock().unwrap().policy, client_guide)
                },
            ),
            "tools/call" => {
                let tool_name = request
                    .params
                    .get("name")
                    .and_then(JsonValue::as_str)
                    .unwrap_or("");
                let tool_args = request
                    .params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| JsonValue::Object(vec![]));
                let tool_args = if let Some(request) = &prepared {
                    match request.bind(tool_name, &tool_args) {
                        Ok(args) => args,
                        Err(error) => {
                            let response = result_response(id, tool_error_value(error));
                            if write_response(&stdout, &response).is_err() {
                                break;
                            }
                            continue;
                        }
                    }
                } else {
                    tool_args
                };
                if tool_args.as_object().is_none() {
                    result_response(
                        id,
                        tool_error_value("Expected object tool arguments".into()),
                    )
                } else if matches!(tool_name, "sky_run" | "sky_run_plan") {
                    let key = rpc_id_key(&id);
                    // An explicit false still requests the legacy full receipt.
                    let compact = compact_replies
                        && tool_args.get("summary_only").and_then(JsonValue::as_bool)
                            != Some(false);
                    match terminal_tool_call(
                        &shared,
                        tool_name,
                        &tool_args,
                        id.clone(),
                        Arc::clone(&stdout),
                        compact,
                    ) {
                        Ok(None) => {
                            if let Some(job_id) = terminal_job_name(&shared, &tool_args) {
                                terminal_jobs.insert(key, job_id);
                            }
                            continue;
                        }
                        Ok(Some(value)) => {
                            result_response(id, ReplyView::terminal(compact).render(&value))
                        }
                        Err(error) => result_response(id, tool_error_value(error)),
                    }
                } else {
                    let view = if compact_replies && tool_name == "sky_policy" {
                        ReplyView::Policy
                    } else {
                        ReplyView::Full
                    };
                    match handle_tool_call(&shared, tool_name, &tool_args) {
                        Ok(value) => result_response(id, view.render(&value)),
                        Err(error) => result_response(id, tool_error_value(error)),
                    }
                }
            }
            _ => error_response(id, -32601, "Method not found"),
        };

        if write_response(&stdout, &response).is_err() {
            break;
        }
    }

    drain_on_eof(&shared);
    live_log::emit(vec![(
        "event".into(),
        JsonValue::String("mcp_shutdown".into()),
    )]);
    0
}

/// Server shutdown after the client disconnected (stdin EOF).
///
/// Jobs whose native worker was spawned keep running: the worker persists its
/// own `FINAL.json` and a later session reads it via `sky_result`, so the
/// server neither cancels that work nor waits for it. Only server-owned jobs
/// (never spawned a worker, or a legacy Package worker) are completed here:
/// they are cancelled and drained exactly as before, and their threads are
/// joined so a queued response is not cut off by process exit.
fn drain_on_eof(shared: &Arc<(Mutex<ServerState>, Condvar)>) {
    let mut state = shared.0.lock().unwrap();
    state.closing = true;
    for job in state
        .jobs
        .values()
        .filter(|job| job.final_receipt.is_none() && job.waiting.is_none() && !job.worker_owned)
    {
        let _ = write_new_control(&job.folder, "CANCEL", b"server_shutdown");
    }
    // Worker deadlines bound this drain for server-owned jobs; every
    // completion is already atomic on disk.
    while state
        .jobs
        .values()
        .any(|job| job.final_receipt.is_none() && (!job.worker_owned || job.waiting.is_some()))
    {
        state = shared.1.wait(state).unwrap();
    }
    // Joining the drained server-owned workers preserves the Python close/join
    // ordering and prevents process exit from cutting off a queued response.
    // Detached-worker threads are dropped: their process keeps running and
    // owns its receipt.
    let handles = std::mem::take(&mut state.threads);
    drop(state);
    for (request_id, handle) in handles {
        let detached = shared
            .0
            .lock()
            .unwrap()
            .jobs
            .get(&request_id)
            .is_some_and(|job| job.worker_owned && job.final_receipt.is_none());
        if !detached {
            let _ = handle.join();
        }
    }
}

fn terminal_job_name(
    shared: &Arc<(Mutex<ServerState>, Condvar)>,
    args: &JsonValue,
) -> Option<String> {
    let request_id = args
        .get("request_id")
        .and_then(JsonValue::as_str)?
        .to_string();
    let guard = shared.0.lock().unwrap();
    guard.jobs.contains_key(&request_id).then_some(request_id)
}

#[cfg(test)]
mod tests;
