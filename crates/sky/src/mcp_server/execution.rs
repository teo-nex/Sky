// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

//! Process lifecycle, worker leases and terminal receipt adoption.
use super::*;

pub(super) fn read_capped(path: &Path, max: usize) -> Result<Vec<u8>, io::Error> {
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

pub(super) fn child_result(folder: &Path, returncode: i32, key_env: &str) -> JsonValue {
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
pub(super) fn classify_state(rc: i32, parsed: &JsonValue, cancel_exists: bool) -> &'static str {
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

/// Adopts a worker-authored receipt that landed after this server started
/// (a detached worker completing on its own). No-op when one is already known.
pub(super) fn refresh_final_from_disk(entry: &mut JobEntry) {
    if entry.final_receipt.is_none()
        && let Some(receipt) = read_final(&entry.folder)
    {
        entry.final_receipt = Some(receipt);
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
        .and_then(|root| root.create("FINAL.json", (stringify(&receipt) + "\n").as_bytes(), 0o600))
        .is_ok()
}

pub(super) fn read_final(folder: &Path) -> Option<JsonValue> {
    let text = crate::contract::read_control_file(&folder.join("FINAL.json")).ok()?;
    parse_json(&text).ok()
}

pub(super) fn complete_job(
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
        (stringify(&final_json) + "\n").as_bytes(),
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

pub(super) fn spawn_job_thread(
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
        if let Some(limit) = policy.max_changed_files {
            cmd.arg("--max-changed-files").arg(limit.to_string());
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
