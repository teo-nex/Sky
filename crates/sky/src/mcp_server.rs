// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

//! Pure-Rust headless MCP stdio server (`sky mcp serve`), replacing the Python `agent.py` adapter.
//! Zero external dependencies, sub-5ms startup, live `state/status.json` progress in `sky_status`,
//! and structured JSONL logs to stderr.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[cfg(unix)]
use std::os::unix::process::ExitStatusExt;

use crate::json::{parse_control as parse_json, stringify, JsonValue};
use crate::live_log;
use crate::sealed::{
    Budgets, Draft, DraftContext, Policy as WorkerContractPolicy, PolicyRow, Requirement,
};
use crate::sha256;

#[path = "mcp_jobs.rs"]
mod jobs;
#[path = "mcp_review.rs"]
mod review;

const PROTOCOLS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

pub fn negotiate_protocol(requested: Option<&str>) -> &str {
    requested.filter(|version| PROTOCOLS.contains(version)).unwrap_or(PROTOCOLS[0])
}

const MAX_MESSAGE_BYTES: usize = 131_072;
const MAX_TASK_CHARS: usize = 1000;
const MAX_PLAN_STEPS: usize = 8;
const MAX_WRITABLE_PATHS: usize = 64;
const MAX_CHECKS: usize = 16;
const MIN_RUN_DISK_BYTES: u64 = 5 * 1024 * 1024 * 1024;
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
                cmd.args(["-I", "-B"]).arg(install.join("sky.py")).arg("run");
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
        let mut file = fs::File::open(path)
            .map_err(|e| format!("Cannot open worker executable: {e}"))?;
        let identity = |file: &fs::File| -> Result<WorkerHashKey, String> {
            let meta = file.metadata()
                .map_err(|e| format!("Cannot stat worker executable: {e}"))?;
            if !meta.is_file() {
                return Err("Worker executable is not a regular file".into());
            }
            Ok((path.to_path_buf(), meta.dev(), meta.ino(), meta.len(),
                meta.mtime(), meta.mtime_nsec(), meta.ctime(), meta.ctime_nsec()))
        };
        let key = identity(&file)?;
        let mut cache = WORKER_HASH_CACHE.lock()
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
    fn load_and_verify(path: &Path, expected_sha: &str, launcher: &Launcher, verify_binary: bool) -> Result<Self, String> {
        let text = crate::contract::read_control_file(path)?;
        let actual_sha = sha256::hex(text.as_bytes());
        if actual_sha != expected_sha {
            return Err("Policy SHA mismatch; refusing work".into());
        }
        let raw = crate::json::parse_control(&text).map_err(|_| "Policy is not valid JSON".to_string())?;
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
        if raw.get("check_inputs").is_some_and(|pins| pins.as_object().is_none()) {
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
            if name == "AGENTS.md" || name.starts_with(".sky-agent/") || name.starts_with(".codex/") {
                return Err("The agent integration policy is not a worker-editable input".into());
            }
        }
        if let Some(paths) = raw.get("scoped_inputs") {
            let paths = paths
                .as_array()
                .ok_or("Invalid scoped input policy")?;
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

fn valid_task(task: &str) -> bool {
    !task.trim().is_empty() && task.chars().count() <= MAX_TASK_CHARS && !task.contains('\0')
}

/// Seconds since the epoch as a sortable JSON number lexeme.
pub fn epoch_seconds_lexeme() -> String {
    let duration = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    format!("{}.{:03}", duration.as_secs(), duration.subsec_millis())
}

fn read_live_status(path: &Path) -> JsonValue {
    fs::read_to_string(path)
        .ok()
        .and_then(|s| parse_json(&s).ok())
        .unwrap_or(JsonValue::Null)
}

fn delivered_final<'a>(entry: &'a JobEntry, installation: &str) -> Option<Cow<'a, JsonValue>> {
    checked_delivery(entry, installation, None).map(|(record, _)| record)
}

fn checked_delivery<'a>(
    entry: &'a JobEntry,
    installation: &str,
    return_file: Option<&str>,
) -> Option<(Cow<'a, JsonValue>, Option<JsonValue>)> {
    let record = entry.final_receipt.as_ref()?;
    if record.get("state").and_then(JsonValue::as_str) != Some("SUCCEEDED") {
        return Some((Cow::Borrowed(record), None));
    }
    if let Some(details) = record.get("result")
        && let Ok(artifact) = crate::candidate_delivery::verify_delivery(Path::new(installation), details, return_file)
    {
        return Some((Cow::Borrowed(record), artifact));
    }
    let mut failure = vec![
        ("ok".into(), JsonValue::Bool(false)),
        (
            "error".into(),
            JsonValue::String(
                "CANDIDATE_INVALIDATED: verified candidate changed or is missing".into(),
            ),
        ),
    ];
    if let Some(result) = record.get("result") {
        for key in ["usage", "run_id", "worker_telemetry"] {
            if let Some(value) = result.get(key) {
                failure.push((key.into(), value.clone()));
            }
        }
    }
    Some((Cow::Owned(JsonValue::Object(vec![
        ("state".into(), JsonValue::String("FAILED".into())),
        ("result".into(), JsonValue::Object(failure)),
    ])), None))
}

fn job_status_json(entry: &JobEntry, installation: &str) -> JsonValue {
    status_fields(entry, installation, delivered_final(entry, installation).as_deref())
}

fn status_fields(entry: &JobEntry, installation: &str, delivery: Option<&JsonValue>) -> JsonValue {
    let state = match delivery {
        Some(f) => f
            .get("state")
            .and_then(JsonValue::as_str)
            .unwrap_or("FAILED")
            .to_string(),
        None if review::awaiting(&entry.folder, installation) => "AWAITING_REVIEW".into(),
        None => "RUNNING".to_string(),
    };
    let cancel_requested = entry.folder.join("CANCEL").exists();
    let stderr = entry.folder.join("stderr.log");
    let runs = Path::new(installation).join("runs");
    let live_log = delivery.and_then(|r| r.get("result")?.get("run_id")?.as_str())
        .filter(|id| id.strip_prefix("run-").is_some_and(|hex| hex.len() == 32
            && hex.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))))
        .map(|id| runs.join(id).join("events.jsonl"))
        .filter(|p| p.is_file() && p.canonicalize().ok().as_ref() == Some(p))
        .or_else(|| (stderr.is_file() && stderr.canonicalize().ok().as_ref() == Some(&stderr)).then_some(stderr));
    let mut fields = vec![
        ("request_id".into(), JsonValue::String(entry.request_id.clone())),
        ("state".into(), JsonValue::String(state.clone())),
        ("cancel_requested".into(), JsonValue::Bool(cancel_requested)),
        ("retries".into(), JsonValue::Number("0".into())),
        (
            "live_log".into(),
            live_log.map(|p| JsonValue::String(p.display().to_string())).unwrap_or(JsonValue::Null),
        ),
        (
            "job_stderr".into(),
            JsonValue::String(entry.folder.join("stderr.log").display().to_string()),
        ),
        ("live_status".into(), read_live_status(&entry.status_file)),
    ];
    if let Some(f) = delivery {
        let details = f.get("result").unwrap_or(f);
        for key in ["model", "model_source"] {
            if let Some(value) = details.get(key) {
                fields.push((key.into(), value.clone()));
            }
        }
        if state != "SUCCEEDED" {
            append_failure_summary(&mut fields, details);
        }
    }
    JsonValue::Object(fields)
}

/// Project only terminal diagnostics needed by the parent and guided client.
pub fn append_failure_summary(fields: &mut Vec<(String, JsonValue)>, details: &JsonValue) {
    for key in ["status", "error", "error_code", "next_step", "timed_out_checks", "cancel_source"] {
        if let Some(value) = details.get(key) {
            fields.push((key.into(), value.clone()));
        }
    }
    if matches!(details.get("status").and_then(JsonValue::as_str), Some("NEEDS_CONTEXT" | "BLOCKED")) {
        if let Some(text) = details.get("handoff_text").and_then(JsonValue::as_str)
            .filter(|text| !text.is_empty() && text.chars().count() <= crate::session::MAX_HANDOFF_TEXT_CHARS) {
            fields.push(("handoff_text".into(), JsonValue::String(text.into())));
        }
    }
    for key in ["check_id", "executable"] {
        if let Some(value) = details.get(key).and_then(JsonValue::as_str) {
            fields.push((key.into(), JsonValue::String(value.into())));
        }
    }
    let Some(check) = details.get("last_failed_check") else { return };
    let Some(id) = check.get("id").and_then(JsonValue::as_str) else { return };
    let Some(exit) = check.get("exit_code").and_then(JsonValue::as_i64)
        .and_then(|code| i32::try_from(code).ok()) else { return };
    if crate::sealed::validate_id_syntax(id).is_ok() {
        fields.push(("last_failed_check".into(), object(vec![
            ("id", JsonValue::String(id.into())),
            ("exit_code", JsonValue::Number(exit.to_string())),
        ])));
    }
}

fn ascii_json_len(compact_unicode: &str) -> usize {
    let mut len = 0;
    for ch in compact_unicode.chars() {
        len += if ch.is_ascii() {
            1
        } else if (ch as u32) <= 0xffff {
            6
        } else {
            12
        };
    }
    len
}

fn terminal_result(entry: &JobEntry, installation: &str, legacy_final: bool, return_file: Option<&str>) -> JsonValue {
    let (final_record, artifact) = checked_delivery(entry, installation, return_file)
        .unwrap_or((Cow::Owned(JsonValue::Null), None));
    let state = final_record
        .get("state")
        .and_then(JsonValue::as_str)
        .unwrap_or("FAILED")
        .to_string();
    let details = final_record.get("result").unwrap_or(&final_record);
    let mut fields = vec![
        ("request_id".to_string(), JsonValue::String(entry.request_id.clone())),
        ("state".to_string(), JsonValue::String(state.clone())),
        (
            "evidence_directory".to_string(),
            JsonValue::String(entry.folder.display().to_string()),
        ),
        (
            "usage".to_string(),
            details
                .get("usage")
                .cloned()
                .unwrap_or_else(|| object(vec![("state", JsonValue::String("unknown".into()))])),
        ),
    ];
    let names: &[&str] = if state == "SUCCEEDED" {
        &[
            "candidate",
            "candidate_revision",
            "candidate_receipt_sha256",
            "changed_file_count",
            "source_changed_without_apply",
            "checks",
        ]
    } else {
        append_failure_summary(&mut fields, details);
        &[]
    };
    for key in names.iter().chain(["model", "model_source", "run_id", "final", "worker_telemetry"].iter()) {
        if let Some(value) = details.get(key) {
            fields.push(((*key).to_string(), value.clone()));
        }
    }
    if let Some(artifact) = artifact {
        fields.push(("verified_artifact".into(), artifact));
    }
    let compact = stringify(&JsonValue::Object(fields.clone()));
    fields.push((
        "summary_json_bytes".to_string(),
        JsonValue::Number(ascii_json_len(&compact).to_string()),
    ));
    if legacy_final {
        // The first Rust standalone client consumed the receipt under `final`.
        // Keep that compatibility field outside the Python summary byte count.
        fields.push(("final".to_string(), final_record.into_owned()));
    }
    JsonValue::Object(fields)
}

