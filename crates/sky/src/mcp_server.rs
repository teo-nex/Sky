// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

//! Pure-Rust headless MCP stdio server (`sky mcp serve`), replacing the Python `agent.py` adapter.
//! Zero external dependencies, sub-5ms startup, live `state/status.json` progress in `sky_status`,
//! and structured JSONL logs to stderr.

use std::collections::BTreeMap;
use std::borrow::Cow;
use std::fs;
use std::io::{self, BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

use crate::json::{parse_control as parse_json, stringify, JsonValue};
use crate::live_log;
use crate::sha256;

#[path = "mcp_jobs.rs"]
mod jobs;
#[path = "mcp_review.rs"]
mod review;

const PROTOCOLS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const MAX_MESSAGE_BYTES: usize = 131_072;
const MAX_TASK_CHARS: usize = 1000;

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

#[derive(Clone)]
enum Launcher {
    Package,
    Standalone(PathBuf),
}

impl Launcher {
    fn command(&self, policy: &Policy) -> Command {
        let install = Path::new(&policy.installation);
        match self {
            Self::Standalone(binary) => {
                let mut cmd = Command::new(binary);
                cmd.arg("run").arg("--base").arg(install);
                cmd.arg("--engine").arg(&policy.engine);
                cmd
            }
            Self::Package => {
                let python = fs::read_to_string(install.join("runtime/python.path"))
                    .unwrap_or_else(|_| "python3".into());
                let mut cmd = Command::new(python.trim());
                cmd.args(["-I", "-B"]).arg(install.join("sky.py")).arg("run");
                cmd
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
    write: Vec<String>,
    create: Vec<String>,
    checks: Vec<String>,
    scope_args: Vec<String>,
    check_timeout: u64,
    max_jobs: usize,
    max_parallel: usize,
}

impl Policy {
    fn scope_args(raw: &JsonValue) -> Result<Vec<String>, String> {
        let mut args = Vec::new();
        if let Some(names) = raw.get("scoped_inputs") {
            args.push("--scoped".into());
            for name in names.as_array().ok_or("Invalid policy.scoped_inputs")? {
                args.push(format!("--read={}", name.as_str().ok_or("Invalid scoped path")?));
            }
        }
        if let Some(pins) = raw.get("check_inputs") {
            pins.as_object().ok_or("Invalid policy.check_inputs")?;
            args.push(format!("--pinned-check-inputs={}", stringify(pins)));
        }
        if raw.get("exclude_media").and_then(JsonValue::as_bool) == Some(true) {
            args.push("--exclude-media".into());
        }
        if let Some(names) = raw.get("include_build_files") {
            for name in names.as_array().ok_or("Invalid policy.include_build_files")? {
                args.push(format!("--include-build-file={}", name.as_str().ok_or("Invalid build path")?));
            }
        }
        Ok(args)
    }

    fn load_and_verify(path: &Path, expected_sha: &str, launcher: &Launcher) -> Result<Self, String> {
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
        let project = raw.get("project").and_then(JsonValue::as_str).ok_or("Missing policy.project")?.to_string();
        let installation = raw.get("installation").and_then(JsonValue::as_str).ok_or("Missing policy.installation")?.to_string();
        let engine = match launcher {
            Launcher::Package => "",
            Launcher::Standalone(_) => match raw.get("engine").and_then(JsonValue::as_str) {
                Some(engine @ ("host" | "native_macos" | "docker" | "podman")) => engine,
                _ => return Err("Standalone policy requires an explicit supported engine".into()),
            },
        };
        for &(key, file) in pins {
            let expected = raw.get(key).and_then(JsonValue::as_str).ok_or_else(|| format!("Missing policy.{key}"))?;
            if file=="runtime/python.path" && expected=="absent" && matches!(launcher,Launcher::Standalone(_))
                && !Path::new(&installation).join(file).try_exists().map_err(|e|e.to_string())? { continue; }
            let content = crate::contract::read_control_file(&Path::new(&installation).join(file))
                .map_err(|e| format!("Cannot verify {file}: {e}"))?;
            if expected != sha256::hex(content.as_bytes()) {
                return Err(format!("Pinned installation file changed: {file}"));
            }
        }
        for key in ["parent_feedback", "handoff_only"] {
            if matches!(launcher,Launcher::Package) && raw.get(key).and_then(JsonValue::as_bool) == Some(true) {
                return Err(format!("{key} policies require the Python MCP adapter"));
            }
        }
        let scope_args = Self::scope_args(&raw)?;
        let engine = engine.to_owned();
        let str_list = |key: &str| -> Result<Vec<String>, String> {
            let arr = raw.get(key).and_then(JsonValue::as_array).ok_or_else(|| format!("Missing policy.{key}"))?;
            arr.iter()
                .map(|v| v.as_str().map(String::from).ok_or_else(|| format!("Invalid string in policy.{key}")))
                .collect()
        };
        let write = str_list("write")?;
        let create = str_list("create")?;
        let checks = str_list("checks")?;
        let number = |key| raw.get(key).and_then(JsonValue::as_u64).ok_or_else(|| format!("Invalid policy.{key}"));
        let check_timeout = number("check_timeout")?;
        let max_jobs = number("max_jobs")?;
        let max_parallel = number("max_parallel")?;
        if !(1..=64).contains(&max_jobs) || !(1..=8).contains(&max_parallel)
            || !(1..=120).contains(&check_timeout) || !(1..=16).contains(&checks.len())
            || !(1..=64).contains(&(write.len() + create.len()))
        {
            return Err("Invalid delegation limits".into());
        }
        Ok(Self {
            raw,
            project,
            installation,
            engine,
            write,
            create,
            checks,
            scope_args,
            check_timeout,
            max_jobs: max_jobs as usize,
            max_parallel: max_parallel as usize,
        })
    }
}

struct JobEntry {
    request_id: String,
    task: String,
    folder: PathBuf,
    status_file: PathBuf,
    final_receipt: Option<JsonValue>,
}

struct ServerState {
    launcher: Launcher,
    policy_path: PathBuf,
    policy_sha: String,
    policy: Policy,
    root: PathBuf,
    jobs: BTreeMap<String, JobEntry>,
    closing: bool,
    seq: u64,
}

fn valid_request_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn valid_task(task: &str) -> bool {
    !task.trim().is_empty() && task.chars().count() <= MAX_TASK_CHARS && !task.contains('\0')
}

fn read_live_status(path: &Path) -> JsonValue {
    fs::read_to_string(path)
        .ok()
        .and_then(|s| parse_json(&s).ok())
        .unwrap_or(JsonValue::Null)
}

fn delivered_final<'a>(entry: &'a JobEntry, installation: &str) -> Option<Cow<'a, JsonValue>> {
    let record = entry.final_receipt.as_ref()?;
    if record.get("state").and_then(JsonValue::as_str) != Some("SUCCEEDED") {
        return Some(Cow::Borrowed(record));
    }
    if record.get("result").is_some_and(|r| {
        crate::candidate_delivery::verify_delivery(Path::new(installation), r).is_ok()
    }) {
        return Some(Cow::Borrowed(record));
    }
    let mut failure = vec![
        ("ok".into(), JsonValue::Bool(false)),
        ("error".into(), JsonValue::String("CANDIDATE_INVALIDATED: verified candidate changed or is missing".into())),
    ];
    if let Some(result) = record.get("result") {
        for key in ["usage", "run_id", "worker_telemetry"] {
            if let Some(value) = result.get(key) {
                failure.push((key.into(), value.clone()));
            }
        }
    }
    Some(Cow::Owned(JsonValue::Object(vec![
        ("state".into(), JsonValue::String("FAILED".into())),
        ("result".into(), JsonValue::Object(failure)),
    ])))
}

fn job_status_json(entry: &JobEntry, installation: &str) -> JsonValue {
    status_fields(entry, installation, delivered_final(entry, installation).as_deref())
}

fn status_fields(entry: &JobEntry, installation: &str, delivery: Option<&JsonValue>) -> JsonValue {
    let state = match delivery {
        Some(f) => f.get("state").and_then(JsonValue::as_str).unwrap_or("FAILED").to_string(),
        None if review::awaiting(&entry.folder,installation) => "AWAITING_REVIEW".into(),
        None => "RUNNING".to_string(),
    };
    let cancel_requested = entry.folder.join("CANCEL").exists();
    let live_log = PathBuf::from(installation).join("runs/latest.log");
    let mut fields = vec![
        ("request_id".into(), JsonValue::String(entry.request_id.clone())),
        ("state".into(), JsonValue::String(state.clone())),
        ("cancel_requested".into(), JsonValue::Bool(cancel_requested)),
        ("retries".into(), JsonValue::Number("0".into())),
        ("live_log".into(), JsonValue::String(live_log.display().to_string())),
        ("live_status".into(), read_live_status(&entry.status_file)),
    ];
    if let Some(f) = delivery {
        if state != "SUCCEEDED" {
            if let Some(err) = f.get("error").or_else(|| f.get("result").and_then(|r| r.get("error"))) {
                fields.push(("error".into(), err.clone()));
            }
        }
    }
    JsonValue::Object(fields)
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
                    JsonValue::Array(required.iter().map(|s| JsonValue::String((*s).into())).collect()),
                ),
                ("additionalProperties".into(), JsonValue::Bool(false)),
            ]),
        ),
    ])
}

