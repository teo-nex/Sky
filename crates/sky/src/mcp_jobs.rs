//! Persistent single-owner job budget shared with the Python MCP adapter.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::path::Path;

use super::{JobEntry, valid_request_id};
use crate::contract::read_control_file;
use crate::json::{JsonValue, parse_control};

fn read_record(path: &Path) -> Result<JsonValue, String> {
    parse_control(&read_control_file(path)?)
}

pub(super) fn open(
    root: &Path,
    policy_sha: &str,
) -> Result<(File, BTreeMap<String, JobEntry>), String> {
    let guard = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join("SERVER.guard"))
        .map_err(|err| format!("Cannot open policy guard: {err}"))?;
    guard.try_lock().map_err(|err| format!("Cannot lock policy: {err}"))?;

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
        let id = request.get("request_id").and_then(JsonValue::as_str).ok_or("Missing saved request ID")?;
        if !valid_request_id(id) || jobs.contains_key(id)
            || request.get("policy_sha256").and_then(JsonValue::as_str) != Some(policy_sha)
        {
            return Err("Invalid or duplicate saved request".into());
        }
        let task = request.get("task").and_then(JsonValue::as_str).ok_or("Missing saved task")?;
        let final_path = folder.join("FINAL.json");
        let receipt = if final_path.try_exists().map_err(|err| err.to_string())? {
            read_record(&final_path)?
        } else {
            fs::write(folder.join("CANCEL"), b"1").map_err(|err| err.to_string())?;
            let text = r#"{"state":"INTERRUPTED","error":"Server stopped before recording a final result"}"#;
            fs::write(final_path, text).map_err(|err| err.to_string())?;
            parse_control(text)?
        };
        jobs.insert(id.into(), JobEntry {
            request_id: id.into(),
            task: task.into(),
            status_file: folder.join("status.json"),
            folder,
            final_receipt: Some(receipt),
        });
    }
    Ok((guard, jobs))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restart_preserves_jobs_and_cancels_unfinished_work() {
        let root = std::env::temp_dir().canonicalize().unwrap()
            .join(format!("sky-mcp-recover-{}-{}", std::process::id(), crate::live_log::now_ms()));
        let folder = root.join("job-1");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("REQUEST.json"), r#"{"request_id":"ticket","task":"test","policy_sha256":"f00"}"#).unwrap();
        let (guard, jobs) = open(&root, "f00").unwrap();
        let receipt = jobs["ticket"].final_receipt.as_ref().unwrap();
        assert_eq!(receipt.get("state").and_then(JsonValue::as_str), Some("INTERRUPTED"));
        assert!(folder.join("CANCEL").is_file());
        assert!(open(&root, "f00").is_err());
        drop(guard);
        assert_eq!(open(&root, "f00").unwrap().1.len(), 1);
        fs::remove_dir_all(root).unwrap();
    }
}