pub const TERMINAL_TOOL_TIMEOUT_SECONDS: u64 = 720;

/// Guidance for terminal MCP calls executed inside a yielding Codex tool cell.
pub fn codex_terminal_call(description: &str) -> String {
    let yield_ms = TERMINAL_TOOL_TIMEOUT_SECONDS * 1000;
    format!(
        "{description} In Codex Code Mode, start functions.exec with this exact first line:\n\
         // @exec: {{\"yield_time_ms\": {yield_ms}}}\n\
         Chain the requested follow-up operations in this same cell. Await Sky; check isError, parse content[0].text, \
         and require state SUCCEEDED. Then await each explicitly requested delivery, read or check in order, stopping on error. \
         Return the final result or first failure; without follow-ups return the Sky receipt. If the cell yields, resume it with functions.wait and yield_time_ms={yield_ms}."
    )
}

/// Select prompt wording once per MCP connection. Older clients that omit
/// clientInfo retain the original Codex instructions.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ClientGuide {
    Codex,
    Native,
}

impl ClientGuide {
    pub fn from_initialize(params: &JsonValue) -> Self {
        match params.get("clientInfo").and_then(|v| v.get("name")).and_then(JsonValue::as_str) {
            None | Some("") => Self::Codex,
            Some(name) if name.to_ascii_lowercase().split(|c: char| !c.is_ascii_alphanumeric())
                .find(|token| !token.is_empty() && *token != "openai") == Some("codex") => Self::Codex,
            Some(_) => Self::Native,
        }
    }

    pub fn terminal(self, description: &str) -> String {
        match self {
            Self::Codex => codex_terminal_call(description),
            Self::Native => description.to_owned(),
        }
    }
}

fn tool_schema(name: &str, desc: &str, props: Vec<(String, JsonValue)>, required: &[&str]) -> JsonValue {
    JsonValue::Object(vec![
        ("name".into(), JsonValue::String(name.into())),
        ("description".into(), JsonValue::String(desc.into())),
        (
            "inputSchema".into(),
            JsonValue::Object(vec![
                ("type".into(), JsonValue::String("object".into())),
                ("properties".into(), JsonValue::Object(props)),
                (
                    "required".into(),
                    JsonValue::Array(
                        required
                            .iter()
                            .map(|s| JsonValue::String((*s).into()))
                            .collect(),
                    ),
                ),
                ("additionalProperties".into(), JsonValue::Bool(false)),
            ]),
        ),
    ])
}

pub fn tools_list_json() -> JsonValue {
    tools_for_client(ClientGuide::Codex)
}

fn tools_for_client(guide: ClientGuide) -> JsonValue {
    let id_prop = || {
        object(vec![
            ("type", JsonValue::String("string".into())),
            (
                "pattern",
                JsonValue::String("^[A-Za-z0-9_-]{1,64}$".into()),
            ),
        ])
    };
    let task_prop = || {
        object(vec![
            ("type", JsonValue::String("string".into())),
            ("minLength", JsonValue::Number("1".into())),
            (
                "maxLength",
                JsonValue::Number(MAX_TASK_CHARS.to_string()),
            ),
        ])
    };
    let summary_prop = || object(vec![
        ("type", JsonValue::String("boolean".into())),
        ("description", JsonValue::String("Use true for status, candidate identity, checks and any requested inline artifact without the full worker record.".into())),
    ]);
    let lifecycle = |name: &str, desc: &str| {
        tool_schema(name, desc, vec![("request_id".into(), id_prop())], &["request_id"])
    };
    JsonValue::Object(vec![(
        "tools".into(),
        JsonValue::Array(vec![
            tool_schema(
                "sky_policy",
                "Read operator scope, limits and enforcement limitations. No inference.",
                vec![],
                &[],
            ),
            tool_schema(
                "sky_submit",
                "Submit one coding worker through Sky; fixed operator scope/model/checks. Idempotent request_id; no retries or auto-apply.",
                vec![("request_id".into(), id_prop()), ("task".into(), task_prop())],
                &["request_id", "task"],
            ),
            lifecycle(
                "sky_status",
                "Read job lifecycle state; RUNNING is not a successful solution.",
            ),
            lifecycle(
                "sky_cancel",
                "Request cooperative cancellation; poll until terminal, retain all evidence.",
            ),
            tool_schema(
                "sky_result",
                "Read terminal result and evidence paths. Use summary_only for compact status.",
                vec![
                    ("request_id".into(), id_prop()),
                    (
                        "summary_only".into(),
                        object(vec![("type", JsonValue::String("boolean".into()))]),
                    ),
                ],
                &["request_id"],
            ),
            tool_schema(
                "sky_run",
                &guide.terminal("Submit one coding worker and wait for its terminal status and candidate. If the caller identified a brief in the project, reference it and add only instructions missing from that brief. The worker reads the files. request_id is idempotent. The candidate is never applied automatically."),
                vec![("request_id".into(), id_prop()), ("task".into(), task_prop()), ("summary_only".into(), summary_prop())],
                &["request_id", "task"],
            ),
            tool_schema(
                "sky_run_plan",
                &guide.terminal("Delegate a related set of fixes in one call and wait for one verified candidate. Provide ordered steps on the same project. A single worker follows them in one workspace with the configured scope and checks. Combined steps including numbering must fit 1000 characters. Use this for related fixes and stop after the terminal result. The candidate is never applied automatically."),
                vec![
                    ("request_id".into(), id_prop()),
                    ("summary_only".into(), summary_prop()),
                    (
                        "steps".into(),
                        object(vec![
                            ("type", JsonValue::String("array".into())),
                            ("items", task_prop()),
                            ("minItems", JsonValue::Number("1".into())),
                            (
                                "maxItems",
                                JsonValue::Number(MAX_PLAN_STEPS.to_string()),
                            ),
                        ]),
                    ),
                ],
                &["request_id", "steps"],
            ),
        ]),
    )])
}

fn policy_tools(policy: &Policy, guide: ClientGuide) -> JsonValue {
    let mut doc = tools_for_client(guide);
    let JsonValue::Object(fields) = &mut doc else {
        panic!("static tools");
    };
    let tools_index = fields
        .iter()
        .position(|(key, _)| key == "tools")
        .expect("tool list");
    let tools = match &mut fields[tools_index].1 {
        JsonValue::Array(rows) => rows,
        _ => panic!("tool list"),
    };
    let feedback = policy.raw.get("parent_feedback").and_then(JsonValue::as_bool) == Some(true);
    let id = || {
        object(vec![
            ("type", JsonValue::String("string".into())),
            (
                "pattern",
                JsonValue::String("^[A-Za-z0-9_-]{1,64}$".into()),
            ),
        ])
    };
    if feedback {
        tools.retain(|t| {
            !matches!(
                t.get("name").and_then(JsonValue::as_str),
                Some("sky_run" | "sky_run_plan")
            )
        });
        tools.push(tool_schema(
            "sky_review",
            "Read verified candidate and current review identity. No inference.",
            vec![("request_id".into(), id())],
            &["request_id"],
        ));
        tools.push(tool_schema(
            "sky_feedback",
            "Accept, reject, or send concrete comments to the SAME worker. No reset of history, time or counters.",
            vec![
                ("request_id".into(), id()),
                (
                    "round".into(),
                    object(vec![
                        ("type", JsonValue::String("integer".into())),
                        ("minimum", JsonValue::Number("1".into())),
                    ]),
                ),
                (
                    "request_sha256".into(),
                    object(vec![("type", JsonValue::String("string".into()))]),
                ),
                (
                    "decision".into(),
                    object(vec![
                        ("type", JsonValue::String("string".into())),
                        (
                            "enum",
                            JsonValue::Array(vec![
                                JsonValue::String("accept".into()),
                                JsonValue::String("revise".into()),
                                JsonValue::String("reject".into()),
                            ]),
                        ),
                    ]),
                ),
                (
                    "feedback".into(),
                    object(vec![
                        ("type", JsonValue::String("string".into())),
                        ("maxLength", JsonValue::Number("16000".into())),
                    ]),
                ),
            ],
            &["request_id", "round", "request_sha256", "decision", "feedback"],
        ));
    }
    if policy.raw.get("handoff_only").and_then(JsonValue::as_bool) == Some(true) {
        tools.retain(|t| {
            matches!(
                t.get("name").and_then(JsonValue::as_str),
                Some("sky_run_plan" | "sky_status" | "sky_result" | "sky_cancel")
            )
        });
    }
    parse_json(&stringify(&doc)).expect("valid tool schemas")
}

// ---- Project preflight. This mirrors the admission performed by beta/agent.py
// before REQUEST.json is published; no failed admission may spend max_jobs.

const SELECT_MAX_FILE: u64 = crate::candidate_delivery::MAX_FILE;
const SELECT_MAX_TOTAL: u64 = crate::candidate_delivery::MAX_TOTAL;
const SELECT_MAX_FILES: usize = crate::candidate_delivery::MAX_FILES;

