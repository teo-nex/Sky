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

pub const NATIVE_PINS: &[(&str, &str)] = &[
    ("config_sha256", "config.json"),
    ("engine_sha256", "runtime/engine.json"),
    ("python_path_sha256", "runtime/python.path"),
];
const PACKAGE_PINS: &[(&str, &str)] = &[
    ("manifest_sha256", "MANIFEST.json"),
    ("config_sha256", "config.json"),
    ("profile_sha256", "runtime/profile.json"),
];

/// Optional schema-2 policy pin verified by this server when present. The
/// registration owner must emit it for new policies; development policies
/// without the field are still checked against INSTALL.json when that receipt exists.
pub const NATIVE_WORKER_BINARY_PIN: &str = "binary_sha256";

fn worker_binary_relative() -> &'static str {
    if cfg!(windows) {
        "bin/sky-rs.exe"
    } else {
        "bin/sky-rs"
    }
}

#[derive(Clone)]
enum Launcher {
    Package,
    Standalone(PathBuf),
}

impl Launcher {
    fn command(&self, policy: &Policy) -> Result<Command, String> {
        let install = Path::new(&policy.installation);
        match self {
            Self::Standalone(binary) => {
                let mut cmd = Command::new(binary);
                cmd.arg("run").arg("--base").arg(install);
                cmd.arg("--engine").arg(&policy.engine);
                Ok(cmd)
            }
            Self::Package => {
                // A missing or unreadable interpreter pin is a closed failure.
                // In particular, never substitute a PATH lookup for the pinned installation.
                let python = fs::read_to_string(install.join("runtime/python.path"))
                    .map_err(|e| format!("Cannot read pinned Python interpreter: {e}"))?;
                let python = python.trim();
                if python.is_empty() {
                    return Err("Pinned Python interpreter is empty".into());
                }
                let mut cmd = Command::new(python);
                cmd.args(["-I", "-B"])
                    .arg(install.join("sky.py"))
                    .arg("run");
                Ok(cmd)
            }
        }
    }
}

#[derive(Clone)]
struct Policy {
    raw: JsonValue,
    project: String,
    installation: String,
    engine: String,
    model: Option<String>,
    write: Vec<String>,
    create: Vec<String>,
    checks: Vec<String>,
    check_timeout: u64,
    max_context_bytes: Option<u64>,
    max_jobs: usize,
    max_parallel: usize,
}

fn path_exists_including_dangling(path: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.to_string()),
    }
}

#[cfg(unix)]
type WorkerHashKey = (PathBuf, u64, u64, u64, i64, i64, i64, i64);

#[cfg(unix)]
static WORKER_HASH_CACHE: Mutex<Option<(WorkerHashKey, String)>> = Mutex::new(None);

/// Hash the worker binary, reusing a cached digest while its file identity
/// and ctime tuple is unchanged. Policy and receipt pins are still compared
/// on every call; only the expensive bytes-to-SHA step is cached.
fn worker_binary_sha(path: &Path) -> Result<String, String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let mut file =
            fs::File::open(path).map_err(|e| format!("Cannot open worker executable: {e}"))?;
        let identity = |file: &fs::File| -> Result<WorkerHashKey, String> {
            let meta = file
                .metadata()
                .map_err(|e| format!("Cannot stat worker executable: {e}"))?;
            if !meta.is_file() {
                return Err("Worker executable is not a regular file".into());
            }
            Ok((
                path.to_path_buf(),
                meta.dev(),
                meta.ino(),
                meta.len(),
                meta.mtime(),
                meta.mtime_nsec(),
                meta.ctime(),
                meta.ctime_nsec(),
            ))
        };
        let key = identity(&file)?;
        let mut cache = WORKER_HASH_CACHE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((_, hash)) = cache.as_ref().filter(|(cached, _)| *cached == key) {
            return Ok(hash.clone());
        }
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)
            .map_err(|e| format!("Cannot read worker executable: {e}"))?;
        if identity(&file)? != key {
            return Err("Worker executable changed during verification".into());
        }
        let hash = sha256::hex(&bytes);
        *cache = Some((key, hash.clone()));
        Ok(hash)
    }
    #[cfg(not(unix))]
    {
        let bytes = fs::read(path).map_err(|e| format!("Cannot read worker executable: {e}"))?;
        Ok(sha256::hex(&bytes))
    }
}

