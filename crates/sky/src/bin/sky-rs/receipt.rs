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

use sky::json::JsonValue;
use sky::native_fs::{FileSnapshot, Root};

use super::selection::{Selection, MAX_FILE, MAX_FILES, MAX_TOTAL};
use super::util::{n, obj, s, save_json, strings};

pub struct Receipt {
    pub revision: String,
    pub files: BTreeMap<String, String>,
    pub directories: BTreeSet<String>,
    pub sha256: String,
}

pub struct ApplyReport {
    pub changed: u64,
}

enum Written {
    Created { name: String, sha: String },
    Replaced { name: String, sha: String, original: FileSnapshot },
}

impl Written {
    fn name(&self) -> String {
        match self {
            Self::Created { name, .. } | Self::Replaced { name, .. } => name.clone(),
        }
    }
}

pub fn load(state: &Path) -> Result<Receipt, String> {
    let path = state.join("VERIFIED-CANDIDATE.json");
    let meta = fs::symlink_metadata(&path).map_err(|_| "Verified candidate receipt missing".to_string())?;
    if !meta.is_file() || meta.len() > 1_048_576 {
        return Err("Invalid candidate receipt".into());
    }
    let bytes = fs::read(&path).map_err(|e| format!("cannot read candidate receipt: {e}"))?;
    let sha256 = sky::sha256::hex(&bytes);
    let value = sky::json::parse_control(
        std::str::from_utf8(&bytes).map_err(|_| "Invalid candidate receipt")?,
    )
    .map_err(|_| "Invalid candidate receipt")?;
    let revision = value
        .get("revision")
        .and_then(JsonValue::as_str)
        .ok_or("Invalid candidate receipt revision")?
        .to_string();
    let files_obj = value
        .get("files")
        .and_then(JsonValue::as_object)
        .ok_or("Invalid candidate receipt files")?;
    let mut files = BTreeMap::new();
    for (name, hash) in files_obj {
        files.insert(
            name.clone(),
            hash.as_str().ok_or("Invalid candidate receipt file digest")?.to_string(),
        );
    }
    let directories = value
        .get("directories")
        .and_then(JsonValue::as_array)
        .ok_or("Invalid candidate receipt directories")?
        .iter()
        .map(|v| v.as_str().map(str::to_string).ok_or("Invalid candidate directory"))
        .collect::<Result<BTreeSet<_>, _>>()?;
    Ok(Receipt { revision, files, directories, sha256 })
}

/// Walks the candidate and returns snapshots for the writable paths only.
pub fn validate_candidate(
    candidate: &Path,
    receipt: &Receipt,
    selection: &Selection,
    writable: &[String],
    creates: &[String],
) -> Result<BTreeMap<String, FileSnapshot>, String> {
    let root = Root::open(candidate)?;
    let mut seen_files = BTreeSet::new();
    let mut seen_dirs = BTreeSet::new();
    let mut total: u64 = 0;
    let mut writable_snaps = BTreeMap::new();
    walk(
        candidate,
        "",
        0,
        &root,
        receipt,
        selection,
        writable,
        &mut seen_files,
        &mut seen_dirs,
        &mut total,
        &mut writable_snaps,
    )?;
    if seen_files.len() > MAX_FILES {
        return Err("Candidate file-count limit exceeded".into());
    }
    if seen_files != receipt.files.keys().cloned().collect() {
        return Err("Candidate files or directories are missing".into());
    }
    if seen_dirs != receipt.directories {
        return Err("Candidate directories differ from verified revision".into());
    }
    for name in creates {
        if !writable_snaps.contains_key(name) {
            return Err(format!("Candidate is missing created file: {name}"));
        }
    }
    Ok(writable_snaps)
}