const FORBIDDEN_COMPONENTS: &[&str] = &[
    "private",
    "reference",
    ".git",
    ".hg",
    ".svn",
    "__pycache__",
    ".env",
    "credentials",
    "secrets",
    ".ssh",
    ".aws",
    ".azure",
    ".gnupg",
    ".npmrc",
    ".pypirc",
    ".netrc",
    ".git-credentials",
];
const PUBLIC_DOT_COMPONENTS: &[&str] = &[
    ".github",
    ".cargo",
    ".gitignore",
    ".gitattributes",
    ".editorconfig",
    ".clippy.toml",
    ".eslintrc.json",
    ".eslintrc",
    ".prettierrc",
    ".prettierrc.json",
    ".npmignore",
];
const IGNORED_COMPONENTS: &[&str] = &[
    "node_modules",
    "target",
    "vendor",
    ".venv",
    "venv",
    ".next",
    ".cache",
    "dist",
    "build",
    ".tox",
    ".pytest_cache",
];

fn excluded_project_component(component: &str) -> bool {
    let lower = component.to_lowercase();
    (component.starts_with('.') && !PUBLIC_DOT_COMPONENTS.contains(&component))
        || IGNORED_COMPONENTS.contains(&lower.as_str())
        || FORBIDDEN_COMPONENTS.contains(&lower.as_str())
        || lower.starts_with(".env.")
        || lower.ends_with(".pem")
        || lower.ends_with(".key")
        || lower.ends_with(".p12")
        || lower.ends_with(".pfx")
}

fn windows_reserved(component: &str) -> bool {
    let stem = component.split('.').next().unwrap_or(component).to_lowercase();
    matches!(stem.as_str(), "con" | "prn" | "aux" | "nul")
        || (stem.len() == 4
            && (stem.starts_with("com") || stem.starts_with("lpt"))
            && stem.as_bytes()[3].is_ascii_digit()
            && stem.as_bytes()[3] != b'0')
}

fn validate_project_path(name: &str, allow_build: bool) -> Result<(), String> {
    if name.is_empty()
        || name.len() > 240
        || name.contains('\\')
        || name.contains(':')
        || name.chars().any(|c| (c as u32) < 32)
        || name.starts_with('/')
    {
        return Err(format!("Invalid portable relative path: {name}"));
    }
    let mut parts = name.split('/').peekable();
    while let Some(component) = parts.next() {
        if component.is_empty()
            || component == "."
            || component == ".."
            || component.trim_end_matches([' ', '.']) != component
            || (excluded_project_component(component)
                && !(allow_build
                    && component.eq_ignore_ascii_case("build")
                    && parts.peek().is_some()))
            || windows_reserved(component)
        {
            return Err(format!("Invalid portable relative path: {name}"));
        }
    }
    Ok(())
}

fn media_file(name: &str) -> bool {
    Path::new(name)
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|s| {
            matches!(
                s.to_ascii_lowercase().as_str(),
                "aac"
                    | "avif"
                    | "bmp"
                    | "flac"
                    | "gif"
                    | "ico"
                    | "jpeg"
                    | "jpg"
                    | "m4a"
                    | "m4v"
                    | "mkv"
                    | "mov"
                    | "mp3"
                    | "mp4"
                    | "ogg"
                    | "ogv"
                    | "png"
                    | "tif"
                    | "tiff"
                    | "wav"
                    | "webm"
                    | "webp"
            )
        })
}

fn walk_project_files(
    project: &Path,
    relative: &str,
    out: &mut Vec<String>,
    depth: usize,
    exclude_media: bool,
) -> Result<(), String> {
    if depth > 64 {
        return Err("Project directory nesting exceeds 64 levels".into());
    }
    let dir = if relative.is_empty() {
        project.to_path_buf()
    } else {
        project.join(relative)
    };
    for entry in fs::read_dir(&dir).map_err(|e| format!("cannot list '{}': {e}", dir.display()))? {
        let entry = entry.map_err(|e| format!("cannot list '{}': {e}", dir.display()))?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| format!("non-UTF-8 path under '{}'", dir.display()))?;
        if excluded_project_component(&name) {
            continue;
        }
        let child_rel = if relative.is_empty() {
            name.clone()
        } else {
            format!("{relative}/{name}")
        };
        validate_project_path(&child_rel, false)?;
        let meta = fs::symlink_metadata(dir.join(&name))
            .map_err(|e| format!("cannot inspect '{child_rel}': {e}"))?;
        if meta.file_type().is_symlink() {
            return Err(format!("Symlink path forbidden: {child_rel}"));
        }
        if meta.is_dir() {
            walk_project_files(project, &child_rel, out, depth + 1, exclude_media)?;
        } else if meta.is_file() {
            if !(exclude_media && media_file(&name)) {
                out.push(child_rel);
                if out.len() > SELECT_MAX_FILES {
                    return Err("Repository snapshot file-count limit exceeded".into());
                }
            }
        } else {
            return Err(format!("Only ordinary project files are supported: {child_rel}"));
        }
    }
    Ok(())
}

fn select_policy_files(policy: &Policy) -> Result<(BTreeMap<String, String>, bool), String> {
    let project = Path::new(&policy.project);
    let exclude_media = policy.raw.get("exclude_media").and_then(JsonValue::as_bool) == Some(true);
    let scoped_names = match policy.raw.get("scoped_inputs") {
        Some(value) => Some(
            value
                .as_array()
                .ok_or("Invalid scoped input policy")?
                .iter()
                .map(|v| {
                    v.as_str()
                        .map(str::to_string)
                        .ok_or("Invalid scoped input policy".into())
                })
                .collect::<Result<Vec<String>, String>>()?,
        ),
        None => None,
    };
    if exclude_media && scoped_names.is_some() {
        return Err("--exclude-media conflicts with --scoped".into());
    }
    let mut build = match policy.raw.get("include_build_files") {
        Some(value) => value
            .as_array()
            .ok_or("Invalid exact build input policy")?
            .iter()
            .map(|v| {
                v.as_str()
                    .map(str::to_string)
                    .ok_or("Invalid exact build input policy".into())
            })
            .collect::<Result<Vec<String>, String>>()?,
        None => Vec::new(),
    };
    build.sort();
    build.dedup();
    let buildset: BTreeSet<_> = build.iter().cloned().collect();
    for name in &build {
        validate_project_path(name, true)?;
        if !name
            .rsplit_once('/')
            .is_some_and(|(parent, _)| parent.split('/').any(|s| s.eq_ignore_ascii_case("build")))
        {
            return Err("--include-build-file requires an exact path below build/".into());
        }
    }

    let mut names = Vec::new();
    if let Some(input_names) = &scoped_names {
        let mut seen = BTreeSet::new();
        for name in input_names {
            validate_project_path(name, buildset.contains(name))?;
            if !seen.insert(name.clone()) {
                continue;
            }
            let meta = fs::symlink_metadata(project.join(name))
                .map_err(|_| format!("Scoped input file is missing: {name}"))?;
            if meta.file_type().is_symlink() {
                return Err(format!("Scoped input is a symlink: {name}"));
            }
            if !meta.is_file() {
                return Err(format!("Scoped input is not a regular file: {name}"));
            }
            names.push(name.clone());
        }
        names.sort();
    } else {
        walk_project_files(project, "", &mut names, 0, exclude_media)?;
    }
    names.extend(build.iter().cloned());
    names.sort();
    names.dedup();
    if names.is_empty() {
        return Err("No selected project files".into());
    }
    if names.len() > SELECT_MAX_FILES {
        return Err(format!(
            "Repository snapshot file-count limit exceeded: at least {} selected files (limit: {}).",
            names.len(),
            SELECT_MAX_FILES
        ));
    }

    let root = crate::native_fs::Root::open(project)?;
    let mut files = BTreeMap::new();
    let mut folded = BTreeSet::new();
    let mut total = 0u64;
    for name in names {
        let meta = fs::symlink_metadata(project.join(&name))
            .map_err(|_| format!("cannot inspect scoped input '{name}'"))?;
        if meta.len() > SELECT_MAX_FILE {
            return Err(format!(
                "Repository snapshot per-file limit exceeded: {name:?} is {} bytes (limit: {} bytes).",
                meta.len(),
                SELECT_MAX_FILE
            ));
        }
        let fold = crate::contract::security_name_fold(&name);
        if !folded.insert(fold) {
            return Err("Case-colliding project paths".into());
        }
        let snapshot = root
            .read(&name, SELECT_MAX_FILE as usize)?
            .ok_or_else(|| format!("Selected file disappeared: {name}"))?;
        if snapshot.mode & 0o7000 != 0 {
            return Err(format!("Special mode on selected file: {name}"));
        }
        total = total.saturating_add(snapshot.bytes.len() as u64);
        if total > SELECT_MAX_TOTAL {
            return Err(format!(
                "Repository snapshot total-size limit exceeded: at least {total} bytes (limit: {} bytes).",
                SELECT_MAX_TOTAL
            ));
        }
        files.insert(name, snapshot.sha256);
    }
    Ok((files, scoped_names.is_some()))
}

fn validate_job_scope(
    policy: &Policy,
    files: &BTreeMap<String, String>,
    scoped: bool,
) -> Result<Vec<String>, String> {
    let project = Path::new(&policy.project);
    let mut writes = BTreeSet::new();
    for path in &policy.write {
        validate_project_path(path, false)?;
        if !files.contains_key(path) {
            return Err(format!("Writable paths must already exist and be selected: {path}"));
        }
        writes.insert(path.clone());
    }
    let mut creates = BTreeSet::new();
    let mut occupied: BTreeSet<String> = files
        .keys()
        .map(|name| crate::contract::security_name_fold(name))
        .collect();
    let input_dirs: BTreeSet<PathBuf> = if scoped {
        files
            .keys()
            .filter_map(|name| Path::new(name).parent().map(|p| project.join(p)))
            .collect()
    } else {
        BTreeSet::new()
    };
    for path in &policy.create {
        validate_project_path(path, false)?;
        let fold = crate::contract::security_name_fold(path);
        if occupied.contains(&fold) {
            return Err(format!("Create paths must be absent: {path}"));
        }
        let target = project.join(path);
        if fs::symlink_metadata(&target).is_ok() {
            return Err(format!("Create paths must be absent: {path}"));
        }
        let parent = target
            .parent()
            .ok_or_else(|| format!("Invalid create path: {path}"))?;
        let meta = fs::symlink_metadata(parent)
            .map_err(|_| format!("Create path parent must exist: {path}"))?;
        if !meta.is_dir() || meta.file_type().is_symlink() {
            return Err(format!("Create path parent must be a real directory: {path}"));
        }
        if scoped && !input_dirs.contains(parent) {
            return Err(format!("Select an input under the create path parent directory: {path}"));
        }
        occupied.insert(fold);
        creates.insert(path.clone());
    }
    if writes.is_empty() && creates.is_empty() || writes.len() + creates.len() > MAX_WRITABLE_PATHS {
        return Err(format!(
            "Declare 1-{MAX_WRITABLE_PATHS} distinct writable paths across --write and --create"
        ));
    }
    if writes.iter().any(|w| creates.contains(w)) {
        return Err("A path cannot be both --write and --create".into());
    }
    let mut writable: Vec<String> = writes.iter().chain(creates.iter()).cloned().collect();
    writable.sort();
    Ok(writable)
}

