//! Operator-enabled parent review. The model cannot select the channel or scope.
//! Each reply is bound to one immutable request and the verified workspace bytes.
use crate::{json::{self, JsonValue as J}, native_fs::Root, revision, sha256, worker_tools::Tools};
use crate::model_client::Deadline;
use std::{path::Path, sync::atomic::{AtomicBool, Ordering}, time::{Duration, Instant}};

pub enum Decision { Accept, Revise(String), Reject }

fn decode(value: &J, round: u64, digest: &str) -> Result<Decision, &'static str> {
    let fields = value.as_object().ok_or("PARENT_FEEDBACK_INVALID")?;
    let mut keys = std::collections::BTreeSet::new();
    if fields.len() != 4 || fields.iter().any(|(k, _)| !keys.insert(k.as_str())) {
        return Err("PARENT_FEEDBACK_INVALID");
    }
    if value.get("round").and_then(J::as_u64) != Some(round)
        || value.get("request_sha256").and_then(J::as_str) != Some(digest) {
        return Err("PARENT_FEEDBACK_STALE");
    }
    let feedback = value.get("feedback").and_then(J::as_str).ok_or("PARENT_FEEDBACK_INVALID")?;
    if feedback.len() > 16000 || feedback.contains('\0') { return Err("PARENT_FEEDBACK_INVALID"); }
    match value.get("decision").and_then(J::as_str) {
        Some("accept") if feedback.is_empty() => Ok(Decision::Accept),
        Some("revise") if !feedback.trim().is_empty() => Ok(Decision::Revise(feedback.into())),
        Some("reject") => Ok(Decision::Reject),
        _ => Err("PARENT_FEEDBACK_INVALID"),
    }
}

pub fn wait(state: &Path, round: u64, tools: &Tools, checks: &[J], deadline: Deadline,
            cancel: &AtomicBool) -> Result<Decision, &'static str> {
    let root = Root::open(state).map_err(|_| "PARENT_FEEDBACK_INTEGRITY")?;
    let before = revision::snapshot(tools.prepared().workspace(), &tools.prepared().authority().draft)
        .map_err(|_| "PARENT_FEEDBACK_INTEGRITY")?;
    let files = J::Object(before.baseline.iter().map(|(k,v)| (k.clone(), v.clone().map(J::String).unwrap_or(J::Null))).collect());
    let request = J::Object(vec![
        ("round".into(), J::Number(round.to_string())),
        ("worker_pid".into(), J::Number(std::process::id().to_string())),
        ("candidate".into(), J::String(tools.prepared().workspace().to_string_lossy().into())),
        ("files".into(), files), ("tool_results".into(), J::Array(checks.to_vec())),
        ("state".into(), J::String("AWAITING_REVIEW".into())),
    ]);
    let name = format!("parent-review-{round:04}.request.json");
    let bytes = json::stringify(&request).into_bytes();
    let digest = sha256::hex(&bytes);
    root.create(&name, &bytes, 0o600).map_err(|_| "PARENT_FEEDBACK_INTEGRITY")?;
    let reply = format!("parent-review-{round:04}.reply.json");
    loop {
        if cancel.load(Ordering::Relaxed) { return Err("CANCELLED"); }
        if Instant::now() >= deadline { return Err("DEADLINE_EXCEEDED"); }
        let original = root.read(&name, 262144).map_err(|_| "PARENT_FEEDBACK_INTEGRITY")?
            .ok_or("PARENT_FEEDBACK_INTEGRITY")?;
        if original.bytes != bytes { return Err("PARENT_FEEDBACK_INTEGRITY"); }
        if let Some(data) = root.read(&reply, 32768).map_err(|_| "PARENT_FEEDBACK_INTEGRITY")? {
            let text = std::str::from_utf8(&data.bytes).map_err(|_| "PARENT_FEEDBACK_INVALID")?;
            let value = json::Parser::new(text).and_then(|mut p| p.parse()).map_err(|_| "PARENT_FEEDBACK_INVALID")?;
            let decision = decode(&value, round, &digest)?;
            let after = revision::snapshot(tools.prepared().workspace(), &tools.prepared().authority().draft)
                .map_err(|_| "PARENT_FEEDBACK_INTEGRITY")?;
            if after != before { return Err("PARENT_FEEDBACK_CANDIDATE_CHANGED"); }
            root.create(&format!("parent-review-{round:04}.consumed.json"), &data.bytes, 0o600)
                .map_err(|_| "PARENT_FEEDBACK_INTEGRITY")?;
            return Ok(decision);
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn value(s: &str) -> J { json::Parser::new(s).unwrap().parse().unwrap() }
    #[test]
    fn replies_bind_round_digest_and_exact_schema() {
        let good = value(r#"{"round":1,"request_sha256":"abc","decision":"revise","feedback":"Fix Unicode totals"}"#);
        assert!(matches!(decode(&good,1,"abc"), Ok(Decision::Revise(_))));
        assert!(decode(&good,2,"abc").is_err());
        assert!(decode(&good,1,"changed").is_err());
        for text in [r#"{"round":1,"request_sha256":"abc","decision":"retry","feedback":"x"}"#,
                     r#"{"round":1,"request_sha256":"abc","decision":"revise","feedback":" "}"#,
                     r#"{"round":1,"request_sha256":"abc","decision":"accept","feedback":"silently ignored"}"#,
                     r#"{"round":1,"request_sha256":"abc","decision":"accept","feedback":"","path":"/tmp"}"#] {
            assert!(decode(&value(text),1,"abc").is_err());
        }
    }
}
