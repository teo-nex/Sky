//! Parent replies are bound to the worker's immutable request bytes and round.
use crate::native_fs::Root;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

struct Pending {
    state: Root,
    name: String,
    value: Value,
}

fn pending(job: &Path, install: &str) -> Result<Option<Pending>, String> {
    let channel = job.join("PARENT-CHANNEL.json");
    if !channel.try_exists().map_err(|e| e.to_string())? {
        return Ok(None);
    }
    let doc: Value = serde_json::from_str(&crate::contract::read_control_file(&channel)?)
        .map_err(|_| "Invalid parent channel")?;
    let run = PathBuf::from(doc["run"].as_str().ok_or("Missing bound run")?);
    let state = run.join("state");
    if run.parent() != Some(Path::new(install).join("runs").as_path())
        || !run
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|s| s.starts_with("run-"))
        || doc["state"].as_str() != state.to_str()
    {
        return Err("Invalid bound run".into());
    }
    if !state.try_exists().map_err(|e| e.to_string())? {
        return Ok(None);
    }
    let root = Root::open(&state)?;
    for entry in std::fs::read_dir(&state).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name();
        let Some(round) = name
            .to_str()
            .and_then(|s| s.strip_prefix("parent-review-"))
            .and_then(|s| s.strip_suffix(".request.json"))
        else {
            continue;
        };
        if round.len() != 4 || !round.bytes().all(|b| b.is_ascii_digit()) {
            return Err("Invalid review round".into());
        }
        let reply = format!("parent-review-{round}.reply.json");
        if root.read(&reply, 32768)?.is_some() {
            continue;
        }
        let snapshot = root
            .read(name.to_str().unwrap(), 262144)?
            .ok_or("Missing review request")?;
        let mut value: Value =
            serde_json::from_slice(&snapshot.bytes).map_err(|_| "Invalid review request")?;
        if value["round"].as_u64() != round.parse().ok()
            || value["candidate"].as_str() != state.join("prepared/workspace").to_str()
        {
            return Err("Review candidate does not match bound worker".into());
        }
        value["request_sha256"] = json!(snapshot.sha256);
        return Ok(Some(Pending {
            state: root,
            name: reply,
            value,
        }));
    }
    Ok(None)
}

pub(super) fn awaiting(job: &Path, install: &str) -> bool {
    pending(job, install).is_ok_and(|v| v.is_some())
}

pub(super) fn respond(
    job: &Path,
    install: &str,
    action: &str,
    args: &crate::json::JsonValue,
) -> Result<crate::json::JsonValue, String> {
    let pending = pending(job, install)?.ok_or("No pending parent review")?;
    if action == "sky_review" {
        return crate::json::parse_control(&pending.value.to_string());
    }
    let args: Value =
        serde_json::from_str(&crate::json::stringify(args)).map_err(|_| "Invalid feedback")?;
    if args.as_object().is_none_or(|m| m.len() != 5)
        || args["round"] != pending.value["round"]
        || args["request_sha256"] != pending.value["request_sha256"]
    {
        return Err("Stale or replayed parent feedback".into());
    }
    let text = args["feedback"]
        .as_str()
        .filter(|s| s.len() <= 16000 && !s.contains('\0'))
        .ok_or("Invalid feedback")?;
    match args["decision"].as_str() {
        Some("accept") if text.is_empty() => {}
        Some("revise") if !text.trim().is_empty() => {}
        Some("reject") => {}
        _ => return Err("Invalid parent decision".into()),
    }
    let reply = json!({"round":args["round"],"request_sha256":args["request_sha256"],"decision":args["decision"],"feedback":text});
    pending
        .state
        .create(&pending.name, reply.to_string().as_bytes(), 0o600)?;
    crate::json::parse(r#"{"ok":true}"#)
}