fn parse_check_command(text: &str) -> Result<Vec<String>, String> {
    let mut argv = Vec::new();
    let mut token = String::new();
    let mut started = false;
    let mut single = false;
    let mut double = false;
    let mut escaped = false;
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\0' {
            return Err("Check must be a bounded argv command".into());
        }
        if escaped {
            token.push(ch);
            started = true;
            escaped = false;
            continue;
        }
        if single {
            if ch == '\'' {
                single = false;
            } else {
                token.push(ch);
            }
            continue;
        }
        if double {
            match ch {
                '"' => double = false,
                '\\' if matches!(chars.peek(), Some('"' | '\\')) => escaped = true,
                _ => token.push(ch),
            }
            continue;
        }
        match ch {
            '\\' => {
                escaped = true;
                started = true;
            }
            '\'' => {
                single = true;
                started = true;
            }
            '"' => {
                double = true;
                started = true;
            }
            ' ' | '\t' | '\r' | '\n' => {
                if started {
                    argv.push(std::mem::take(&mut token));
                    started = false;
                }
            }
            c => {
                token.push(c);
                started = true;
            }
        }
    }
    if escaped || single || double {
        return Err("Check has an unterminated quote or escape".into());
    }
    if started {
        argv.push(token);
    }
    if argv.is_empty() || argv.len() > 48 || argv.iter().map(String::len).sum::<usize>() > 2000 {
        return Err("Check must be a bounded argv command".into());
    }
    let bin = &mut argv[0];
    if bin.is_empty()
        || bin.contains('/')
        || bin.contains('\\')
        || !bin
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'))
    {
        return Err("Use a tool basename in the pinned image PATH".into());
    }
    if bin == "python" {
        *bin = "python3".to_string();
    }
    Ok(argv)
}

fn contract_budgets(context_chars: u64) -> Budgets {
    Budgets {
        model_calls: 32,
        tool_calls: 96,
        seconds: 600,
        context_chars,
    }
}

const VERIFY_CANDIDATE: &str = "When the full candidate is ready, call code_verify with complete=true. It runs all declared checks. If a check fails, use its diagnostic to repair the candidate in this session and verify again.";

fn contract_documents(
    files: &[String],
    writable: &[String],
    commands: &[Vec<String>],
    timeout: u64,
    context_chars: u64,
    task: &str,
) -> Result<(Draft, WorkerContractPolicy), String> {
    if commands.is_empty() || commands.len() > MAX_CHECKS {
        return Err("Declare 1-16 acceptance checks".into());
    }
    let goal = format!(
        "{task}\nRead selected files yourself. Only edit within the sealed writable scope. {VERIFY_CANDIDATE}"
    );
    if goal.trim().is_empty() || goal.chars().count() > 4000 {
        return Err("Goal must contain 1-4000 characters".into());
    }
    let check_ids: Vec<String> = if commands.len() == 1 {
        vec!["acceptance".to_string()]
    } else {
        (0..commands.len()).map(|i| format!("check{}", i + 1)).collect()
    };
    let command_ids: Vec<String> = check_ids.iter().map(|id| format!("run_{id}")).collect();
    let rows: Vec<PolicyRow> = commands
        .iter()
        .zip(check_ids.iter())
        .map(|(argv, id)| PolicyRow {
            id: id.clone(),
            argv: argv.clone(),
            cwd: ".".to_string(),
            timeout,
        })
        .collect();
    let command_rows: Vec<PolicyRow> = rows
        .iter()
        .zip(command_ids.iter())
        .map(|(row, id)| PolicyRow {
            id: id.clone(),
            ..row.clone()
        })
        .collect();
    let budget = contract_budgets(context_chars);
    let draft = Draft {
        schema_version: 2,
        task_id: "beta-project".to_string(),
        goal,
        inputs: files.to_vec(),
        write_scope: writable.to_vec(),
        checks: check_ids.clone(),
        commands: command_ids,
        context: DraftContext {
            summary: "Read selected project files; do not preload source.".to_string(),
        },
        requirements: vec![Requirement {
            text: task.to_string(),
            source: "user".to_string(),
            checks: check_ids,
        }],
        budgets: budget.clone(),
        raw_json: JsonValue::Null,
    };
    let policy = WorkerContractPolicy {
        read: files.to_vec(),
        write: writable.to_vec(),
        checks: rows,
        commands: command_rows,
        budgets: budget,
        raw_json: JsonValue::Null,
    };
    Ok((draft, policy))
}

fn available_space(path: &Path) -> Result<u64, String> {
    #[cfg(unix)]
    {
        let stats = rustix::fs::statfs(path).map_err(|_| "cannot measure volume".to_string())?;
        #[cfg(target_os = "macos")]
        let unit = stats.f_bsize as u64;
        #[cfg(not(target_os = "macos"))]
        let unit = stats.f_frsize as u64;
        return Ok(stats.f_bavail.saturating_mul(unit));
    }
    #[cfg(windows)]
    {
        crate::winffi::available_space(path)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        Err("cannot measure volume on this platform".into())
    }
}

fn preflight_job(policy: &Policy, task: &str) -> Result<(), String> {
    let installation = Path::new(&policy.installation);
    if available_space(installation)? < MIN_RUN_DISK_BYTES {
        return Err("At least 5 GiB must be available on the installation volume".into());
    }
    let (files, scoped) = select_policy_files(policy)?;
    let writable = validate_job_scope(policy, &files, scoped)?;
    let commands: Vec<Vec<String>> = policy
        .checks
        .iter()
        .map(|check| parse_check_command(check))
        .collect::<Result<_, _>>()?;
    if policy.engine == "host" {
        for argv in &commands {
            crate::command::host_check_supported(argv)?;
        }
    }
    if let Some(pins) = policy.raw.get("check_inputs") {
        for (name, expected) in pins.as_object().ok_or("Invalid policy.check_inputs")? {
            let expected = expected.as_str().ok_or("Invalid policy.check_inputs")?;
            if writable.contains(name) || files.get(name) != Some(&expected.to_string()) {
                return Err(
                    "Pinned acceptance inputs have changed; review the project configuration".into(),
                );
            }
        }
    }
    let names: Vec<String> = files.keys().cloned().collect();
    let (draft, worker_policy) = contract_documents(
        &names,
        &writable,
        &commands,
        policy.check_timeout,
        policy
            .max_context_bytes
            .unwrap_or(crate::sealed::DEFAULT_CONTEXT_BUDGET),
        task,
    )?;
    crate::envelope::seal(Path::new(&policy.project), &draft, &worker_policy)
        .map_err(|e| format!("Contract rejected during preflight: {e}"))?;
    Ok(())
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

/// Collects the secret values that must never appear in diagnostics.
pub fn redaction_secrets(key_env: &str) -> Vec<String> {
    let mut secrets = Vec::new();
    for name in [key_env, "SKY_EPHEMERAL_KEY", "SKY_WORKER_ROUTE_TOKEN"] {
        if name.is_empty() {
            continue;
        }
        if let Ok(secret) = std::env::var(name) {
            if !secret.is_empty() {
                secrets.push(secret);
            }
        }
    }
    secrets.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(&b)));
    secrets.dedup();
    secrets
}

/// Bounds and redacts one diagnostic string for a parent-facing receipt.
pub fn diagnostic_text(mut text: String, key_env: &str) -> String {
    for secret in redaction_secrets(key_env) {
        text = text.replace(&secret, "[redacted]");
    }
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(1200)
        .collect()
}

struct RedactingWriter<W: Write> {
    inner: W,
    secrets: Vec<Vec<u8>>,
    pending: Vec<u8>,
    written: usize,
    max_output: usize,
    saturated: bool,
}

impl<W: Write> RedactingWriter<W> {
    fn new(inner: W, secrets: Vec<Vec<u8>>, max_output: usize) -> Self {
        Self {
            inner,
            secrets,
            pending: Vec::new(),
            written: 0,
            max_output,
            saturated: max_output == 0,
        }
    }

    fn emit(&mut self, bytes: &[u8]) -> io::Result<()> {
        if self.saturated {
            return Ok(());
        }
        let available = self.max_output.saturating_sub(self.written);
        let count = available.min(bytes.len());
        if count > 0 {
            self.inner.write_all(&bytes[..count])?;
            self.written += count;
        }
        if self.written >= self.max_output {
            self.saturated = true;
        }
        Ok(())
    }

    fn earliest_secret(&self) -> Option<(usize, usize)> {
        let mut best: Option<(usize, usize)> = None;
        for secret in &self.secrets {
            if secret.is_empty() || secret.len() > self.pending.len() {
                continue;
            }
            let found = self
                .pending
                .windows(secret.len())
                .position(|window| window == secret.as_slice());
            if let Some(position) = found {
                let candidate = (position, secret.len());
                if best.is_none_or(|(old_position, old_len)| {
                    position < old_position || (position == old_position && secret.len() > old_len)
                }) {
                    best = Some(candidate);
                }
            }
        }
        best
    }

    fn suffix_secret_prefix_len(&self) -> usize {
        let max_secret = self.secrets.iter().map(Vec::len).max().unwrap_or(0);
        let upper = self.pending.len().min(max_secret.saturating_sub(1));
        (1..=upper)
            .rev()
            .find(|&length| {
                let suffix = &self.pending[self.pending.len() - length..];
                self.secrets
                    .iter()
                    .any(|secret| secret.len() > length && secret.starts_with(suffix))
            })
            .unwrap_or(0)
    }

