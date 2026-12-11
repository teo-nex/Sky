//! Operator-enabled parent review. The model cannot select the channel or scope.
//! Each reply is bound to one immutable request and the verified workspace bytes.
use crate::model_client::Deadline;
use crate::{
    json::{self, JsonValue as J},
    native_fs::Root,
    revision, sha256,
    worker_tools::Tools,
};
use std::{
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

pub enum Decision {
    Accept,
    Revise(String),
    Reject,
}

fn decode(value: &J, round: u64, digest: &str) -> Result<Decision, &'static str> {
    let fields = value.as_object().ok_or("PARENT_FEEDBACK_INVALID")?;
    let mut keys = std::collections::BTreeSet::new();
    if fields.len() != 4 || fields.iter().any(|(k, _)| !keys.insert(k.as_str())) {
        return Err("PARENT_FEEDBACK_INVALID");
    }
    if value.get("round").and_then(J::as_u64) != Some(round)
        || value.get("request_sha256").and_then(J::as_str) != Some(digest)
    {
        return Err("PARENT_FEEDBACK_STALE");
    }
    let feedback = value
        .get("feedback")
        .and_then(J::as_str)
        .ok_or("PARENT_FEEDBACK_INVALID")?;
    if feedback.len() > 16000 || feedback.contains('\0') {
        return Err("PARENT_FEEDBACK_INVALID");
    }
    match value.get("decision").and_then(J::as_str) {
        Some("accept") if feedback.is_empty() => Ok(Decision::Accept),
        Some("revise") if !feedback.trim().is_empty() => Ok(Decision::Revise(feedback.into())),
        Some("reject") => Ok(Decision::Reject),
        _ => Err("PARENT_FEEDBACK_INVALID"),
    }
}

fn candidate_snapshot(
    workspace: &Path,
    draft: &crate::sealed::Draft,
) -> Result<revision::Snapshot, String> {
    // The seal requires existing writable files to be inputs. Review measures
    // the candidate after edits, so a deleted writable input is now absent
    // and a newly created writable file is now present. Keep the same union.
    let mut measured = draft.clone();
    measured
        .inputs
        .retain(|name| !draft.write_scope.contains(name));
    for path in &draft.write_scope {
        match workspace.join(path).symlink_metadata() {
            Ok(_) => measured.inputs.push(path.clone()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(format!(
                    "Cannot inspect writable candidate file '{path}': {error}"
                ));
            }
        }
    }
    revision::snapshot(workspace, &measured)
}