fn verify_worker_binary(installation: &str, binary: &Path, raw: &JsonValue) -> Result<(), String> {
    let install = Path::new(installation);
    let actual = binary
        .canonicalize()
        .map_err(|e| format!("Cannot resolve worker executable: {e}"))?;
    let installed = install.join(worker_binary_relative());
    if path_exists_including_dangling(&installed)? {
        let installed = installed
            .canonicalize()
            .map_err(|e| format!("Cannot resolve installed worker executable: {e}"))?;
        if actual != installed {
            return Err("Worker executable is outside the pinned installation".into());
        }
    }
    let actual_sha = worker_binary_sha(&actual)?;
    if let Some(pin) = raw.get(NATIVE_WORKER_BINARY_PIN) {
        let pin = pin
            .as_str()
            .ok_or("Invalid policy binary_sha256 pin".to_string())?;
        if pin != actual_sha {
            return Err("Pinned worker executable changed".into());
        }
    }
    let receipt_path = install.join("INSTALL.json");
    if path_exists_including_dangling(&receipt_path)? {
        let text = crate::contract::read_control_file(&receipt_path)
            .map_err(|e| format!("Cannot verify installation receipt: {e}"))?;
        let receipt = parse_json(&text).map_err(|_| "Invalid installation receipt".to_string())?;
        let expected = receipt
            .get("binary_sha256")
            .and_then(JsonValue::as_str)
            .ok_or("Installation receipt is missing binary_sha256")?;
        if expected != actual_sha {
            return Err("Installation receipt does not match the worker executable".into());
        }
    }
    Ok(())
}