pub fn tools_list_json() -> JsonValue {
    let id_prop = || {
        JsonValue::Object(vec![
            ("type".into(), JsonValue::String("string".into())),
            ("pattern".into(), JsonValue::String("^[A-Za-z0-9_-]{1,64}$".into())),
        ])
    };
    let task_prop = || {
        JsonValue::Object(vec![
            ("type".into(), JsonValue::String("string".into())),
            ("minLength".into(), JsonValue::Number("1".into())),
            ("maxLength".into(), JsonValue::Number(MAX_TASK_CHARS.to_string())),
        ])
    };
    JsonValue::Object(vec![(
        "tools".into(),
        JsonValue::Array(vec![
            tool_schema("sky_policy", "Read operator scope, limits and runtime configuration. No inference.", vec![], &[]),
            tool_schema(
                "sky_run",
                "Submit one coding worker and wait for its terminal status and candidate.",
                vec![("request_id".into(), id_prop()), ("task".into(), task_prop())],
                &["request_id", "task"],
            ),
            tool_schema(
                "sky_submit",
                "Submit one coding worker asynchronously; fixed operator scope/model/checks.",
                vec![("request_id".into(), id_prop()), ("task".into(), task_prop())],
                &["request_id", "task"],
            ),
            tool_schema(
                "sky_status",
                "Read job lifecycle state and live progress (turn, phase, active check).",
                vec![("request_id".into(), id_prop())],
                &["request_id"],
            ),
            tool_schema(
                "sky_cancel",
                "Request cooperative cancellation; poll until terminal.",
                vec![("request_id".into(), id_prop())],
                &["request_id"],
            ),
            tool_schema(
                "sky_result",
                "Read terminal result and evidence/candidate paths.",
                vec![("request_id".into(), id_prop())],
                &["request_id"],
            ),
        ]),
    )])
}

