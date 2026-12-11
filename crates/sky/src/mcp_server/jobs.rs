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

#[cfg(unix)]
fn guard_file(root: &Path, name: &str) -> Result<File, String> {
    // Pin the already verified directory and open only the leaf with O_NOFOLLOW.
    // This matches file_updates.exclusive_lock instead of following a swapped guard.
    let held = crate::native_fs::Root::open(root)?;
    let flags = rustix::fs::OFlags::RDWR
        | rustix::fs::OFlags::CREATE
        | rustix::fs::OFlags::NOFOLLOW
        | rustix::fs::OFlags::CLOEXEC;
    let fd = rustix::fs::openat(
        &held.fd,
        name,
        flags,
        rustix::fs::Mode::from_raw_mode(0o600),
    )
    .map_err(|err| format!("Cannot open policy guard: {err}"))?;
    Ok(File::from(fd))
}

#[cfg(windows)]
fn guard_file(root: &Path, name: &str) -> Result<File, String> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    let _root = crate::native_fs::Root::open(root)?;
    let guard = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .custom_flags(0x00200000) // FILE_FLAG_OPEN_REPARSE_POINT
        .open(root.join(name))
        .map_err(|e| e.to_string())?;
    let meta = guard.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.file_attributes() & 0x400 != 0 {
        return Err("Invalid guard file".into());
    }
    Ok(guard)
}

// None means another process holds this exact job's lease. A recycled OS PID
// can never claim ownership, and process termination releases the lock on all hosts.
pub(super) fn try_guard(root: &Path, name: &str) -> Result<Option<File>, String> {
    let file = guard_file(root, name)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(err)) => Err(err.to_string()),
    }
}

/// A concurrent fork may keep a duplicate until exec. Release ownership at
/// the server boundary, independently of when the last descriptor closes.
pub(super) struct ServerGuard(File);

impl Drop for ServerGuard {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

pub(super) fn open(
    root: &Path,
    policy_sha: &str,
) -> Result<(ServerGuard, BTreeMap<String, JobEntry>), String> {
    let guard =
        ServerGuard(try_guard(root, "SERVER.guard")?.ok_or("Cannot lock policy: already in use")?);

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
        let lease = try_guard(&folder, "WORKER.guard")?;
        let receipt = if final_path.try_exists().map_err(|err| err.to_string())? {
            read_record(&final_path)?
        } else if lease.is_none() {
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
                    worker_owned: true,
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
                    JsonValue::String("The MCP server stopped before saving a final result".into()),
                ),
                (
                    "usage".into(),
                    JsonValue::Object(vec![("state".into(), JsonValue::String("unknown".into()))]),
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
                (crate::json::stringify(&receipt) + "\n").as_bytes(),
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
                worker_owned: false,
            },
        );
    }
    Ok((guard, jobs))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn restart_does_not_wait_for_inherited_server_descriptor() {
        let root = std::env::temp_dir().canonicalize().unwrap().join(format!(
            "sky-mcp-inherited-{}-{}",
            std::process::id(),
            crate::live_log::now_ms()
        ));
        fs::create_dir(&root).unwrap();
        let (owner, _) = open(&root, "policy").unwrap();
        // Like a concurrent fork before exec, a duplicate keeps the open file description alive.
        let inherited = owner.0.try_clone().unwrap();
        assert!(open(&root, "policy").is_err());
        drop(owner);
        let reopened = open(&root, "policy").map(|_| ());
        drop(inherited);
        fs::remove_dir_all(&root).unwrap();
        reopened.unwrap();
    }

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
            "sky-mcp-lease-{}-{}",
            std::process::id(),
            crate::live_log::now_ms()
        ));
        for name in ["live", "dead"] {
            let folder = root.join(format!("job-{name}"));
            fs::create_dir_all(&folder).unwrap();
            fs::write(
                folder.join("REQUEST.json"),
                format!(r#"{{"request_id":"{name}","task":"test","policy_sha256":"f00"}}"#),
            )
            .unwrap();
        }
        let lease = try_guard(&root.join("job-live"), "WORKER.guard")
            .unwrap()
            .unwrap();
        let (guard, jobs) = open(&root, "f00").unwrap();
        let live = &jobs["live"];
        assert!(
            live.final_receipt.is_none() && live.worker_owned,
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
        drop(lease);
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