impl Policy {
    fn load_and_verify(
        path: &Path,
        expected_sha: &str,
        launcher: &Launcher,
        verify_binary: bool,
    ) -> Result<Self, String> {
        let text = crate::contract::read_control_file(path)?;
        let actual_sha = sha256::hex(text.as_bytes());
        if actual_sha != expected_sha {
            return Err("Policy SHA mismatch; refusing work".into());
        }
        let raw = crate::json::parse_control(&text)
            .map_err(|_| "Policy is not valid JSON".to_string())?;
        let (schema, pins) = match launcher {
            Launcher::Package => (1, PACKAGE_PINS),
            Launcher::Standalone(_) => (2, NATIVE_PINS),
        };
        if raw.get("schema").and_then(JsonValue::as_u64) != Some(schema)
            || raw.get("allow_apply").and_then(JsonValue::as_bool) != Some(false)
            || raw.get("nested_workers").and_then(JsonValue::as_bool) != Some(false)
        {
            return Err("Invalid delegation policy".into());
        }
        let project = raw
            .get("project")
            .and_then(JsonValue::as_str)
            .ok_or("Missing policy.project")?
            .to_string();
        let installation = raw
            .get("installation")
            .and_then(JsonValue::as_str)
            .ok_or("Missing policy.installation")?
            .to_string();
        for (key, value) in [("project", &project), ("installation", &installation)] {
            let path = Path::new(value);
            if !path.is_absolute() {
                return Err(format!("Policy {key} must be an absolute canonical path"));
            }
            let canonical = path
                .canonicalize()
                .map_err(|e| format!("Policy {key} does not resolve: {e}"))?;
            if canonical != path {
                return Err(format!("Policy {key} must be an absolute canonical path"));
            }
        }
        let engine = match launcher {
            Launcher::Package => "",
            Launcher::Standalone(_) => match raw.get("engine").and_then(JsonValue::as_str) {
                Some(engine @ ("host" | "native_macos" | "docker" | "podman")) => engine,
                _ => return Err("Standalone policy requires an explicit supported engine".into()),
            },
        };
        for &(key, file) in pins {
            let expected = raw
                .get(key)
                .and_then(JsonValue::as_str)
                .ok_or_else(|| format!("Missing policy.{key}"))?;
            if file == "runtime/python.path"
                && expected == "absent"
                && matches!(launcher, Launcher::Standalone(_))
                && !path_exists_including_dangling(&Path::new(&installation).join(file))?
            {
                continue;
            }
            let content = crate::contract::read_control_file(&Path::new(&installation).join(file))
                .map_err(|e| format!("Cannot verify {file}: {e}"))?;
            if expected != sha256::hex(content.as_bytes()) {
                return Err(format!("Pinned installation file changed: {file}"));
            }
        }
        // Hashing the multi-megabyte worker binary on every read-only status
        // call dominated tool latency; only job submission or explicit verification pays
        // for it. Read-only tools never launch workers, so skipping the binary
        // verification there loses nothing: a swapped binary is still detected
        // before any job is accepted.
        if verify_binary {
            if let Launcher::Standalone(binary) = launcher {
                verify_worker_binary(&installation, binary, &raw)?;
            }
        }
        for key in ["parent_feedback", "handoff_only"] {
            if matches!(launcher, Launcher::Package)
                && raw.get(key).and_then(JsonValue::as_bool) == Some(true)
            {
                return Err(format!("{key} policies require the Python MCP adapter"));
            }
        }
        if raw
            .get("check_inputs")
            .is_some_and(|pins| pins.as_object().is_none())
        {
            return Err("Invalid policy.check_inputs".into());
        }
        let engine = engine.to_owned();
        if matches!(launcher, Launcher::Package)
            && (raw.get("model").is_some() || raw.get("max_context_bytes").is_some())
        {
            return Err("Per-policy model or context overrides require a standalone worker".into());
        }
        let model = match raw.get("model") {
            None => None,
            Some(value) => {
                let name = value
                    .as_str()
                    .filter(|name| crate::model_client::valid_model_name(name))
                    .ok_or("Invalid policy.model")?;
                Some(name.to_owned())
            }
        };
        let str_list = |key: &str| -> Result<Vec<String>, String> {
            let arr = raw
                .get(key)
                .and_then(JsonValue::as_array)
                .ok_or_else(|| format!("Missing policy.{key}"))?;
            arr.iter()
                .map(|v| {
                    v.as_str()
                        .map(String::from)
                        .ok_or_else(|| format!("Invalid string in policy.{key}"))
                })
                .collect()
        };
        let write = str_list("write")?;
        let create = str_list("create")?;
        if let Some(name) = raw.get("return_file") {
            let name = name.as_str().ok_or("Invalid policy.return_file")?;
            if !write.iter().chain(&create).any(|p| p == name) {
                return Err("policy.return_file is outside the writable scope".into());
            }
        }
        let checks = str_list("checks")?;
        for name in write.iter().chain(&create) {
            if name == "AGENTS.md" || name.starts_with(".sky-agent/") || name.starts_with(".codex/")
            {
                return Err("The agent integration policy is not a worker-editable input".into());
            }
        }
        if let Some(paths) = raw.get("scoped_inputs") {
            let paths = paths.as_array().ok_or("Invalid scoped input policy")?;
            let scoped: BTreeSet<&str> = paths
                .iter()
                .map(|v| v.as_str().ok_or("Invalid scoped input policy"))
                .collect::<Result<_, _>>()?;
            if !write.iter().all(|name| scoped.contains(name.as_str())) {
                return Err("Invalid scoped input policy".into());
            }
            if let Some(pins) = raw.get("check_inputs") {
                let pins = pins.as_object().ok_or("Invalid scoped input policy")?;
                if !pins.iter().all(|(name, _)| scoped.contains(name.as_str())) {
                    return Err("Invalid scoped input policy".into());
                }
            }
            if raw.get("exclude_media").and_then(JsonValue::as_bool) == Some(true) {
                return Err("Invalid media exclusion policy".into());
            }
        } else if raw.get("exclude_media").is_some()
            && raw.get("exclude_media").and_then(JsonValue::as_bool) != Some(true)
        {
            return Err("Invalid media exclusion policy".into());
        }
        if let Some(build) = raw.get("include_build_files") {
            let build = build.as_array().ok_or("Invalid exact build input policy")?;
            if !build.iter().all(|name| name.as_str().is_some()) {
                return Err("Invalid exact build input policy".into());
            }
        }
        let number = |key| {
            raw.get(key)
                .and_then(JsonValue::as_u64)
                .ok_or_else(|| format!("Invalid policy.{key}"))
        };
        let check_timeout = number("check_timeout")?;
        let max_context_bytes = match raw.get("max_context_bytes") {
            None => None,
            Some(value) => {
                let n = value
                    .as_u64()
                    .filter(|n| (1..=crate::sealed::MAX_CONTEXT_BUDGET).contains(n))
                    .ok_or("Invalid policy.max_context_bytes")?;
                Some(n)
            }
        };
        let max_jobs = number("max_jobs")?;
        let max_parallel = number("max_parallel")?;
        if !(1..=64).contains(&max_jobs)
            || !(1..=8).contains(&max_parallel)
            || !(1..=120).contains(&check_timeout)
            || !(1..=MAX_CHECKS).contains(&checks.len())
            || !(1..=MAX_WRITABLE_PATHS).contains(&(write.len() + create.len()))
        {
            return Err("Invalid delegation limits".into());
        }
        Ok(Self {
            raw,
            project,
            installation,
            engine,
            model,
            write,
            create,
            checks,
            check_timeout,
            max_context_bytes,
            max_jobs: max_jobs as usize,
            max_parallel: max_parallel as usize,
        })
    }
}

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

