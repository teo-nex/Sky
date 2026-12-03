//! Persistent single-owner job budget shared with the Python MCP adapter.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::path::Path;

use super::{JobEntry, epoch_seconds_lexeme, valid_request_id, write_new_control};
use crate::contract::read_control_file;
use crate::json::{JsonValue, parse_control};

fn read_record(path: &Path) -> Result<JsonValue, String> {
    parse_control(&read_control_file(path)?)
}

/// Reads the recorded native worker process of a job folder and reports its
/// pid while that process is still alive.
#[cfg(unix)]
fn live_worker_pid(folder: &Path) -> Option<u32> {
    let record = read_record(&folder.join("WORKER.json")).ok()?;
    let pid_field = record.get("pid")?;
    let raw = pid_field
        .as_str()
        .or_else(|| pid_field.as_integer_lexeme())?;
    let raw = raw.parse::<i32>().ok()?;
    // getpriority(PRIO_PROCESS, pid) succeeds for any live process of this
    // user and fails with ESRCH once it is gone: a liveness probe that
    // delivers no signal.
    let pid = rustix::process::Pid::from_raw(raw)?;
    rustix::process::getpriority_process(Some(pid)).ok()?;
    Some(raw as u32)
}

#[cfg(not(unix))]
fn live_worker_pid(_folder: &Path) -> Option<u32> {
    None
}

#[cfg(unix)]
fn open_guard(root: &Path) -> Result<File, String> {
    // Pin the already verified directory and open only the leaf with O_NOFOLLOW.
    // This matches file_updates.exclusive_lock instead of following a swapped guard.
    let held = crate::native_fs::Root::open(root)?;
    let flags = rustix::fs::OFlags::RDWR
        | rustix::fs::OFlags::CREATE
        | rustix::fs::OFlags::NOFOLLOW
        | rustix::fs::OFlags::CLOEXEC;
    let fd = rustix::fs::openat(
        &held.fd,
        "SERVER.guard",
        flags,
        rustix::fs::Mode::from_raw_mode(0o600),
    )
    .map_err(|err| format!("Cannot open policy guard: {err}"))?;
    let guard = File::from(fd);
    guard
        .try_lock()
        .map_err(|err| format!("Cannot lock policy: {err}"))?;
    Ok(guard)
}

#[cfg(not(unix))]
fn open_guard(root: &Path) -> Result<File, String> {
    let guard = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join("SERVER.guard"))
        .map_err(|err| format!("Cannot open policy guard: {err}"))?;
    guard
        .try_lock()
        .map_err(|err| format!("Cannot lock policy: {err}"))?;
    Ok(guard)
}