    fn append(&mut self, chunk: &[u8]) -> io::Result<()> {
        if self.saturated {
            return Ok(());
        }
        self.pending.extend_from_slice(chunk);
        loop {
            if self.saturated {
                return Ok(());
            }
            if let Some((position, length)) = self.earliest_secret() {
                if position > 0 {
                    let plain = self.pending[..position].to_vec();
                    self.emit(&plain)?;
                }
                if self.saturated {
                    return Ok(());
                }
                self.emit(b"[redacted]")?;
                if self.saturated {
                    return Ok(());
                }
                self.pending.drain(..position + length);
                continue;
            }
            let keep = self.suffix_secret_prefix_len();
            let emit_len = self.pending.len().saturating_sub(keep);
            if emit_len == 0 {
                return Ok(());
            }
            let plain = self.pending[..emit_len].to_vec();
            self.emit(&plain)?;
            self.pending.drain(..emit_len);
            return Ok(());
        }
    }

    fn finish(mut self) -> io::Result<W> {
        if !self.saturated && !self.pending.is_empty() {
            let plain = std::mem::take(&mut self.pending);
            self.emit(&plain)?;
        }
        self.inner.flush()?;
        Ok(self.inner)
    }
}

fn spawn_stderr_capture(
    mut input: impl Read + Send + 'static,
    output: fs::File,
    secrets: Vec<String>,
) -> thread::JoinHandle<io::Result<()>> {
    thread::spawn(move || {
        // Python beta/agent.py retains raw stderr. This port deliberately
        // improves on that behavior: exact key material redacted from terminal
        // diagnostics is also redacted before bytes reach job stderr.log. The
        // per-run bridge token is generated inside the child and is not knowable
        // here; an externally supplied SKY_WORKER_ROUTE_TOKEN is covered.
        let secrets: Vec<Vec<u8>> = secrets.into_iter().map(String::into_bytes).collect();
        let mut writer = RedactingWriter::new(output, secrets, JOB_STDERR_CAPTURE_BYTES);
        let mut buffer = [0u8; 8192];
        loop {
            match input.read(&mut buffer) {
                Ok(0) => break,
                Ok(count) => writer.append(&buffer[..count])?,
                Err(error) => return Err(error),
            }
        }
        writer.finish().map(|_| ())
    })
}

fn join_stderr_capture(handle: thread::JoinHandle<io::Result<()>>) -> Result<(), String> {
    handle
        .join()
        .map_err(|_| "stderr capture thread failed".to_string())?
        .map_err(|error| format!("stderr capture failed: {error}"))
}

/// Reads the API-key environment variable name pinned by the installation.
pub fn installation_key_env(installation: &str) -> String {
    crate::contract::read_control_file(&Path::new(installation).join("config.json"))
        .ok()
        .and_then(|text| parse_json(&text).ok())
        .and_then(|config| {
            config
                .get("api_key_env")
                .and_then(JsonValue::as_str)
                .map(str::to_string)
        })
        .unwrap_or_default()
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

/// Keep operator diagnostics on the MCP response without appending them to the
/// model's conversation. The full result remains available through sky_result.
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
            Self::Receipt if value.get("state").and_then(JsonValue::as_str) == Some("SUCCEEDED") => &[
                "usage", "worker_telemetry", "summary_json_bytes", "model", "model_source", "run_id", "final",
            ],
            _ => return tool_value(value),
        };
        let Some(fields) = value.as_object() else { return tool_value(value) };
        let (diagnostics, visible): (Vec<_>, Vec<_>) = fields.iter().cloned()
            .partition(|(key, _)| diagnostic_fields.contains(&key.as_str()));
        if diagnostics.is_empty() { return tool_value(value); }
        let mut reply = tool_value(&JsonValue::Object(visible));
        set_object_field(&mut reply, "_meta", object(vec![
            ("io.github.teo-nex/sky-diagnostics".into(), JsonValue::Object(diagnostics)),
        ]));
        reply
    }

    fn terminal(compact: bool) -> Self {
        if compact { Self::Receipt } else { Self::Full }
    }
}

fn result_response(id: JsonValue, result: JsonValue) -> JsonValue {
    object(vec![
        ("jsonrpc", JsonValue::String("2.0".into())),
        ("id", id),
        ("result", result),
    ])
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
    let Some(folder) = worker_job_folder() else { return Ok(None); };
    let lease = jobs::try_guard(&folder, "WORKER.guard")?.ok_or("Job already owned")?;
    if folder.join("FINAL.json").exists() { return Err("Job already completed".into()); }
    write_new_control(&folder, "WORKER.ready", b"1")?;
    Ok(Some(lease))
}