// ---- Worker execution and completion.

fn read_capped(path: &Path, max: usize) -> Result<Vec<u8>, io::Error> {
    let file = fs::File::open(path)?;
    let mut bytes = Vec::new();
    (&file).take(max as u64 + 1).read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn load_json_object(path: &Path) -> JsonValue {
    let Ok(bytes) = read_capped(path, MAX_MESSAGE_BYTES) else {
        return JsonValue::Object(vec![]);
    };
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return JsonValue::Object(vec![]);
    };
    parse_json(text)
        .ok()
        .filter(|value| value.as_object().is_some())
        .unwrap_or(JsonValue::Object(vec![]))
}

fn child_result(folder: &Path, returncode: i32, key_env: &str) -> JsonValue {
    let mut result = load_json_object(&folder.join("stdout.json"));
    if let Some(ok) = result.get("ok").and_then(JsonValue::as_bool) {
        if returncode == 0 && ok {
            return result;
        }
    } else {
        let error = if returncode != 0 {
            load_json_object(&folder.join("stderr.log"))
        } else {
            JsonValue::Object(vec![])
        };
        result = if error.get("ok").and_then(JsonValue::as_bool) == Some(false) {
            let mut rows = Vec::new();
            for key in ["error", "next_step"] {
                if let Some(value) = error.get(key) {
                    rows.push((key.to_string(), value.clone()));
                }
            }
            JsonValue::Object(rows)
        } else {
            JsonValue::Object(vec![])
        };
    }
    set_object_field(&mut result, "ok", JsonValue::Bool(false));
    let message = result
        .get("error")
        .and_then(JsonValue::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(|s| diagnostic_text(s.to_string(), key_env))
        .unwrap_or_else(|| {
            "Sky did not deliver a verified result; inspect retained stderr and raw evidence".into()
        });
    set_object_field(&mut result, "error", JsonValue::String(message));
    match result.get("next_step").and_then(JsonValue::as_str) {
        Some(next) => {
            let next = diagnostic_text(next.to_string(), key_env);
            set_object_field(&mut result, "next_step", JsonValue::String(next));
        }
        None => remove_object_field(&mut result, "next_step"),
    }
    result
}

fn process_return_code(status: std::process::ExitStatus) -> i32 {
    if let Some(code) = status.code() {
        return code;
    }
    #[cfg(unix)]
    if let Some(signal) = status.signal() {
        return -signal;
    }
    1
}

/// Classifies the terminal job state from the worker exit code, its result
/// payload and the presence of the cooperative cancellation marker.
fn classify_state(rc: i32, parsed: &JsonValue, cancel_exists: bool) -> &'static str {
    let status = parsed.get("status").and_then(JsonValue::as_str);
    let cancelled = status == Some("CANCELLED") || (status.is_none() && cancel_exists);
    if rc == 0 && parsed.get("ok").and_then(JsonValue::as_bool) == Some(true) {
        "SUCCEEDED"
    } else if cancelled {
        "CANCELLED"
    } else {
        "FAILED"
    }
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

/// Adopts a worker-authored receipt that landed after this server started
/// (a detached worker completing on its own). No-op when one is already known.
fn refresh_final_from_disk(entry: &mut JobEntry) {
    if entry.final_receipt.is_none() {
        if let Some(receipt) = read_final(&entry.folder) {
            entry.final_receipt = Some(receipt);
        }
    }
}

/// The job folder of an MCP-spawned worker, derived from its status file.
pub fn worker_job_folder() -> Option<PathBuf> {
    let status = std::env::var_os("SKY_STATUS_FILE")?;
    let status = PathBuf::from(&status);
    if status.as_os_str().is_empty() {
        return None;
    }
    status.parent().map(Path::to_path_buf)
}

/// Hold the job-specific lease through result publication, including after MCP EOF.
pub fn acquire_worker_lease() -> Result<Option<fs::File>, String> {
    let Some(folder) = worker_job_folder() else {
        return Ok(None);
    };
    let lease = jobs::try_guard(&folder, "WORKER.guard")?.ok_or("Job already owned")?;
    if folder.join("FINAL.json").exists() {
        return Err("Job already completed".into());
    }
    write_new_control(&folder, "WORKER.ready", b"1")?;
    Ok(Some(lease))
}

/// Builds the final receipt object in the exact shape both sides persist.
fn final_receipt_json(state: &str, exit_code: i32, result: &JsonValue) -> JsonValue {
    JsonValue::Object(vec![
        ("state".into(), JsonValue::String(state.into())),
        ("exit_code".into(), JsonValue::Number(exit_code.to_string())),
        ("result".into(), result.clone()),
        (
            "finished_at".into(),
            JsonValue::Number(epoch_seconds_lexeme()),
        ),
        ("retries".into(), JsonValue::Number("0".into())),
    ])
}

/// Persists the worker-authored final receipt into its job folder.
///
/// Called by a `sky-rs run` worker before exiting. Best-effort and exclusive:
/// a missing folder (interactive run) or an already-persisted receipt leaves
/// the folder untouched. Returns true only when this call wrote the receipt.
pub fn write_worker_final(
    folder: &Path,
    installation: Option<&str>,
    result: &JsonValue,
    exit_code: i32,
) -> bool {
    if !folder.is_dir() {
        return false;
    }
    let key_env = installation.map(installation_key_env).unwrap_or_default();
    let mut redacted = result.clone();
    if let Some(error) = redacted
        .get("error")
        .and_then(JsonValue::as_str)
        .map(str::to_owned)
    {
        set_object_field(
            &mut redacted,
            "error",
            JsonValue::String(diagnostic_text(error, &key_env)),
        );
    }
    if let Some(next) = redacted
        .get("next_step")
        .and_then(JsonValue::as_str)
        .map(str::to_owned)
    {
        set_object_field(
            &mut redacted,
            "next_step",
            JsonValue::String(diagnostic_text(next, &key_env)),
        );
    }
    let state = classify_state(exit_code, &redacted, folder.join("CANCEL").exists());
    let receipt = final_receipt_json(state, exit_code, &redacted);
    crate::native_fs::Root::open(folder)
        .and_then(|root| {
            root.create(
                "FINAL.json",
                &(stringify(&receipt) + "\n").as_bytes(),
                0o600,
            )
        })
        .is_ok()
}

fn read_final(folder: &Path) -> Option<JsonValue> {
    let text = crate::contract::read_control_file(&folder.join("FINAL.json")).ok()?;
    parse_json(&text).ok()
}

fn complete_job(
    shared: &Arc<(Mutex<ServerState>, Condvar)>,
    request_id: &str,
    folder: &Path,
    mut final_json: JsonValue,
) {
    // A native worker persists its own receipt before exiting; when one is
    // already on disk it is authoritative and the server only adopts it.
    if let Some(worker_receipt) = read_final(folder) {
        final_json = worker_receipt;
    } else if write_new_control(
        folder,
        "FINAL.json",
        &(stringify(&final_json) + "\n").as_bytes(),
    )
    .is_err()
    {
        final_json = object(vec![
            ("state", JsonValue::String("FAILED".into())),
            (
                "error",
                JsonValue::String("Could not persist final receipt".into()),
            ),
            ("finished_at", JsonValue::Number(epoch_seconds_lexeme())),
            ("retries", JsonValue::Number("0".into())),
        ]);
    }
    let state_str = final_json
        .get("state")
        .and_then(JsonValue::as_str)
        .unwrap_or("FAILED")
        .to_string();
    live_log::emit(vec![
        ("event".into(), JsonValue::String("mcp_job_done".into())),
        ("request_id".into(), JsonValue::String(request_id.into())),
        ("state".into(), JsonValue::String(state_str)),
    ]);

    let completion = {
        let (lock, _) = &**shared;
        let mut guard = lock.lock().unwrap();
        let installation = guard.policy.installation.clone();
        let return_file = guard
            .policy
            .raw
            .get("return_file")
            .and_then(JsonValue::as_str)
            .map(str::to_owned);
        if let Some(entry) = guard.jobs.get_mut(request_id) {
            entry.final_receipt = Some(final_json);
            let waiter = entry.waiting.take();
            let result = waiter.as_ref().map(|caller| {
                terminal_result(
                    entry,
                    &installation,
                    !caller.summary_only,
                    return_file.as_deref(),
                )
            });
            waiter.zip(result)
        } else {
            None
        }
    };
    shared.1.notify_all();
    if let Some((waiter, result)) = completion {
        let response = result_response(
            waiter.rpc_id,
            ReplyView::terminal(waiter.compact_reply).render(&result),
        );
        let _ = write_response(&waiter.out, &response);
    }
}

fn create_job_output(path: &Path) -> Result<fs::File, String> {
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| format!("Cannot create '{}': {e}", path.display()))
}