pub fn wait(
    state: &Path,
    round: u64,
    tools: &Tools,
    checks: &[J],
    deadline: Deadline,
    cancel: &AtomicBool,
) -> Result<Decision, &'static str> {
    let root = Root::open(state).map_err(|_| "PARENT_FEEDBACK_INTEGRITY")?;
    let before = candidate_snapshot(
        tools.prepared().workspace(),
        &tools.prepared().authority().draft,
    )
    .map_err(|_| "PARENT_FEEDBACK_INTEGRITY")?;
    let files = J::Object(
        before
            .baseline
            .iter()
            .map(|(k, v)| (k.clone(), v.clone().map(J::String).unwrap_or(J::Null)))
            .collect(),
    );
    let request = J::Object(vec![
        ("round".into(), J::Number(round.to_string())),
        (
            "worker_pid".into(),
            J::Number(std::process::id().to_string()),
        ),
        (
            "candidate".into(),
            J::String(tools.prepared().workspace().to_string_lossy().into()),
        ),
        ("files".into(), files),
        ("tool_results".into(), J::Array(checks.to_vec())),
        ("state".into(), J::String("AWAITING_REVIEW".into())),
    ]);
    let name = format!("parent-review-{round:04}.request.json");
    let bytes = json::stringify(&request).into_bytes();
    let digest = sha256::hex(&bytes);
    root.create(&name, &bytes, 0o600)
        .map_err(|_| "PARENT_FEEDBACK_INTEGRITY")?;
    let reply = format!("parent-review-{round:04}.reply.json");
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("CANCELLED");
        }
        if Instant::now() >= deadline {
            return Err("DEADLINE_EXCEEDED");
        }
        let original = root
            .read(&name, 262144)
            .map_err(|_| "PARENT_FEEDBACK_INTEGRITY")?
            .ok_or("PARENT_FEEDBACK_INTEGRITY")?;
        if original.bytes != bytes {
            return Err("PARENT_FEEDBACK_INTEGRITY");
        }
        if let Some(data) = root
            .read(&reply, 32768)
            .map_err(|_| "PARENT_FEEDBACK_INTEGRITY")?
        {
            let text = std::str::from_utf8(&data.bytes).map_err(|_| "PARENT_FEEDBACK_INVALID")?;
            let value = json::Parser::new(text)
                .and_then(|mut p| p.parse())
                .map_err(|_| "PARENT_FEEDBACK_INVALID")?;
            let decision = decode(&value, round, &digest)?;
            let after = candidate_snapshot(
                tools.prepared().workspace(),
                &tools.prepared().authority().draft,
            )
            .map_err(|_| "PARENT_FEEDBACK_INTEGRITY")?;
            if after != before {
                return Err("PARENT_FEEDBACK_CANDIDATE_CHANGED");
            }
            root.create(
                &format!("parent-review-{round:04}.consumed.json"),
                &data.bytes,
                0o600,
            )
            .map_err(|_| "PARENT_FEEDBACK_INTEGRITY")?;
            return Ok(decision);
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn value(s: &str) -> J {
        json::Parser::new(s).unwrap().parse().unwrap()
    }

    fn review_draft() -> crate::sealed::Draft {
        crate::sealed::parse_draft(
            r#"{
            "schema_version": 2,
            "task_id": "review-test",
            "goal": "Measure a candidate",
            "inputs": ["input.txt"],
            "scope": {"write": ["created.txt"]},
            "checks": ["acceptance"],
            "commands": [],
            "context": {"summary": "review"},
            "requirements": [{"text": "finish", "source": "user", "checks": ["acceptance"]}],
            "budgets": {"model_calls": 1, "tool_calls": 2, "seconds": 30, "context_chars": 1000}
        }"#,
        )
        .unwrap()
    }

    #[test]
    fn candidate_snapshot_tracks_created_and_deleted_writable_inputs() {
        let unique = format!(
            "sky-parent-feedback-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let temp = std::env::temp_dir();
        // Windows snapshot roots use drive-letter paths; canonicalize adds
        // the extended-path prefix. Unix roots must resolve symlink aliases.
        #[cfg(not(windows))]
        let temp = temp.canonicalize().unwrap();
        let workspace = temp.join(unique);
        std::fs::create_dir(&workspace).unwrap();
        std::fs::write(workspace.join("input.txt"), b"input\n").unwrap();
        std::fs::write(workspace.join("created.txt"), b"created\n").unwrap();
        let draft = review_draft();

        let original_error = revision::snapshot(&workspace, &draft).unwrap_err();
        assert!(
            matches!(
                original_error.as_str(),
                "existing writable file 'created.txt' must also be declared in inputs"
                    | "existing writable file 'created.txt' must also be input"
            ),
            "{original_error}"
        );
        let snapshot = candidate_snapshot(&workspace, &draft).unwrap();
        assert!(
            snapshot
                .baseline
                .get("created.txt")
                .is_some_and(Option::is_some)
        );
        let mut draft = draft;
        draft.inputs.push("deleted.txt".into());
        draft.write_scope.push("deleted.txt".into());
        let snapshot = candidate_snapshot(&workspace, &draft).unwrap();
        assert_eq!(snapshot.baseline.get("deleted.txt"), Some(&None));
        assert!(
            snapshot
                .baseline
                .get("created.txt")
                .is_some_and(Option::is_some)
        );
        std::fs::remove_file(workspace.join("input.txt")).unwrap();
        assert!(candidate_snapshot(&workspace, &draft).is_err());
        std::fs::remove_dir_all(workspace).unwrap();
    }

    #[test]
    fn replies_bind_round_digest_and_exact_schema() {
        let good = value(
            r#"{"round":1,"request_sha256":"abc","decision":"revise","feedback":"Fix Unicode totals"}"#,
        );
        assert!(matches!(decode(&good, 1, "abc"), Ok(Decision::Revise(_))));
        assert!(decode(&good, 2, "abc").is_err());
        assert!(decode(&good, 1, "changed").is_err());
        for text in [
            r#"{"round":1,"request_sha256":"abc","decision":"retry","feedback":"x"}"#,
            r#"{"round":1,"request_sha256":"abc","decision":"revise","feedback":" "}"#,
            r#"{"round":1,"request_sha256":"abc","decision":"accept","feedback":"silently ignored"}"#,
            r#"{"round":1,"request_sha256":"abc","decision":"accept","feedback":"","path":"/tmp"}"#,
        ] {
            assert!(decode(&value(text), 1, "abc").is_err());
        }
    }
}