#[allow(clippy::too_many_arguments)]
fn walk(
    project: &Path,
    relative: &str,
    depth: usize,
    root: &Root,
    receipt: &Receipt,
    selection: &Selection,
    writable: &[String],
    seen_files: &mut BTreeSet<String>,
    seen_dirs: &mut BTreeSet<String>,
    total: &mut u64,
    writable_snaps: &mut BTreeMap<String, FileSnapshot>,
) -> Result<(), String> {
    if depth > 64 {
        return Err("Candidate nesting exceeds 64 levels".into());
    }
    let dir = if relative.is_empty() { project.to_path_buf() } else { project.join(relative) };
    let mut entries = Vec::new();
    for entry in fs::read_dir(&dir).map_err(|e| format!("cannot list candidate: {e}"))? {
        let entry = entry.map_err(|e| format!("cannot list candidate: {e}"))?;
        entries.push(entry.file_name());
    }
    entries.sort();
    for name in entries {
        let name = name
            .into_string()
            .map_err(|_| "Candidate contains a non-UTF-8 path".to_string())?;
        let child_rel = if relative.is_empty() { name.clone() } else { format!("{relative}/{name}") };
        let meta = fs::symlink_metadata(dir.join(&name))
            .map_err(|e| format!("cannot inspect candidate '{child_rel}': {e}"))?;
        if meta.file_type().is_symlink() {
            return Err(format!("Candidate contains a symlink: {child_rel}"));
        }
        if meta.is_dir() {
            if !receipt.directories.contains(&child_rel) {
                return Err(format!("Candidate contains an unverified directory: {child_rel}"));
            }
            seen_dirs.insert(child_rel.clone());
            walk(
                project, &child_rel, depth + 1, root, receipt, selection, writable,
                seen_files, seen_dirs, total, writable_snaps,
            )?;
        } else if meta.is_file() {
            if !seen_files.insert(child_rel.clone()) {
                return Err(format!("Candidate duplicate path: {child_rel}"));
            }
            let expected = receipt
                .files
                .get(&child_rel)
                .ok_or_else(|| format!("Candidate file is not in the verified receipt: {child_rel}"))?;
            let snapshot = root
                .read(&child_rel, MAX_FILE as usize)?
                .ok_or_else(|| format!("Candidate file disappeared: {child_rel}"))?;
            if &snapshot.sha256 != expected {
                return Err(format!("Candidate differs from verified revision: {child_rel}"));
            }
            *total = total.saturating_add(snapshot.bytes.len() as u64);
            if *total > MAX_TOTAL {
                return Err("Candidate total-size limit exceeded".into());
            }
            if let Some(baseline) = selection.files.get(&child_rel) {
                if !writable.contains(&child_rel) && snapshot.sha256 != baseline.sha256 {
                    return Err(format!("Candidate changed a read-only input: {child_rel}"));
                }
            }
            if writable.contains(&child_rel) {
                writable_snaps.insert(child_rel, snapshot);
            }
        } else {
            return Err(format!("Candidate contains a non-regular file: {child_rel}"));
        }
    }
    Ok(())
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
) -> Result<ApplyReport, String> {
    let root = Root::open(project)?;
    save_json(
        &run.join("APPLY-PLAN.json"),
        &plan_document(project, creates, selection, writable, receipt),
    )?;

    // Preflight every destination before the first write.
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
        } else {
            let before = selection
                .files
                .get(name)
                .ok_or_else(|| format!("Writable path missing from snapshot: {name}"))?;
            let current = root
                .read(name, MAX_FILE as usize)?
                .ok_or_else(|| format!("Source project changed during apply preparation: {name}"))?;
            if current.sha256 != before.sha256 {
                return Err(format!("Source project changed during apply preparation: {name}"));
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
                let original = selection.files[name].clone();
                if candidate.sha256 == original.sha256 {
                    continue;
                }
                root.replace(name, &original.sha256, &candidate.bytes)?;
                written.push(Written::Replaced {
                    name: name.clone(),
                    sha: candidate.sha256.clone(),
                    original,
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
        Ok(())
    })();

    if let Err(error) = result {
        for item in written.iter().rev() {
            let rollback = match item {
                Written::Created { name, sha } => root.remove(name, sha),
                Written::Replaced { name, sha, original } => {
                    root.replace(name, sha, &original.bytes).map(|_| ())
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

    let names: Vec<String> = written.iter().map(Written::name).collect();
    save_json(
        &run.join("APPLY-STATUS.json"),
        &obj(vec![("status", s("applied")), ("written", strings(&names))]),
    )?;
    let changed = writable
        .iter()
        .filter(|name| {
            selection.files.get(*name).map(|v| &v.sha256)
                != receipt.files.get(*name)
        })
        .count() as u64;
    Ok(ApplyReport { changed })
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