fn spawn_job_thread(
    shared: Arc<(Mutex<ServerState>, Condvar)>,
    request_id: String,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let (policy, cmd_result, folder, task, status_file, policy_path, policy_sha, native_worker) = {
            let guard = shared.0.lock().unwrap();
            let entry = &guard.jobs[&request_id];
            (
                guard.policy.clone(),
                guard.launcher.command(&guard.policy),
                entry.folder.clone(),
                entry.task.clone(),
                entry.status_file.clone(),
                guard.policy_path.clone(),
                guard.policy_sha.clone(),
                matches!(guard.launcher, Launcher::Standalone(_)),
            )
        };

        live_log::emit(vec![
            ("event".into(), JsonValue::String("mcp_job_start".into())),
            ("request_id".into(), JsonValue::String(request_id.clone())),
            (
                "folder".into(),
                JsonValue::String(folder.display().to_string()),
            ),
        ]);

        let mut cmd = match cmd_result {
            Ok(cmd) => cmd,
            Err(error) => {
                complete_job(
                    &shared,
                    &request_id,
                    &folder,
                    object(vec![
                        ("state", JsonValue::String("FAILED".into())),
                        ("error", JsonValue::String(error)),
                        ("worker_started", JsonValue::Bool(false)),
                        ("finished_at", JsonValue::Number(epoch_seconds_lexeme())),
                        ("retries", JsonValue::Number("0".into())),
                    ]),
                );
                return;
            }
        };

        cmd.arg("--project")
            .arg(&policy.project)
            .arg("--task-stdin")
            .arg("--check-timeout")
            .arg(policy.check_timeout.to_string())
            .arg("--cancel-file")
            .arg(folder.join("CANCEL"))
            .env("SKY_STATUS_FILE", &status_file)
            .stdin(Stdio::piped());
        if let Some(max_context_bytes) = policy.max_context_bytes {
            cmd.arg("--max-context-bytes")
                .arg(max_context_bytes.to_string());
        }
        if let Some(model) = &policy.model {
            cmd.arg(format!("--model={model}"));
        }

        for w in &policy.write {
            cmd.arg(format!("--write={w}"));
        }
        for c in &policy.create {
            cmd.arg(format!("--create={c}"));
        }
        for chk in &policy.checks {
            cmd.arg(format!("--check={chk}"));
        }
        cmd.arg("--mcp-input-policy")
            .arg(policy_path)
            .arg("--mcp-input-policy-sha256")
            .arg(policy_sha);
        if policy
            .raw
            .get("parent_feedback")
            .and_then(JsonValue::as_bool)
            == Some(true)
        {
            cmd.arg("--parent-feedback-control").arg(&folder);
        }

        let out_path = folder.join("stdout.json");
        let err_path = folder.join("stderr.log");
        let final_json = match (create_job_output(&out_path), create_job_output(&err_path)) {
            (Ok(out_f), Ok(err_f)) => {
                cmd.stdout(Stdio::from(out_f)).stderr(Stdio::piped());
                let key_env = installation_key_env(&policy.installation);
                match cmd.spawn() {
                    Ok(mut child) => {
                        let capture = child.stderr.take().map(|stderr| {
                            spawn_stderr_capture(stderr, err_f, redaction_secrets(&key_env))
                        });
                        if let Some(mut stdin) = child.stdin.take() {
                            // The task is never exposed in argv. A broken pipe only means the
                            // child rejected input already; wait below still collects its receipt.
                            let _ = stdin.write_all(task.as_bytes());
                            let _ = stdin.flush();
                        }
                        if native_worker {
                            while !folder.join("WORKER.ready").is_file() {
                                if !matches!(child.try_wait(), Ok(None)) {
                                    break;
                                }
                                thread::sleep(Duration::from_millis(10));
                            }
                            if folder.join("WORKER.ready").is_file() {
                                if let Some(entry) =
                                    shared.0.lock().unwrap().jobs.get_mut(&request_id)
                                {
                                    entry.worker_owned = true;
                                }
                                shared.1.notify_all();
                            }
                        }
                        let waited = child.wait();
                        let capture_error = match capture {
                            Some(handle) => join_stderr_capture(handle).err(),
                            None => Some("missing stderr capture pipe".to_string()),
                        };
                        match waited {
                            Ok(status) => {
                                if let Some(capture_error) = capture_error {
                                    object(vec![
                                        ("state", JsonValue::String("FAILED".into())),
                                        ("error", JsonValue::String(capture_error)),
                                        ("finished_at", JsonValue::Number(epoch_seconds_lexeme())),
                                        ("retries", JsonValue::Number("0".into())),
                                    ])
                                } else {
                                    let rc = process_return_code(status);
                                    let parsed = child_result(&folder, rc, &key_env);
                                    let state =
                                        classify_state(rc, &parsed, folder.join("CANCEL").exists());
                                    final_receipt_json(state, rc, &parsed)
                                }
                            }
                            Err(e) => {
                                let detail = match capture_error {
                                    Some(capture_error) => {
                                        format!("Wait failed: {e}; {capture_error}")
                                    }
                                    None => format!("Wait failed: {e}"),
                                };
                                object(vec![
                                    ("state", JsonValue::String("FAILED".into())),
                                    ("error", JsonValue::String(detail)),
                                    ("finished_at", JsonValue::Number(epoch_seconds_lexeme())),
                                    ("retries", JsonValue::Number("0".into())),
                                ])
                            }
                        }
                    }
                    Err(e) => object(vec![
                        ("state", JsonValue::String("FAILED".into())),
                        ("error", JsonValue::String(format!("Spawn failed: {e}"))),
                        ("worker_started", JsonValue::Bool(false)),
                        ("finished_at", JsonValue::Number(epoch_seconds_lexeme())),
                        ("retries", JsonValue::Number("0".into())),
                    ]),
                }
            }
            _ => object(vec![
                ("state", JsonValue::String("FAILED".into())),
                (
                    "error",
                    JsonValue::String("Could not create job output files".into()),
                ),
                ("worker_started", JsonValue::Bool(false)),
                ("finished_at", JsonValue::Number(epoch_seconds_lexeme())),
                ("retries", JsonValue::Number("0".into())),
            ]),
        };

        complete_job(&shared, &request_id, &folder, final_json);
    })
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
        if !valid_task(&task) {
            return Err(format!(
                "Task must contain 1–{MAX_TASK_CHARS} Unicode characters of nonblank text, without NUL"
            ));
        }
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
    if !valid_task(task) {
        return Err(format!(
            "Task must contain 1–{MAX_TASK_CHARS} Unicode characters of nonblank text, without NUL"
        ));
    }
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
        &(stringify(&req_json) + "\n").as_bytes(),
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