/// Builds the final receipt object in the exact shape both sides persist.
fn final_receipt_json(state: &str, exit_code: i32, result: &JsonValue) -> JsonValue {
    JsonValue::Object(vec![
        ("state".into(), JsonValue::String(state.into())),
        ("exit_code".into(), JsonValue::Number(exit_code.to_string())),
        ("result".into(), result.clone()),
        ("finished_at".into(), JsonValue::Number(epoch_seconds_lexeme())),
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
    if let Some(error) = redacted.get("error").and_then(JsonValue::as_str).map(str::to_owned) {
        set_object_field(
            &mut redacted,
            "error",
            JsonValue::String(diagnostic_text(error, &key_env)),
        );
    }
    if let Some(next) = redacted.get("next_step").and_then(JsonValue::as_str).map(str::to_owned) {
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
            root.create("FINAL.json", &(stringify(&receipt) + "\n").as_bytes(), 0o600)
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
    } else if write_new_control(folder, "FINAL.json", &(stringify(&final_json) + "\n").as_bytes())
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
        let return_file = guard.policy.raw.get("return_file").and_then(JsonValue::as_str).map(str::to_owned);
        if let Some(entry) = guard.jobs.get_mut(request_id) {
            entry.final_receipt = Some(final_json);
            let waiter = entry.waiting.take();
            let result = waiter
                .as_ref()
                .map(|caller| terminal_result(entry, &installation, !caller.summary_only, return_file.as_deref()));
            waiter.zip(result)
        } else {
            None
        }
    };
    shared.1.notify_all();
    if let Some((waiter, result)) = completion {
        let response = result_response(waiter.rpc_id, ReplyView::terminal(waiter.compact_reply).render(&result));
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
            ("folder".into(), JsonValue::String(folder.display().to_string())),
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
        cmd.arg("--mcp-input-policy").arg(policy_path)
            .arg("--mcp-input-policy-sha256").arg(policy_sha);
        if policy.raw.get("parent_feedback").and_then(JsonValue::as_bool) == Some(true) {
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
                                if !matches!(child.try_wait(), Ok(None)) { break; }
                                thread::sleep(Duration::from_millis(10));
                            }
                            if folder.join("WORKER.ready").is_file() {
                                if let Some(entry) = shared.0.lock().unwrap().jobs.get_mut(&request_id) {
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
                                    let state = classify_state(rc, &parsed, folder.join("CANCEL").exists());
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
        Some(value) => value.as_bool().ok_or_else(|| "summary_only must be a boolean".into()),
    }
}

fn submission_from_arguments(name: &str, args: &JsonValue) -> Result<(String, String, bool), String> {
    let rows = args.as_object().ok_or("Expected object tool arguments")?;
    let has_format = matches!(name, "sky_run" | "sky_run_plan") && args.get("summary_only").is_some();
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
    if guard.jobs.values().filter(|job| {
        !job.final_receipt.as_ref().is_some_and(|r|
            r.get("state").and_then(JsonValue::as_str) == Some("FAILED") &&
            r.get("worker_started").and_then(JsonValue::as_bool) == Some(false))
    }).count() >= guard.policy.max_jobs {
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
        let folder = guard.root.join(format!("job-{}-{}", live_log::now_ms(), guard.seq));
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
        ("session_project", if guard.policy.raw.get("session").is_some() {
            JsonValue::String(guard.policy.project.clone())
        } else { JsonValue::Null }),
        ("started_at", JsonValue::Number(epoch_seconds_lexeme())),
        ("retries", JsonValue::Number("0".into())),
    ]);
    write_new_control(&folder, "REQUEST.json", &(stringify(&req_json) + "\n").as_bytes())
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
    guard.policy = Policy::load_and_verify(&guard.policy_path, &guard.policy_sha, &guard.launcher, verify_binary)?;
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
    let handoff = guard.policy.raw.get("handoff_only").and_then(JsonValue::as_bool) == Some(true);
    let feedback = guard.policy.raw.get("parent_feedback").and_then(JsonValue::as_bool) == Some(true);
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
    let return_file = guard.policy.raw.get("return_file").and_then(JsonValue::as_str).map(str::to_owned);
    let entry = guard
        .jobs
        .get_mut(&ident)
        .ok_or("Unknown request identity")?;
    if entry.final_receipt.is_some() {
        return Ok(Some(terminal_result(entry, &install, !summary_only, return_file.as_deref())));
    }
    if entry.waiting.is_some() {
        return Err("A caller already awaits this job; use sky_status or sky_result".into());
    }
    entry.waiting = Some(TerminalWaiter { rpc_id, out, summary_only, compact_reply });
    Ok(None)
}

fn exact_keys(args: &JsonValue, expected: &[&str]) -> bool {
    args.as_object().is_some_and(|rows| {
        rows.len() == expected.len() && expected.iter().all(|key| rows.iter().any(|(k, _)| k == key))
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
    ensure_call_policy(&mut guard, matches!(name, "sky_run" | "sky_run_plan" | "sky_submit"))?;
    let install = guard.policy.installation.clone();
    let handoff = guard.policy.raw.get("handoff_only").and_then(JsonValue::as_bool) == Some(true);
    let feedback = guard.policy.raw.get("parent_feedback").and_then(JsonValue::as_bool) == Some(true);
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
            let entry = guard.jobs.get_mut(ident).ok_or("Unknown request identity")?;
            refresh_final_from_disk(entry);
            Ok(job_status_json(entry, &install))
        }
        "sky_cancel" => {
            let ident = request_only(args)?;
            let entry = guard.jobs.get_mut(ident).ok_or("Unknown request identity")?;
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
            if !exact_keys(args, if args.get("summary_only").is_some() {
                &["request_id", "summary_only"]
            } else {
                &["request_id"]
            }) {
                return Err("Unknown tool or invalid arguments".into());
            }
            let return_file = guard
                .policy
                .raw
                .get("return_file")
                .and_then(JsonValue::as_str)
                .map(str::to_owned);
            let entry = guard.jobs.get_mut(ident).ok_or("Unknown request identity")?;
            refresh_final_from_disk(entry);
            if summary_only && entry.final_receipt.is_some() {
                return Ok(terminal_result(entry, &install, false, return_file.as_deref()));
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

struct RpcRequest {
    id: Option<JsonValue>,
    method: String,
    params: JsonValue,
}

fn validate_envelope(value: &JsonValue) -> Result<RpcRequest, String> {
    if value.as_object().is_none() {
        return Err("Invalid JSON-RPC request".into());
    }
    if value.get("jsonrpc").and_then(JsonValue::as_str) != Some("2.0") {
        return Err("Invalid JSON-RPC request".into());
    }
    let method = value
        .get("method")
        .and_then(JsonValue::as_str)
        .ok_or("Invalid JSON-RPC request")?
        .to_string();
    let params = match value.get("params") {
        None => JsonValue::Object(vec![]),
        Some(params) if params.as_object().is_some() => params.clone(),
        Some(_) => return Err("Expected object params".into()),
    };
    let id = match value.get("id") {
        None | Some(JsonValue::Null) => None,
        Some(id @ JsonValue::String(_)) => Some(id.clone()),
        Some(id @ JsonValue::Number(_)) if id.as_integer_lexeme().is_some() => Some(id.clone()),
        Some(_) => return Err("Invalid JSON-RPC id".into()),
    };
    Ok(RpcRequest { id, method, params })
}

struct Frame {
    bytes: Vec<u8>,
    oversized: bool,
}

fn read_frame(reader: &mut impl BufRead) -> io::Result<Option<Frame>> {
    let mut bytes = Vec::new();
    let n = reader
        .take(MAX_MESSAGE_BYTES as u64 + 1)
        .read_until(b'\n', &mut bytes)?;
    if n == 0 {
        return Ok(None);
    }
    Ok(Some(Frame {
        oversized: bytes.len() > MAX_MESSAGE_BYTES,
        bytes,
    }))
}

fn error_response(id: JsonValue, code: i32, message: &str) -> JsonValue {
    object(vec![
        ("jsonrpc", JsonValue::String("2.0".into())),
        ("id", id),
        (
            "error",
            object(vec![
                ("code", JsonValue::Number(code.to_string())),
                ("message", JsonValue::String(message.into())),
            ]),
        ),
    ])
}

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
    if !matches!(request_id, JsonValue::String(_))
        && !matches!(request_id, JsonValue::Number(_))
    {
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

pub fn serve_standalone_with_replies(policy_path: &Path, policy_sha: &str, binary: PathBuf, compact_replies: bool) -> i32 {
    serve_with(policy_path, policy_sha, Launcher::Standalone(binary), compact_replies)
}

pub fn verify_standalone(path: &Path, sha: &str, binary: PathBuf) -> Result<JsonValue, String> {
    Ok(Policy::load_and_verify(path, sha, &Launcher::Standalone(binary), true)?.raw)
}

fn serve_with(policy_path: &Path, policy_sha: &str, launcher: Launcher, compact_replies: bool) -> i32 {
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
    let restored: Vec<_> = shared.0.lock().unwrap().jobs.values()
        .filter(|j| j.worker_owned).map(|j| (j.request_id.clone(), j.folder.clone())).collect();
    for (id, folder) in restored {
        let server = Arc::clone(&shared);
        let identity = id.clone();
        let handle = thread::spawn(move || loop {
            {
                let state = server.0.lock().unwrap();
                if state.closing && state.jobs.get(&id).is_none_or(|j| j.waiting.is_none()) { break; }
            }
            if let Some(receipt) = read_final(&folder) {
                complete_job(&server, &id, &folder, receipt);
                break;
            }
            if let Ok(Some(_lease)) = jobs::try_guard(&folder, "WORKER.guard") {
                let receipt = read_final(&folder).unwrap_or_else(|| object(vec![
                    ("state", JsonValue::String("INTERRUPTED".into())),
                    ("error", JsonValue::String("Worker exited before saving a result".into())),
                    ("finished_at", JsonValue::Number(epoch_seconds_lexeme())),
                    ("usage", object(vec![("state", JsonValue::String("unknown".into()))])),
                    ("retries", JsonValue::Number("0".into())),
                ]));
                complete_job(&server, &id, &folder, receipt);
                break;
            }
            thread::sleep(Duration::from_millis(100));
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
        if frame.oversized {
            let response = error_response(
                JsonValue::Null,
                -32700,
                "MCP message exceeds the framing limit",
            );
            if write_response(&stdout, &response).is_err() {
                break;
            }
            // Match the Python reader: only the capped prefix was consumed, so
            // the surviving loop discards/responds to the remaining fragments.
            continue;
        }
        if frame.bytes.last() != Some(&b'\n') {
            let response = error_response(
                JsonValue::Null,
                -32700,
                "MCP message exceeds the framing limit",
            );
            if write_response(&stdout, &response).is_err() {
                break;
            }
            continue;
        }
        let text = match std::str::from_utf8(&frame.bytes) {
            Ok(text) => text,
            Err(_) => {
                let response = error_response(JsonValue::Null, -32700, "Parse error");
                if write_response(&stdout, &response).is_err() {
                    break;
                }
                continue;
            }
        };
        let req = match parse_json(text) {
            Ok(value) => value,
            Err(_) => {
                let response = error_response(JsonValue::Null, -32700, "Parse error");
                if write_response(&stdout, &response).is_err() {
                    break;
                }
                continue;
            }
        };
        let request = match validate_envelope(&req) {
            Ok(request) => request,
            Err(message) => {
                let response = error_response(JsonValue::Null, -32600, &message);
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
                    request.params.get("protocolVersion").and_then(JsonValue::as_str),
                );
                if !initialized {
                    client_guide = ClientGuide::from_initialize(&request.params);
                    initialized = true;
                }
                let instructions = {
                    let guard = shared.0.lock().unwrap();
                    if guard.policy.raw.get("handoff_only").and_then(JsonValue::as_bool) == Some(true) {
                        client_guide.terminal("Submit the ordered plan with sky_run_plan and wait for its terminal result. Report the status and candidate. If the job fails, report the failure without retrying.")
                    } else if guard.policy.raw.get("parent_feedback").and_then(JsonValue::as_bool) == Some(true) {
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
            "tools/list" => result_response(id, policy_tools(&shared.0.lock().unwrap().policy, client_guide)),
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
                    result_response(id, tool_error_value("Expected object tool arguments".into()))
                } else if matches!(tool_name, "sky_run" | "sky_run_plan") {
                    let key = rpc_id_key(&id);
                    // An explicit false still requests the legacy full receipt.
                    let compact = compact_replies
                        && tool_args.get("summary_only").and_then(JsonValue::as_bool) != Some(false);
                    match terminal_tool_call(&shared, tool_name, &tool_args, id.clone(), Arc::clone(&stdout), compact) {
                        Ok(None) => {
                            if let Some(job_id) = terminal_job_name(&shared, &tool_args) {
                                terminal_jobs.insert(key, job_id);
                            }
                            continue;
                        }
                        Ok(Some(value)) => result_response(id, ReplyView::terminal(compact).render(&value)),
                        Err(error) => result_response(id, tool_error_value(error)),
                    }
                } else {
                    let view = if compact_replies && tool_name == "sky_policy" { ReplyView::Policy } else { ReplyView::Full };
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
    live_log::emit(vec![("event".into(), JsonValue::String("mcp_shutdown".into()))]);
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
        .filter(|job| {
            job.final_receipt.is_none()
                && job.waiting.is_none()
                && !job.worker_owned
        })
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
    let request_id = args.get("request_id").and_then(JsonValue::as_str)?.to_string();
    let guard = shared.0.lock().unwrap();
    guard.jobs.contains_key(&request_id).then_some(request_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn compact_view_keeps_evidence_and_unabridged_failure_details() {
        let value = parse_json(r#"{"state":"SUCCEEDED","checks":[],"verified_artifact":{"untrusted_content":"ok"},"usage":{"cached_input_tokens":0},"evidence_directory":"job"}"#).unwrap();
        let reply = ReplyView::Receipt.render(&value);
        let visible = parse_json(reply.get("content").unwrap().as_array().unwrap()[0].get("text").unwrap().as_str().unwrap()).unwrap();
        assert_eq!(visible.get("verified_artifact"), value.get("verified_artifact"));
        assert_eq!(visible.get("evidence_directory"), value.get("evidence_directory"));
        assert_eq!(visible.get("checks"), value.get("checks"));
        assert!(visible.get("usage").is_none());
        let meta = reply.get("_meta").unwrap().get("io.github.teo-nex/sky-diagnostics").unwrap();
        assert_eq!(meta.get("usage"), value.get("usage"));
        let failed = parse_json(r#"{"state":"FAILED","error":"missing input","usage":{}}"#).unwrap();
        assert_eq!(ReplyView::Receipt.render(&failed), tool_value(&failed));
        let policy = parse_json(r#"{"config_sha256":"pin","allow_apply":false,"write":["out"],"check_inputs":[{"path":"test","sha256":"required"}]}"#).unwrap();
        let reply = ReplyView::Policy.render(&policy);
        let visible = parse_json(reply.get("content").unwrap().as_array().unwrap()[0].get("text").unwrap().as_str().unwrap()).unwrap();
        for field in ["allow_apply", "write", "check_inputs"] {
            assert_eq!(visible.get(field), policy.get(field));
        }
        assert_eq!(reply.get("_meta").unwrap().get("io.github.teo-nex/sky-diagnostics").unwrap().get("config_sha256"), policy.get("config_sha256"));
    }

    #[test]
    fn native_catalog_preserves_tool_order_and_schemas_for_declared_clients() {
        let codex = tools_list_json();
        let other = tools_for_client(ClientGuide::Native);
        assert!(stringify(&codex).contains("functions.exec"));
        assert!(!stringify(&other).contains("functions.exec"));
        let a = codex.get("tools").unwrap().as_array().unwrap();
        let b = other.get("tools").unwrap().as_array().unwrap();
        assert_eq!(a.len(), b.len());
        for (lhs, rhs) in a.iter().zip(b) {
            assert_eq!(lhs.get("name"), rhs.get("name"));
            assert_eq!(lhs.get("inputSchema"), rhs.get("inputSchema"));
        }
        for (name, codex) in [("pi", false), ("omp", false), ("hermes-agent", false), ("hermes-codex", false), ("@openai/codex", true),
            ("dsh", false), ("OpenCode", false), ("command-code", false), ("codex-mcp-client", true)] {
            let client = object(vec![("clientInfo", object(vec![("name", JsonValue::String(name.into()))]))]);
            assert_eq!(ClientGuide::from_initialize(&client) == ClientGuide::Codex, codex);
        }
        assert!(ClientGuide::from_initialize(&JsonValue::Null) == ClientGuide::Codex);
    }

    #[test]
    fn tools_list_contains_all_expected_tools() {
        let list = tools_list_json();
        let arr = list.get("tools").and_then(JsonValue::as_array).unwrap();
        let names: Vec<&str> = arr
            .iter()
            .filter_map(|t| t.get("name").and_then(JsonValue::as_str))
            .collect();
        assert_eq!(
            names,
            vec![
                "sky_policy",
                "sky_submit",
                "sky_status",
                "sky_cancel",
                "sky_result",
                "sky_run",
                "sky_run_plan",
            ]
        );
    }

    #[test]
    fn request_id_and_task_validation() {
        assert!(valid_request_id("req-1_abc"));
        assert!(!valid_request_id(""));
        assert!(!valid_request_id("bad id with spaces"));
        assert!(valid_task("Fix bug in calc.py"));
        assert!(!valid_task("   "));
        assert!(valid_task(&"🚀".repeat(1000)));
        assert!(!valid_task(&"🚀".repeat(1001)));
    }

    #[test]
    fn advertised_contract_includes_summary_only_and_exact_submission_properties() {
        let list = tools_list_json();
        let tools = list.get("tools").and_then(JsonValue::as_array).unwrap();
        let by_name = |name| {
            tools
                .iter()
                .find(|tool| tool.get("name").and_then(JsonValue::as_str) == Some(name))
                .unwrap()
        };
        let result_schema = by_name("sky_result").get("inputSchema").unwrap();
        assert!(result_schema.get("properties").and_then(|p| p.get("summary_only")).is_some());
        assert_eq!(
            result_schema.get("additionalProperties").and_then(JsonValue::as_bool),
            Some(false)
        );
        let run_props = by_name("sky_run")
            .get("inputSchema")
            .and_then(|s| s.get("properties"))
            .and_then(JsonValue::as_object)
            .unwrap();
        assert_eq!(run_props.len(), 3);
        assert!(run_props.iter().any(|(key, _)| key == "summary_only"));
        assert!(run_props.iter().any(|(key, _)| key == "request_id"));
        assert!(run_props.iter().any(|(key, _)| key == "task"));
        let plan_props = by_name("sky_run_plan")
            .get("inputSchema")
            .and_then(|s| s.get("properties"))
            .and_then(JsonValue::as_object)
            .unwrap();
        assert_eq!(plan_props.len(), 3);
        assert!(plan_props.iter().any(|(key, _)| key == "summary_only"));
        assert!(plan_props.iter().any(|(key, _)| key == "steps"));
    }

    fn temp_dir(label: &str) -> PathBuf {
        let path = std::env::temp_dir().canonicalize().unwrap().join(format!(
            "sky-mcp-unit-{label}-{}-{}",
            std::process::id(),
            live_log::now_ms()
        ));
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[cfg(unix)]
    #[test]
    fn worker_binary_cache_checks_a_replaced_executable() {
        let root = temp_dir("worker-binary-cache");
        let binary = root.join("worker");
        let replacement = root.join("new-worker");
        fs::write(&binary, b"original").unwrap();
        assert_eq!(worker_binary_sha(&binary).unwrap(), sha256::hex(b"original"));
        assert_eq!(worker_binary_sha(&binary).unwrap(), sha256::hex(b"original"));
        fs::write(&replacement, b"replaced").unwrap();
        fs::rename(&replacement, &binary).unwrap();
        assert_eq!(worker_binary_sha(&binary).unwrap(), sha256::hex(b"replaced"));
        fs::remove_dir_all(root).unwrap();
    }

    fn fixture_policy(project: &Path, installation: &Path, raw: JsonValue) -> Policy {
        Policy {
            raw,
            project: project.display().to_string(),
            installation: installation.display().to_string(),
            engine: "host".into(),
            model: None,
            write: vec!["code.py".into()],
            create: vec![],
            checks: vec!["sky-file-check markdown code.py".into()],
            check_timeout: 10,
            max_context_bytes: None,
            max_jobs: 1,
            max_parallel: 1,
        }
    }

    #[cfg(windows)]
    #[test]
    fn legacy_windows_host_policy_fails_before_job_registration() {
        let root = temp_dir("host-check");
        fs::write(root.join("code.py"), "pass").unwrap();
        let mut policy = fixture_policy(&root, &root, JsonValue::Object(vec![]));
        policy.checks = vec![r#"python3 -I -c "print(1)""#.into()];
        let error = preflight_job(&policy, "Update code.py").unwrap_err();
        assert!(error.contains("External Windows checks require"), "{error}");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn invalid_preflight_does_not_create_or_spend_a_job() {
        let root = temp_dir("preflight");
        let project = root.join("project");
        let install = root.join("install");
        let runs = root.join("runs");
        fs::create_dir_all(&project).unwrap();
        fs::create_dir_all(&install).unwrap();
        fs::create_dir_all(&runs).unwrap();
        fs::write(project.join("code.py"), "print(1)\n").unwrap();
        let policy = fixture_policy(&project, &install, JsonValue::Object(vec![]));
        preflight_job(&policy, "Update code.py").unwrap();
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(project.join("large.zip"))
            .unwrap()
            .set_len(SELECT_MAX_FILE + 1)
            .unwrap();
        let shared = Arc::new((
            Mutex::new(ServerState {
                launcher: Launcher::Standalone(PathBuf::from("/definitely/missing")),
                policy_path: root.join("policy.json"),
                policy_sha: "unused".into(),
                policy,
                root: runs.clone(),
                jobs: BTreeMap::new(),
                threads: Vec::new(),
                closing: false,
                seq: 0,
            }),
            Condvar::new(),
        ));
        let mut guard = shared.0.lock().unwrap();
        let error = submit_job(&shared, &mut guard, "oversize", "Update code.py").unwrap_err();
        assert!(error.contains("per-file limit"), "{error}");
        assert!(guard.jobs.is_empty());
        assert_eq!(fs::read_dir(&runs).unwrap().count(), 0);
        drop(guard);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn pre_spawn_failure_releases_budget_even_after_restart() {
        let root = temp_dir("spawn-error");
        let project = root.join("project");
        let runs = root.join("runs");
        fs::create_dir(&project).unwrap();
        fs::create_dir(&runs).unwrap();
        fs::write(project.join("code.py"), "pass").unwrap();
        let state = |jobs| Arc::new((Mutex::new(ServerState {
            launcher: Launcher::Standalone(root.join("absent-worker")),
            policy_path: root.join("policy.json"),
            policy_sha: "policy".into(),
            policy: fixture_policy(&project, &root, JsonValue::Object(vec![])),
            root: runs.clone(), jobs, threads: Vec::new(), closing: false, seq: 0,
        }), Condvar::new()));
        let first = state(BTreeMap::new());
        let run = |server: &Arc<(Mutex<ServerState>, Condvar)>, id| {
            let handle = {
                let mut guard = server.0.lock().unwrap();
                submit_job(server, &mut guard, id, "Edit code.py").unwrap();
                guard.threads.pop().unwrap().1
            };
            handle.join().unwrap();
            let guard = server.0.lock().unwrap();
            let receipt = guard.jobs[id].final_receipt.as_ref().unwrap();
            assert_eq!(receipt.get("worker_started").and_then(JsonValue::as_bool), Some(false));
            assert!(receipt.get("error").unwrap().as_str().unwrap().contains("Spawn failed"));
        };
        run(&first, "first");
        drop(first);
        let (_lease, saved) = jobs::open(&runs, "policy").unwrap();
        let restarted = state(saved);
        {
            let mut guard = restarted.0.lock().unwrap();
            submit_job(&restarted, &mut guard, "first", "Edit code.py").unwrap();
            assert!(guard.threads.is_empty(), "replaying a failed request cannot spawn again");
        }
        run(&restarted, "second");
        drop(_lease);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn changed_pinned_acceptance_input_fails_preflight() {
        let root = temp_dir("pins");
        let project = root.join("project");
        let install = root.join("install");
        fs::create_dir_all(&project).unwrap();
        fs::create_dir_all(&install).unwrap();
        fs::write(project.join("code.py"), "print(1)\n").unwrap();
        fs::write(project.join("acceptance.py"), "assert True\n").unwrap();
        let raw = parse_json(
            r#"{"scoped_inputs":["acceptance.py","code.py"],"check_inputs":{"acceptance.py":"0000000000000000000000000000000000000000000000000000000000000000"}}"#,
        )
        .unwrap();
        let policy = fixture_policy(&project, &install, raw);
        let error = preflight_job(&policy, "valid").unwrap_err();
        assert!(error.contains("Pinned acceptance inputs have changed"), "{error}");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn framing_and_envelope_validation_reject_malformed_shapes() {
        let mut cursor = io::Cursor::new(b"{\"jsonrpc\":\"2.0\",\"method\":\"ping\"}\n".to_vec());
        let frame = read_frame(&mut cursor).unwrap().unwrap();
        assert_eq!(frame.bytes.last(), Some(&b'\n'));
        let mut eof = io::Cursor::new(b"{\"jsonrpc\":\"2.0\"}".to_vec());
        assert_ne!(read_frame(&mut eof).unwrap().unwrap().bytes.last(), Some(&b'\n'));
        assert!(validate_envelope(&parse_json(r#"{"jsonrpc":"2.0","method":"ping","id":true}"#).unwrap()).is_err());
        assert!(validate_envelope(&parse_json(r#"{"jsonrpc":"2.0","method":"ping","params":[]}"#).unwrap()).is_err());
        assert!(validate_envelope(&parse_json(r#"[{"jsonrpc":"2.0","method":"ping","id":1}]"#).unwrap()).is_err());
    }



    #[test]
    fn cancellation_classification_prefers_child_status_over_late_cancel_file() {
        let timeout = parse_json(r#"{"ok":false,"status":"TIMEOUT","error":"CHECK_TIMEOUT"}"#).unwrap();
        assert_eq!(classify_state(1, &timeout, true), "FAILED");
        let cancelled = parse_json(r#"{"ok":false,"status":"CANCELLED"}"#).unwrap();
        assert_eq!(classify_state(1, &cancelled, false), "CANCELLED");
        let no_status = parse_json(r#"{"ok":false}"#).unwrap();
        assert_eq!(classify_state(1, &no_status, true), "CANCELLED");
    }

    #[test]
    fn complete_job_adopts_the_worker_authored_receipt() {
        let folder = temp_dir("adopt");
        let worker_receipt = object(vec![
            ("state", JsonValue::String("SUCCEEDED".into())),
            ("exit_code", JsonValue::Number("0".into())),
            ("result", object(vec![("ok", JsonValue::Bool(true))])),
            ("finished_at", JsonValue::Number("1.0".into())),
            ("retries", JsonValue::Number("0".into())),
        ]);
        write_new_control(
            &folder,
            "FINAL.json",
            &(stringify(&worker_receipt) + "\n").as_bytes(),
        )
        .unwrap();
        let shared = Arc::new((
            Mutex::new(ServerState {
                launcher: Launcher::Standalone(PathBuf::from("/definitely/missing")),
                policy_path: folder.join("policy.json"),
                policy_sha: "unused".into(),
                policy: fixture_policy(&folder, &folder, JsonValue::Object(vec![])),
                root: folder.clone(),
                jobs: BTreeMap::new(),
                threads: Vec::new(),
                closing: false,
                seq: 0,
            }),
            Condvar::new(),
        ));
        {
            let mut guard = shared.0.lock().unwrap();
            guard.jobs.insert(
                "job".into(),
                JobEntry {
                    request_id: "job".into(),
                    task: "task".into(),
                    folder: folder.clone(),
                    status_file: folder.join("status.json"),
                    final_receipt: None,
                    waiting: None,
                    worker_owned: true,
                },
            );
        }
        let server_synthesis = object(vec![
            ("state", JsonValue::String("FAILED".into())),
            ("error", JsonValue::String("server would say this".into())),
        ]);
        complete_job(&shared, "job", &folder, server_synthesis);
        let guard = shared.0.lock().unwrap();
        let receipt = guard.jobs["job"].final_receipt.as_ref().unwrap();
        assert_eq!(
            receipt.get("state").and_then(JsonValue::as_str),
            Some("SUCCEEDED"),
            "the worker-authored receipt wins"
        );
        assert!(receipt.get("error").is_none());
        drop(guard);
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn eof_drain_detaches_started_workers_and_drains_owned_jobs() {
        let root = temp_dir("drain");
        let detached_folder = root.join("detached");
        let owned_folder = root.join("owned");
        fs::create_dir_all(&detached_folder).unwrap();
        fs::create_dir_all(&owned_folder).unwrap();
        let shared = Arc::new((
            Mutex::new(ServerState {
                launcher: Launcher::Standalone(PathBuf::from("/definitely/missing")),
                policy_path: root.join("policy.json"),
                policy_sha: "unused".into(),
                policy: fixture_policy(&root, &root, JsonValue::Object(vec![])),
                root: root.clone(),
                jobs: BTreeMap::new(),
                threads: Vec::new(),
                closing: false,
                seq: 0,
            }),
            Condvar::new(),
        ));
        {
            let mut guard = shared.0.lock().unwrap();
            for (id, folder, pid) in [
                ("detached", detached_folder.clone(), Some(1)),
                ("owned", owned_folder.clone(), None),
            ] {
                guard.jobs.insert(
                    id.into(),
                    JobEntry {
                        request_id: id.into(),
                        task: "task".into(),
                        status_file: folder.join("status.json"),
                        folder,
                        final_receipt: None,
                        waiting: None,
                        worker_owned: pid.is_some(),
                    },
                );
            }
        }
        // The server-owned job completes shortly after the drain starts; the
        // detached job never does, and the drain must not wait for it.
        let completer = Arc::clone(&shared);
        let owned_folder_clone = owned_folder.clone();
        let handle = thread::spawn(move || {
            thread::sleep(Duration::from_millis(50));
            complete_job(
                &completer,
                "owned",
                &owned_folder_clone,
                object(vec![
                    ("state", JsonValue::String("FAILED".into())),
                    ("error", JsonValue::String("spawn failed".into())),
                    ("worker_started", JsonValue::Bool(false)),
                ]),
            );
        });
        let started = Instant::now();
        drain_on_eof(&shared);
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the drain returned without waiting for the detached worker"
        );
        handle.join().unwrap();
        let guard = shared.0.lock().unwrap();
        assert!(guard.jobs["detached"].final_receipt.is_none());
        assert!(
            !detached_folder.join("CANCEL").exists(),
            "detached work is not cancelled"
        );
        assert!(guard.jobs["owned"].final_receipt.is_some());
        drop(guard);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn terminal_result_has_python_summary_shape_without_final_in_summary_mode() {
        let folder = temp_dir("terminal");
        let final_receipt = parse_json(
            r#"{"state":"FAILED","result":{"usage":{"state":"unknown"},"status":"TIMEOUT","error":"CHECK_TIMEOUT","timed_out_checks":["acceptance"]}}"#,
        )
        .unwrap();
        let entry = JobEntry {
            request_id: "a".into(),
            task: "task".into(),
            folder: folder.clone(),
            status_file: folder.join("status.json"),
            final_receipt: Some(final_receipt),
            waiting: None,
            worker_owned: false,
        };
        let value = terminal_result(&entry, folder.parent().unwrap().to_str().unwrap(), false, None);
        assert_eq!(value.get("state").and_then(JsonValue::as_str), Some("FAILED"));
        assert_eq!(value.get("error").and_then(JsonValue::as_str), Some("CHECK_TIMEOUT"));
        assert!(value.get("usage").is_some());
        assert!(value.get("summary_json_bytes").and_then(JsonValue::as_u64).unwrap() > 0);
        assert!(value.get("final").is_none());
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn parent_status_and_result_project_only_terminal_check_evidence() {
        let folder = temp_dir("terminal-check");
        let installation = folder.parent().unwrap().to_str().unwrap();
        let mut entry = JobEntry {
            request_id: "a".into(), task: "task".into(), status_file: folder.join("status.json"),
            folder: folder.clone(), final_receipt: None, waiting: None, worker_owned: false,
        };
        for (detail, expected) in [
            (r#"{"status":"NEEDS_CONTEXT","error":"NEEDS_CONTEXT","handoff_text":"Which price?"}"#,
             r#"{"status":"NEEDS_CONTEXT","error":"NEEDS_CONTEXT","handoff_text":"Which price?"}"#),
            (r#"{"status":"BLOCKED","error":"BLOCKED","handoff_text":"Waiting for pricing.txt."}"#,
             r#"{"status":"BLOCKED","error":"BLOCKED","handoff_text":"Waiting for pricing.txt."}"#),
            (r#"{"error":"CONTEXT_LIMIT","last_failed_check":{"id":"acceptance","exit_code":127,"stderr":"CHECK_STDERR_SENTINEL"}}"#,
             r#"{"error":"CONTEXT_LIMIT","last_failed_check":{"id":"acceptance","exit_code":127}}"#),
            (r#"{"error":"CHECK_EXECUTABLE_MISSING","error_code":"CHECK_EXECUTABLE_MISSING","check_id":"acceptance","executable":"npm","next_step":"Install npm","stderr":"CHECK_STDERR_SENTINEL"}"#,
             r#"{"error":"CHECK_EXECUTABLE_MISSING","error_code":"CHECK_EXECUTABLE_MISSING","check_id":"acceptance","executable":"npm","next_step":"Install npm"}"#),
        ] {
            entry.final_receipt = Some(object(vec![
                ("state", JsonValue::String("FAILED".into())), ("result", parse_json(detail).unwrap()),
            ]));
            let expected = parse_json(expected).unwrap();
            for reply in [job_status_json(&entry, installation), terminal_result(&entry, installation, false, None)] {
                for (key, value) in expected.as_object().unwrap() {
                    assert_eq!(reply.get(key), Some(value));
                }
                assert!(!stringify(&reply).contains("CHECK_STDERR_SENTINEL"));
            }
        }
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn stderr_redaction_crosses_chunk_boundaries_and_preserves_the_cap() {
        let mut writer = RedactingWriter::new(
            Vec::new(),
            vec![b"abcdef".to_vec()],
            JOB_STDERR_CAPTURE_BYTES,
        );
        writer.append(b"prefix abc").unwrap();
        writer.append(b"def suffix").unwrap();
        let output = writer.finish().unwrap();
        assert_eq!(output, b"prefix [redacted] suffix");

        let mut capped = RedactingWriter::new(Vec::new(), vec![b"abcdef".to_vec()], 12);
        capped.append(b"prefix abcdef suffix").unwrap();
        let output = capped.finish().unwrap();
        assert_eq!(output.len(), 12);
        assert!(!output.windows(6).any(|window| window == b"abcdef"));
    }

    #[test]
    fn child_result_is_capped_and_redacts_stderr_secret() {
        let folder = temp_dir("child");
        unsafe {
            std::env::set_var("SKY_FIXTURE_KEY", "example-secret");
        }
        fs::write(
            folder.join("stderr.log"),
            r#"{"ok":false,"error":"Contract seal failed: example-secret","next_step":"Check input"}"#,
        )
        .unwrap();
        let result = child_result(&folder, 2, "SKY_FIXTURE_KEY");
        assert_eq!(
            result.get("error").and_then(JsonValue::as_str),
            Some("Contract seal failed: [redacted]")
        );
        assert_eq!(
            result.get("next_step").and_then(JsonValue::as_str),
            Some("Check input")
        );
        let big = folder.join("big");
        fs::write(&big, vec![b'x'; MAX_MESSAGE_BYTES + 20]).unwrap();
        assert_eq!(read_capped(&big, MAX_MESSAGE_BYTES).unwrap().len(), MAX_MESSAGE_BYTES + 1);
        unsafe {
            std::env::remove_var("SKY_FIXTURE_KEY");
        }
        fs::remove_dir_all(folder).unwrap();
    }
}
