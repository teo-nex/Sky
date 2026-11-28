// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

//! Verified-candidate receipt validation and apply/rollback.
//!
//! The model runtime writes `state/VERIFIED-CANDIDATE.json` only after a
//! complete `code_verify`. The launcher re-walks the candidate workspace,
//! checks every digest, then applies only the sealed writable paths.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

pub use sky::candidate_delivery::{load, Receipt};
use sky::json::JsonValue;
use sky::native_fs::{FileSnapshot, Root};

use super::selection::{Selection, MAX_FILE};
use super::util::{n, obj, s, save_json, strings};

enum Written {
    Created { name: String, sha: String },
    Replaced { name: String, sha: String },
}

impl Written {
    fn name(&self) -> String {
        match self {
            Self::Created { name, .. } | Self::Replaced { name, .. } => name.clone(),
        }
    }
}

fn plan_document(
    project: &Path,
    creates: &[String],
    selection: &Selection,
    writable: &[String],
    receipt: &Receipt,
) -> JsonValue {
    let paths = obj(
        writable
            .iter()
            .map(|name| {
                let before = selection.files.get(name).map(|v| v.sha256.clone());
                let entry = obj(vec![
                    ("before_sha256", before.as_deref().map(s).unwrap_or(JsonValue::Null)),
                    (
                        "before_mode",
                        selection
                            .files
                            .get(name)
                            .map(|v| n((v.mode & 0o777) as u64))
                            .unwrap_or(JsonValue::Null),
                    ),
                    (
                        "candidate_sha256",
                        receipt.files.get(name).map(|v| s(v.clone())).unwrap_or(JsonValue::Null),
                    ),
                ]);
                (name.as_str(), entry)
            })
            .collect(),
    );
    obj(vec![
        ("source", s(project.display().to_string())),
        ("created", strings(creates)),
        ("paths", paths),
    ])
}

pub fn apply(
    project: &Path,
    run: &Path,
    candidate_snaps: &BTreeMap<String, FileSnapshot>,
    selection: &Selection,
    receipt: &Receipt,
    writable: &[String],
    creates: &[String],
) -> Result<(), String> {
    let root = Root::open(project)?;
    save_json(
        &run.join("APPLY-PLAN.json"),
        &plan_document(project, creates, selection, writable, receipt),
    )?;

    // Preflight every destination before the first write.
    selection.verify_source(project, &root)?;
    for name in writable {
        let candidate = candidate_snaps
            .get(name)
            .ok_or_else(|| format!("Missing candidate snapshot: {name}"))?;
        if receipt.files.get(name) != Some(&candidate.sha256) {
            return Err(format!("Candidate changed before application: {name}"));
        }
        if creates.contains(name) {
            if fs::symlink_metadata(project.join(name)).is_ok() {
                return Err(format!("Create destination appeared before apply: {name}"));
            }
        }
    }

    let mut written: Vec<Written> = Vec::new();
    let mut conflicts: Vec<String> = Vec::new();
    let result = (|| -> Result<(), String> {
        for name in writable {
            let candidate = &candidate_snaps[name];
            if creates.contains(name) {
                // Match the Python launcher: new files are published 0644, not
                // the private 0600 mode used inside the candidate workspace.
                root.create(name, &candidate.bytes, 0o644)?;
                written.push(Written::Created { name: name.clone(), sha: candidate.sha256.clone() });
            } else {
                let original = &selection.files[name];
                if candidate.sha256 == original.sha256 {
                    continue;
                }
                root.replace(name, &original.sha256, &candidate.bytes)?;
                written.push(Written::Replaced {
                    name: name.clone(),
                    sha: candidate.sha256.clone(),
                });
            }
        }
        // Fresh readback of every applied path.
        for name in writable {
            let expected = &candidate_snaps[name].sha256;
            let current = root
                .read(name, MAX_FILE as usize)?
                .ok_or_else(|| format!("Applied file disappeared: {name}"))?;
            if &current.sha256 != expected {
                return Err(format!("Applied file digest mismatch: {name}"));
            }
        }
        let names: Vec<String> = written.iter().map(Written::name).collect();
        save_json(
            &run.join("APPLY-STATUS.json"),
            &obj(vec![("status", s("applied")), ("written", strings(&names))]),
        )
    })();

    if let Err(error) = result {
        for item in written.iter().rev() {
            let rollback = match item {
                Written::Created { name, sha } => root.remove(name, sha),
                Written::Replaced { name, sha } => {
                    root.replace(name, sha, &selection.files[name].bytes).map(|_| ())
                }
            };
            if let Err(rollback_error) = rollback {
                conflicts.push(format!("{error}; rollback failed for {rollback_error}"));
            }
        }
        let status = if conflicts.is_empty() { "rolled_back" } else { "rollback_incomplete" };
        let names: Vec<String> = written.iter().map(Written::name).collect();
        let _ = save_json(
            &run.join("APPLY-STATUS.json"),
            &obj(vec![
                ("status", s(status)),
                ("written", strings(&names)),
                ("conflicts", strings(&conflicts)),
            ]),
        );
        if conflicts.is_empty() {
            return Err(format!("Apply failed; source changes rolled back: {error}"));
        }
        return Err(format!(
            "Apply rollback incomplete; inspect APPLY-STATUS.json and originals: {error}"
        ));
    }

    Ok(())
}

pub fn last_verification_revision(response: &JsonValue) -> Option<&str> {
    response
        .get("turns")?
        .as_array()?
        .last()?
        .get("tool_results")?
        .as_array()?
        .last()?
        .get("revision")?
        .as_str()
}

pub fn last_check_ids(response: &JsonValue) -> BTreeSet<String> {
    let mut ids = BTreeSet::new();
    if let Some(checks) = response
        .get("turns")
        .and_then(JsonValue::as_array)
        .and_then(|turns| turns.last())
        .and_then(|turn| turn.get("tool_results"))
        .and_then(JsonValue::as_array)
        .and_then(|results| results.last())
        .and_then(|result| result.get("checks"))
        .and_then(JsonValue::as_array)
    {
        for check in checks {
            if let Some(id) = check.get("id").and_then(JsonValue::as_str) {
                if check.get("passed") == Some(&JsonValue::Bool(true)) {
                    ids.insert(id.to_string());
                }
            }
        }
    }
    ids
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn receipt_reader_rejects_missing_file() {
        let dir = std::env::temp_dir().join(format!("sky-rs-receipt-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        assert!(load(&dir).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn verification_ids_are_read_from_last_result() {
        let response = sky::json::parse(
            r#"{"turns":[{"tool_results":[{"id":"v","ok":true,"checks":[{"id":"acceptance","passed":true}]}]}]}"#,
        )
        .unwrap();
        assert_eq!(last_check_ids(&response).into_iter().collect::<Vec<_>>(), ["acceptance"]);
    }
}