fn object(fields: Vec<(&str, JsonValue)>) -> JsonValue {
    JsonValue::Object(fields.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

fn policy_tools(policy: &Policy) -> JsonValue {
    let mut doc = parse_json(&stringify(&tools_list_json())).expect("static tools");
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
            ("pattern", JsonValue::String("^[A-Za-z0-9_-]{1,64}$".into())),
        ])
    };
    if feedback {
        tools.push(tool_schema(
            "sky_review",
            "Read the pending verified candidate for parent review.",
            vec![("request_id".into(), id())],
            &["request_id"],
        ));
        tools.push(tool_schema(
            "sky_feedback",
            "Reply to an exact review round.",
            vec![
                ("request_id".into(), id()),
                (
                    "round".into(),
                    object(vec![("type", JsonValue::String("integer".into()))]),
                ),
                (
                    "request_sha256".into(),
                    object(vec![("type", JsonValue::String("string".into()))]),
                ),
                (
                    "decision".into(),
                    object(vec![(
                        "enum",
                        JsonValue::Array(vec![
                            JsonValue::String("accept".into()),
                            JsonValue::String("revise".into()),
                            JsonValue::String("reject".into()),
                        ]),
                    )]),
                ),
                (
                    "feedback".into(),
                    object(vec![("type", JsonValue::String("string".into()))]),
                ),
            ],
            &["request_id", "round", "request_sha256", "decision", "feedback"],
        ));
    } else {
        tools.push(tool_schema(
            "sky_run_plan",
            "Delegate up to eight ordered steps to one worker.",
            vec![
                ("request_id".into(), id()),
                (
                    "steps".into(),
                    object(vec![
                        ("type", JsonValue::String("array".into())),
                        (
                            "items",
                            object(vec![("type", JsonValue::String("string".into()))]),
                        ),
                        ("minItems", JsonValue::Number("1".into())),
                        ("maxItems", JsonValue::Number("8".into())),
                    ]),
                ),
            ],
            &["request_id", "steps"],
        ));
    }
    if feedback {
        tools.retain(|t| t.get("name").and_then(JsonValue::as_str) != Some("sky_run"));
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

fn spawn_job_thread(shared: Arc<(Mutex<ServerState>, Condvar)>, request_id: String) {
    thread::spawn(move || {
        let (policy, mut cmd, folder, task, status_file) = {
            let guard = shared.0.lock().unwrap();
            let entry = &guard.jobs[&request_id];
            (
                guard.policy.clone(),
                guard.launcher.command(&guard.policy),
                entry.folder.clone(),
                entry.task.clone(),
                entry.status_file.clone(),
            )
        };

        live_log::emit(vec![
            ("event".into(), JsonValue::String("mcp_job_start".into())),
            ("request_id".into(), JsonValue::String(request_id.clone())),
            ("folder".into(), JsonValue::String(folder.display().to_string())),
        ]);

        cmd.arg("--project")
            .arg(&policy.project)
            .arg(format!("--task={task}"))
            .arg("--check-timeout")
            .arg(policy.check_timeout.to_string())
            .arg("--cancel-file")
            .arg(folder.join("CANCEL"))
            .env("SKY_STATUS_FILE", &status_file)
            .stdin(Stdio::null());

        for w in &policy.write {
            cmd.arg(format!("--write={w}"));
        }
        for c in &policy.create {
            cmd.arg(format!("--create={c}"));
        }
        for chk in &policy.checks {
            cmd.arg(format!("--check={chk}"));
        }
        cmd.args(&policy.scope_args);
        if policy.raw.get("parent_feedback").and_then(JsonValue::as_bool)==Some(true) {
            cmd.arg("--parent-feedback-control").arg(&folder);
        }

        let out_path = folder.join("stdout.json");
        let err_path = folder.join("stderr.log");
        let final_json = match (fs::File::create(&out_path), fs::File::create(&err_path)) {
            (Ok(out_f), Ok(err_f)) => {
                cmd.stdout(Stdio::from(out_f)).stderr(Stdio::from(err_f));
                match cmd.status() {
                    Ok(status) => {
                        let rc = status.code().unwrap_or(1);
                        let parsed = fs::read_to_string(&out_path)
                            .ok()
                            .and_then(|s| parse_json(&s).ok())
                            .unwrap_or_else(|| JsonValue::Object(vec![("ok".into(), JsonValue::Bool(false))]));
                        let ok = rc == 0 && parsed.get("ok").and_then(JsonValue::as_bool) == Some(true);
                        let cancelled = folder.join("CANCEL").exists();
                        let state = if ok { "SUCCEEDED" } else if cancelled { "CANCELLED" } else { "FAILED" };
                        JsonValue::Object(vec![
                            ("state".into(), JsonValue::String(state.into())),
                            ("exit_code".into(), JsonValue::Number(rc.to_string())),
                            ("result".into(), parsed),
                            ("finished_at_ms".into(), JsonValue::Number(live_log::now_ms().to_string())),
                            ("retries".into(), JsonValue::Number("0".into())),
                        ])
                    }
                    Err(e) => JsonValue::Object(vec![
                        ("state".into(), JsonValue::String("FAILED".into())),
                        ("error".into(), JsonValue::String(format!("Spawn failed: {e}"))),
                        ("finished_at_ms".into(), JsonValue::Number(live_log::now_ms().to_string())),
                        ("retries".into(), JsonValue::Number("0".into())),
                    ]),
                }
            }
            _ => JsonValue::Object(vec![
                ("state".into(), JsonValue::String("FAILED".into())),
                ("error".into(), JsonValue::String("Could not create job output files".into())),
                ("finished_at_ms".into(), JsonValue::Number(live_log::now_ms().to_string())),
                ("retries".into(), JsonValue::Number("0".into())),
            ]),
        };

        let _ = fs::write(folder.join("FINAL.json"), stringify(&final_json) + "\n");
        let state_str = final_json.get("state").and_then(JsonValue::as_str).unwrap_or("FAILED").to_string();
        live_log::emit(vec![
            ("event".into(), JsonValue::String("mcp_job_done".into())),
            ("request_id".into(), JsonValue::String(request_id.clone())),
            ("state".into(), JsonValue::String(state_str)),
        ]);

        let (lock, cvar) = &*shared;
        let mut guard = lock.lock().unwrap();
        if let Some(entry) = guard.jobs.get_mut(&request_id) {
            entry.final_receipt = Some(final_json);
        }
        cvar.notify_all();
    });
}

fn handle_tool_call(
    shared: &Arc<(Mutex<ServerState>, Condvar)>,
    name: &str,
    args: &JsonValue,
) -> Result<JsonValue, String> {
    let mut guard = shared.0.lock().unwrap();
    // Re-verify policy SHA on every call.
    guard.policy = Policy::load_and_verify(&guard.policy_path, &guard.policy_sha, &guard.launcher)?;
    let install = guard.policy.installation.clone();
    let handoff=guard.policy.raw.get("handoff_only").and_then(JsonValue::as_bool)==Some(true);
    let feedback=guard.policy.raw.get("parent_feedback").and_then(JsonValue::as_bool)==Some(true);
    if handoff && !matches!(name,"sky_run_plan"|"sky_status"|"sky_result"|"sky_cancel") {
        return Err("Tool unavailable in the handoff-only profile".into());
    }
    if feedback && matches!(name,"sky_run"|"sky_run_plan") { return Err("Use sky_submit for parent review".into()); }

    match name {
        "sky_review"|"sky_feedback" if feedback => {
            let id=args.get("request_id").and_then(JsonValue::as_str).ok_or("Missing request ID")?;
            let job=guard.jobs.get(id).ok_or("Unknown request identity")?;
            if job.final_receipt.is_some() { return Err("Job is already terminal".into()); }
            review::respond(&job.folder,&install,name,args)
        }
        "sky_policy" => Ok(guard.policy.raw.clone()),
        "sky_submit" | "sky_run" | "sky_run_plan" => {
            if guard.closing {
                return Err("Server is closing".into());
            }
            let ident = args.get("request_id").and_then(JsonValue::as_str).ok_or("Missing request_id")?.to_string();
            if args.as_object().is_none_or(|m|m.len()!=2) {return Err("Unexpected submission fields".into());}
            let task = if name=="sky_run_plan" {
                let steps=args.get("steps").and_then(JsonValue::as_array).filter(|a|(1..=8).contains(&a.len())).ok_or("Invalid plan")?;
                let mut lines=Vec::new();
                for (i,step) in steps.iter().enumerate() {
                    let text=step.as_str().filter(|s|valid_task(s)).ok_or("Invalid plan step")?;
                    lines.push(format!("{}. {}",i+1,text.trim()));
                }
                lines.join("\n")
            } else {args.get("task").and_then(JsonValue::as_str).ok_or("Missing task")?.to_string()};
            if !valid_request_id(&ident) {
                return Err("Invalid request identity".into());
            }
            if !valid_task(&task) {
                return Err(format!("Task must contain 1–{MAX_TASK_CHARS} nonblank characters"));
            }
            if let Some(existing) = guard.jobs.get(&ident) {
                if existing.task != task {
                    return Err("Request identity reused for a different task".into());
                }
            } else {
                if guard.jobs.len() >= guard.policy.max_jobs {
                    return Err("Project submission budget exhausted".into());
                }
                let active = guard.jobs.values().filter(|j| j.final_receipt.is_none()).count();
                if active >= guard.policy.max_parallel {
                    return Err("Parallel job limit reached".into());
                }
                guard.seq += 1;
                let folder = guard.root.join(format!("job-{}-{}", live_log::now_ms(), guard.seq));
                fs::create_dir(&folder).map_err(|e| format!("Cannot create job folder: {e}"))?;
                let req_json = JsonValue::Object(vec![
                    ("request_id".into(), JsonValue::String(ident.clone())),
                    ("task".into(), JsonValue::String(task.clone())),
                    ("policy_sha256".into(), JsonValue::String(guard.policy_sha.clone())),
                    ("started_at_ms".into(), JsonValue::Number(live_log::now_ms().to_string())),
                ]);
                fs::write(folder.join("REQUEST.json"), stringify(&req_json) + "\n")
                    .map_err(|e| format!("Cannot persist REQUEST.json: {e}"))?;
                let status_file = folder.join("status.json");
                guard.jobs.insert(
                    ident.clone(),
                    JobEntry {
                        request_id: ident.clone(),
                        task,
                        folder,
                        status_file,
                        final_receipt: None,
                    },
                );
                spawn_job_thread(Arc::clone(shared), ident.clone());
            }
            if name == "sky_submit" {
                return Ok(job_status_json(&guard.jobs[&ident], &install));
            }
            // Blocking wait for sky_run
            while guard.jobs.get(&ident).and_then(|j| j.final_receipt.as_ref()).is_none() {
                guard = shared.1.wait(guard).unwrap();
            }
            let entry = &guard.jobs[&ident];
            Ok(JsonValue::Object(vec![
                ("request_id".into(), JsonValue::String(entry.request_id.clone())),
                ("evidence_directory".into(), JsonValue::String(entry.folder.display().to_string())),
                ("live_log".into(), JsonValue::String(PathBuf::from(&install).join("runs/latest.log").display().to_string())),
                ("final".into(), delivered_final(entry, &install).map(Cow::into_owned).unwrap_or(JsonValue::Null)),
            ]))
        }
        "sky_status" => {
            let ident = args.get("request_id").and_then(JsonValue::as_str).ok_or("Missing request_id")?;
            let entry = guard.jobs.get(ident).ok_or("Unknown request identity")?;
            Ok(job_status_json(entry, &install))
        }
        "sky_cancel" => {
            let ident = args.get("request_id").and_then(JsonValue::as_str).ok_or("Missing request_id")?;
            let entry = guard.jobs.get(ident).ok_or("Unknown request identity")?;
            if entry.final_receipt.is_none() {
                let _ = fs::write(entry.folder.join("CANCEL"), b"1");
            }
            Ok(job_status_json(entry, &install))
        }
        "sky_result" => {
            let ident = args.get("request_id").and_then(JsonValue::as_str).ok_or("Missing request_id")?;
            let entry = guard.jobs.get(ident).ok_or("Unknown request identity")?;
            let delivery = delivered_final(entry, &install);
            let mut status_obj = match status_fields(entry, &install, delivery.as_deref()) {
                JsonValue::Object(f) => f,
                _ => vec![],
            };
            status_obj.push(("evidence_directory".into(), JsonValue::String(entry.folder.display().to_string())));
            status_obj.push(("final".into(), delivery.map(Cow::into_owned).unwrap_or(JsonValue::Null)));
            Ok(JsonValue::Object(status_obj))
        }
        _ => Err(format!("Unknown tool: {name}")),
    }
}

pub fn serve(policy_path: &Path, policy_sha: &str) -> i32 {
    serve_with(policy_path, policy_sha, Launcher::Package)
}

pub fn serve_standalone(policy_path: &Path, policy_sha: &str, binary: PathBuf) -> i32 {
    serve_with(policy_path, policy_sha, Launcher::Standalone(binary))
}

pub fn verify_standalone(path: &Path, sha: &str, binary: PathBuf) -> Result<JsonValue, String> {
    Ok(Policy::load_and_verify(path, sha, &Launcher::Standalone(binary))?.raw)
}

fn serve_with(policy_path: &Path, policy_sha: &str, launcher: Launcher) -> i32 {
    let policy = match Policy::load_and_verify(policy_path, policy_sha, &launcher) {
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
            ("error".into(), JsonValue::String(format!("Cannot create runs root: {e}"))),
        ]);
        return 2;
    }

    live_log::emit(vec![
        ("event".into(), JsonValue::String("mcp_start".into())),
        ("server".into(), JsonValue::String("sky-native-rust".into())),
        ("policy".into(), JsonValue::String(policy_path.display().to_string())),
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
            closing: false,
            seq: 0,
        }),
        Condvar::new(),
    ));

    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = io::BufReader::new(stdin.lock());
    let mut out = stdout.lock();
    let mut initialized = false;
    let mut line = String::new();

    loop {
        line.clear();
        match (&mut reader).take(MAX_MESSAGE_BYTES as u64 + 1).read_line(&mut line) {
            Ok(0) => break,
            Ok(n) if n > MAX_MESSAGE_BYTES => {
                let resp = JsonValue::Object(vec![
                    ("jsonrpc".into(), JsonValue::String("2.0".into())),
                    ("id".into(), JsonValue::Null),
                    (
                        "error".into(),
                        JsonValue::Object(vec![
                            ("code".into(), JsonValue::Number("-32600".into())),
                            ("message".into(), JsonValue::String("MCP message exceeds framing limit".into())),
                        ]),
                    ),
                ]);
                let _ = writeln!(out, "{}", stringify(&resp));
                let _ = out.flush();
                break;
            }
            Ok(_) => {}
            Err(_) => break,
        }

        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let req = match parse_json(trimmed) {
            Ok(v) => v,
            Err(_) => {
                let resp = JsonValue::Object(vec![
                    ("jsonrpc".into(), JsonValue::String("2.0".into())),
                    ("id".into(), JsonValue::Null),
                    (
                        "error".into(),
                        JsonValue::Object(vec![
                            ("code".into(), JsonValue::Number("-32700".into())),
                            ("message".into(), JsonValue::String("Parse error".into())),
                        ]),
                    ),
                ]);
                let _ = writeln!(out, "{}", stringify(&resp));
                let _ = out.flush();
                continue;
            }
        };

        let Some(id) = req.get("id").cloned() else {
            continue; // Notification: no response
        };
        let method = req.get("method").and_then(JsonValue::as_str).unwrap_or("");
        let params = req.get("params").cloned().unwrap_or_else(|| JsonValue::Object(vec![]));

        let response = match method {
            "initialize" => {
                let requested = params.get("protocolVersion").and_then(JsonValue::as_str).unwrap_or(PROTOCOLS[0]);
                let protocol = if PROTOCOLS.contains(&requested) { requested } else { PROTOCOLS[0] };
                initialized = true;
                JsonValue::Object(vec![
                    ("jsonrpc".into(), JsonValue::String("2.0".into())),
                    ("id".into(), id),
                    (
                        "result".into(),
                        JsonValue::Object(vec![
                            ("protocolVersion".into(), JsonValue::String(protocol.into())),
                            (
                                "capabilities".into(),
                                JsonValue::Object(vec![(
                                    "tools".into(),
                                    JsonValue::Object(vec![("listChanged".into(), JsonValue::Bool(false))]),
                                )]),
                            ),
                            (
                                "serverInfo".into(),
                                JsonValue::Object(vec![
                                    ("name".into(), JsonValue::String("sky".into())),
                                    ("version".into(), JsonValue::String(env!("CARGO_PKG_VERSION").into())),
                                ]),
                            ),
                            (
                                "instructions".into(),
                                JsonValue::String("Delegate through Sky MCP tools. Live status is reported in sky_status.".into()),
                            ),
                        ]),
                    ),
                ])
            }
            _ if !initialized => JsonValue::Object(vec![
                ("jsonrpc".into(), JsonValue::String("2.0".into())),
                ("id".into(), id),
                (
                    "error".into(),
                    JsonValue::Object(vec![
                        ("code".into(), JsonValue::Number("-32600".into())),
                        ("message".into(), JsonValue::String("Initialize before using tools".into())),
                    ]),
                ),
            ]),
            "ping" => JsonValue::Object(vec![
                ("jsonrpc".into(), JsonValue::String("2.0".into())),
                ("id".into(), id),
                ("result".into(), JsonValue::Object(vec![])),
            ]),
            "tools/list" => JsonValue::Object(vec![
                ("jsonrpc".into(), JsonValue::String("2.0".into())),
                ("id".into(), id),
                ("result".into(), policy_tools(&shared.0.lock().unwrap().policy)),
            ]),
            "tools/call" => {
                let tool_name = params.get("name").and_then(JsonValue::as_str).unwrap_or("");
                let tool_args = params.get("arguments").cloned().unwrap_or_else(|| JsonValue::Object(vec![]));
                let call_val = match handle_tool_call(&shared, tool_name, &tool_args) {
                    Ok(v) => JsonValue::Object(vec![
                        (
                            "content".into(),
                            JsonValue::Array(vec![JsonValue::Object(vec![
                                ("type".into(), JsonValue::String("text".into())),
                                ("text".into(), JsonValue::String(stringify(&v))),
                            ])]),
                        ),
                        ("isError".into(), JsonValue::Bool(false)),
                    ]),
                    Err(e) => JsonValue::Object(vec![
                        (
                            "content".into(),
                            JsonValue::Array(vec![JsonValue::Object(vec![
                                ("type".into(), JsonValue::String("text".into())),
                                ("text".into(), JsonValue::String(e)),
                            ])]),
                        ),
                        ("isError".into(), JsonValue::Bool(true)),
                    ]),
                };
                JsonValue::Object(vec![
                    ("jsonrpc".into(), JsonValue::String("2.0".into())),
                    ("id".into(), id),
                    ("result".into(), call_val),
                ])
            }
            _ => JsonValue::Object(vec![
                ("jsonrpc".into(), JsonValue::String("2.0".into())),
                ("id".into(), id),
                (
                    "error".into(),
                    JsonValue::Object(vec![
                        ("code".into(), JsonValue::Number("-32601".into())),
                        ("message".into(), JsonValue::String("Method not found".into())),
                    ]),
                ),
            ]),
        };

        if writeln!(out, "{}", stringify(&response)).is_err() || out.flush().is_err() {
            break;
        }
    }

    let mut state = shared.0.lock().unwrap();
    state.closing = true;
    for job in state.jobs.values().filter(|job| job.final_receipt.is_none()) {
        let _ = fs::write(job.folder.join("CANCEL"), b"1");
    }
    while state.jobs.values().any(|job| job.final_receipt.is_none()) {
        state = shared.1.wait(state).unwrap();
    }
    live_log::emit(vec![("event".into(), JsonValue::String("mcp_shutdown".into()))]);
    0
}

#[cfg(test)]
mod tests {
    use super::*;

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
            vec!["sky_policy", "sky_run", "sky_submit", "sky_status", "sky_cancel", "sky_result"]
        );
    }

    #[test]
    fn request_id_and_task_validation() {
        assert!(valid_request_id("req-1_abc"));
        assert!(!valid_request_id(""));
        assert!(!valid_request_id("bad id with spaces"));
        assert!(valid_task("Fix bug in calc.py"));
        assert!(!valid_task("   "));
    }

    #[test]
    fn scoped_worker_receives_read_paths_and_pins() {
        let policy = parse_json(r#"{"scoped_inputs":["src/main.py","test qa.py"],"check_inputs":{"test qa.py":"digest"}}"#).unwrap();
        assert_eq!(Policy::scope_args(&policy).unwrap(), [
            "--scoped", "--read=src/main.py", "--read=test qa.py",
            r#"--pinned-check-inputs={"test qa.py":"digest"}"#,
        ]);
    }
}