pub(super) fn open(
    root: &Path,
    policy_sha: &str,
) -> Result<(File, BTreeMap<String, JobEntry>), String> {
    let guard = open_guard(root)?;

    let mut jobs = BTreeMap::new();
    for entry in fs::read_dir(root).map_err(|err| err.to_string())? {
        let entry = entry.map_err(|err| err.to_string())?;
        if !entry.file_name().to_string_lossy().starts_with("job-") {
            continue;
        }
        let folder = entry.path();
        let request_path = folder.join("REQUEST.json");
        if !request_path.try_exists().map_err(|err| err.to_string())? {
            continue;
        }
        let request = read_record(&request_path)?;
        let id = request
            .get("request_id")
            .and_then(JsonValue::as_str)
            .ok_or("Missing saved request ID")?;
        if !valid_request_id(id)
            || jobs.contains_key(id)
            || request.get("policy_sha256").and_then(JsonValue::as_str) != Some(policy_sha)
        {
            return Err("Invalid or duplicate saved request".into());
        }
        let task = request
            .get("task")
            .and_then(JsonValue::as_str)
            .ok_or("Missing saved task")?;
        let final_path = folder.join("FINAL.json");
        let receipt = if final_path.try_exists().map_err(|err| err.to_string())? {
            read_record(&final_path)?
        } else if let Some(pid) = live_worker_pid(&folder) {
            // A detached native worker is still running and will persist its
            // own FINAL.json. Leave the folder untouched and expose the job as
            // running; sky_status/sky_result adopt the receipt from disk when
            // it lands.
            jobs.insert(
                id.into(),
                JobEntry {
                    request_id: id.into(),
                    task: task.into(),
                    status_file: folder.join("status.json"),
                    folder,
                    final_receipt: None,
                    waiting: None,
                    worker_pid: Some(pid),
                },
            );
            continue;
        } else {
            if !folder.join("CANCEL").exists() {
                write_new_control(&folder, "CANCEL", b"1")?;
            }
            let receipt = JsonValue::Object(vec![
                ("state".into(), JsonValue::String("INTERRUPTED".into())),
                (
                    "error".into(),
                    JsonValue::String(
                        "The MCP server stopped before saving a final result".into(),
                    ),
                ),
                (
                    "usage".into(),
                    JsonValue::Object(vec![(
                        "state".into(),
                        JsonValue::String("unknown".into()),
                    )]),
                ),
                (
                    "finished_at".into(),
                    JsonValue::Number(epoch_seconds_lexeme()),
                ),
                ("retries".into(), JsonValue::Number("0".into())),
            ]);
            write_new_control(
                &folder,
                "FINAL.json",
                &(crate::json::stringify(&receipt) + "\n").as_bytes(),
            )?;
            receipt
        };
        jobs.insert(
            id.into(),
            JobEntry {
                request_id: id.into(),
                task: task.into(),
                status_file: folder.join("status.json"),
                folder,
                final_receipt: Some(receipt),
                waiting: None,
                worker_pid: None,
            },
        );
    }
    Ok((guard, jobs))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restart_preserves_jobs_and_cancels_unfinished_work() {
        let root = std::env::temp_dir().canonicalize().unwrap().join(format!(
            "sky-mcp-recover-{}-{}",
            std::process::id(),
            crate::live_log::now_ms()
        ));
        let folder = root.join("job-1");
        fs::create_dir_all(&folder).unwrap();
        fs::write(
            folder.join("REQUEST.json"),
            r#"{"request_id":"ticket","task":"test","policy_sha256":"f00"}"#,
        )
        .unwrap();
        let (guard, jobs) = open(&root, "f00").unwrap();
        let receipt = jobs["ticket"].final_receipt.as_ref().unwrap();
        assert_eq!(
            receipt.get("state").and_then(JsonValue::as_str),
            Some("INTERRUPTED")
        );
        assert_eq!(
            receipt
                .get("usage")
                .and_then(|u| u.get("state"))
                .and_then(JsonValue::as_str),
            Some("unknown")
        );
        assert!(folder.join("CANCEL").is_file());
        assert!(open(&root, "f00").is_err());
        drop(guard);
        assert_eq!(open(&root, "f00").unwrap().1.len(), 1);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn restart_recovers_by_worker_liveness() {
        let root = std::env::temp_dir().canonicalize().unwrap().join(format!(
            "sky-mcp-recover-{}-{}",
            std::process::id(),
            crate::live_log::now_ms()
        ));
        for (name, pid) in [
            // This test process is definitely alive.
            ("live", std::process::id()),
            // A child that already exited and was reaped: its pid is gone.
            ("dead", {
                let mut child = std::process::Command::new("/bin/sh")
                    .arg("-c")
                    .arg("exit 0")
                    .spawn()
                    .unwrap();
                let pid = child.id();
                child.wait().unwrap();
                pid
            }),
        ] {
            let folder = root.join(format!("job-{name}"));
            fs::create_dir_all(&folder).unwrap();
            fs::write(
                folder.join("REQUEST.json"),
                format!(r#"{{"request_id":"{name}","task":"test","policy_sha256":"f00"}}"#),
            )
            .unwrap();
            fs::write(folder.join("WORKER.json"), format!("{{\"pid\":{pid}}}\n")).unwrap();
        }
        let (guard, jobs) = open(&root, "f00").unwrap();
        let live = &jobs["live"];
        assert!(
            live.final_receipt.is_none() && live.worker_pid.is_some(),
            "a live detached worker owns its receipt"
        );
        drop(guard);
        let dead = root.join("job-dead");
        let receipt = jobs["dead"].final_receipt.as_ref().unwrap();
        assert_eq!(
            receipt.get("state").and_then(JsonValue::as_str),
            Some("INTERRUPTED")
        );
        assert!(dead.join("CANCEL").is_file());
        let live_folder = root.join("job-live");
        assert!(!live_folder.join("FINAL.json").exists());
        assert!(!live_folder.join("CANCEL").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn guard_and_recovery_writes_do_not_follow_symlinks() {
        let root = std::env::temp_dir().canonicalize().unwrap().join(format!(
            "sky-mcp-links-{}-{}",
            std::process::id(),
            crate::live_log::now_ms()
        ));
        let folder = root.join("job-1");
        fs::create_dir_all(&folder).unwrap();
        fs::write(
            folder.join("REQUEST.json"),
            r#"{"request_id":"ticket","task":"test","policy_sha256":"f00"}"#,
        )
        .unwrap();
        let outside = root.join("outside");
        fs::write(&outside, b"secret").unwrap();
        std::os::unix::fs::symlink(&outside, folder.join("CANCEL")).unwrap();
        assert!(open(&root, "f00").is_ok());
        assert_eq!(fs::read(&outside).unwrap(), b"secret");
        fs::remove_dir_all(root).unwrap();
    }
}