fn request_only<'a>(args: &'a JsonValue) -> Result<&'a str, String> {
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
    if let Some(job) = guard.jobs.get(job_id) {
        if job.final_receipt.is_none() && !job.folder.join("CANCEL").exists() {
            let _ = write_new_control(&job.folder, "CANCEL", b"mcp_client");
        }
    }
}

pub fn serve(policy_path: &Path, policy_sha: &str) -> i32 {
    serve_with(policy_path, policy_sha, Launcher::Package, false)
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
    )
}

pub fn verify_standalone(path: &Path, sha: &str, binary: PathBuf) -> Result<JsonValue, String> {
    Ok(Policy::load_and_verify(path, sha, &Launcher::Standalone(binary), true)?.raw)
}

fn serve_with(
    policy_path: &Path,
    policy_sha: &str,
    launcher: Launcher,
    compact_replies: bool,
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
                    client_guide = ClientGuide::from_initialize(&request.params);
                    initialized = true;
                }
                let instructions = {
                    let guard = shared.0.lock().unwrap();
                    if guard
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
                        client_guide.terminal("Delegate only through Sky. For one task call sky_run once. For related fixes use sky_run_plan once. Await the terminal result. No hidden retries. Parent bypass prevention is not established.")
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
                policy_tools(&shared.0.lock().unwrap().policy, client_guide),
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
