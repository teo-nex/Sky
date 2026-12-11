//! Parent replies are bound to the worker's immutable request bytes and round.
use crate::json::{JsonValue, parse_control, stringify};
use crate::native_fs::Root;
use std::path::{Path, PathBuf};

struct Pending {
    state: Root,
    name: String,
    value: JsonValue,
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

fn pending(job: &Path, install: &str) -> Result<Option<Pending>, String> {
    let channel = job.join("PARENT-CHANNEL.json");
    if !channel.try_exists().map_err(|e| e.to_string())? {
        return Ok(None);
    }
    let text = crate::contract::read_control_file(&channel)?;
    let doc: JsonValue = parse_control(&text).map_err(|_| "Invalid parent channel")?;
    let run = PathBuf::from(
        doc.get("run")
            .and_then(JsonValue::as_str)
            .ok_or("Missing bound run")?,
    );
    let state = run.join("state");
    if run.parent() != Some(Path::new(install).join("runs").as_path())
        || !run
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|s| s.starts_with("run-"))
        || doc.get("state").and_then(JsonValue::as_str) != state.to_str()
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
        let text = std::str::from_utf8(&snapshot.bytes).map_err(|_| "Invalid review request")?;
        let mut value: JsonValue = parse_control(text).map_err(|_| "Invalid review request")?;
        // The worker publishes the normalized path of its opened workspace.
        // On Windows a registered run may carry a verbatim drive prefix.
        let candidate = root.path.join("prepared").join("workspace");
        if value.get("round").and_then(JsonValue::as_u64) != round.parse().ok()
            || value.get("candidate").and_then(JsonValue::as_str) != candidate.to_str()
        {
            return Err("Review candidate does not match bound worker".into());
        }
        set_object_field(
            &mut value,
            "request_sha256",
            JsonValue::String(snapshot.sha256),
        );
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
    args: &JsonValue,
) -> Result<JsonValue, String> {
    let pending = pending(job, install)?.ok_or("No pending parent review")?;
    if action == "sky_review" {
        return parse_control(&pending.value.to_string());
    }
    let args: JsonValue = parse_control(&stringify(args)).map_err(|_| "Invalid feedback")?;
    let round = args.get("round").cloned().unwrap_or(JsonValue::Null);
    let request_sha256 = args
        .get("request_sha256")
        .cloned()
        .unwrap_or(JsonValue::Null);
    if args.as_object().is_none_or(|m| m.len() != 5)
        || round.as_u64() != pending.value.get("round").and_then(JsonValue::as_u64)
        || request_sha256.as_str()
            != pending
                .value
                .get("request_sha256")
                .and_then(JsonValue::as_str)
    {
        return Err("Stale or replayed parent feedback".into());
    }
    let text = args
        .get("feedback")
        .and_then(JsonValue::as_str)
        .filter(|s| s.len() <= 16000 && !s.contains('\0'))
        .ok_or("Invalid feedback")?;
    let decision = args.get("decision").cloned().unwrap_or(JsonValue::Null);
    match decision.as_str() {
        Some("accept") if text.is_empty() => {}
        Some("revise") if !text.trim().is_empty() => {}
        Some("reject") => {}
        _ => return Err("Invalid parent decision".into()),
    }
    let reply = object(vec![
        ("round", round.clone()),
        ("request_sha256", request_sha256),
        ("decision", decision),
        ("feedback", JsonValue::String(text.into())),
    ]);
    let bytes = stringify(&reply);
    if let Some(round_number) = round.as_u64() {
        let name = format!("PARENT-FEEDBACK-{round_number:04}.json");
        let audit = Root::open(job)?;
        match audit.read(&name, bytes.len())? {
            None => {
                audit.create(&name, bytes.as_bytes(), 0o600)?;
            }
            Some(saved) if saved.bytes == bytes.as_bytes() => {}
            Some(_) => {
                return Err("A different decision was already recorded for this round".into());
            }
        }
    }
    pending
        .state
        .create(&pending.name, bytes.as_bytes(), 0o600)?;
    parse_control(r#"{"ok":true}"#)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feedback_resumes_only_the_same_recorded_decision() {
        let temp = std::env::temp_dir().canonicalize().unwrap();
        let install = temp.join(format!(
            "sky-feedback-retry-{}-{}",
            std::process::id(),
            super::super::live_log::now_ms()
        ));
        let job = install.join("job");
        let run = install.join("runs").join("run-test");
        let state = run.join("state");
        let workspace = state.join("prepared").join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let candidate = Root::open(&workspace).unwrap().path.clone();
        std::fs::create_dir(&job).unwrap();
        let channel = object(vec![
            ("run", JsonValue::String(run.display().to_string())),
            ("state", JsonValue::String(state.display().to_string())),
        ]);
        std::fs::write(job.join("PARENT-CHANNEL.json"), stringify(&channel)).unwrap();
        let request = stringify(&object(vec![
            ("round", JsonValue::Number("1".into())),
            (
                "candidate",
                JsonValue::String(candidate.display().to_string()),
            ),
        ]));
        std::fs::write(state.join("parent-review-0001.request.json"), &request).unwrap();
        let decision = object(vec![
            ("round", JsonValue::Number("1".into())),
            (
                "request_sha256",
                JsonValue::String(crate::sha256::hex(request.as_bytes())),
            ),
            ("decision", JsonValue::String("accept".into())),
            ("feedback", JsonValue::String(String::new())),
        ]);
        let review = respond(
            &job,
            install.to_str().unwrap(),
            "sky_review",
            &JsonValue::Null,
        )
        .unwrap();
        assert_eq!(
            review.get("candidate").and_then(JsonValue::as_str),
            candidate.to_str()
        );
        let audit = stringify(&decision);
        std::fs::write(job.join("PARENT-FEEDBACK-0001.json"), &audit).unwrap();
        let mut args = decision;
        set_object_field(&mut args, "request_id", JsonValue::String("case".into()));
        let mut conflict = args.clone();
        set_object_field(
            &mut conflict,
            "decision",
            JsonValue::String("reject".into()),
        );
        let reply = state.join("parent-review-0001.reply.json");
        assert!(respond(&job, install.to_str().unwrap(), "sky_feedback", &conflict).is_err());
        assert!(!reply.exists());
        respond(&job, install.to_str().unwrap(), "sky_feedback", &args).unwrap();
        assert_eq!(std::fs::read_to_string(reply).unwrap(), audit);
        assert!(!awaiting(&job, install.to_str().unwrap()));
        std::fs::remove_dir_all(install).unwrap();
    }
}
