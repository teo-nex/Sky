// SPDX-License-Identifier: MPL-2.0
//! Validate a delivered workspace against the receipt produced by `code_verify`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use crate::contract::read_control_file;
use crate::json::{self, JsonValue};
use crate::native_fs::{FileSnapshot, Root};
use crate::sha256;

pub const MAX_FILE: u64 = 4 * 1024 * 1024;
pub const MAX_TOTAL: u64 = 32 * 1024 * 1024;
pub const MAX_FILES: usize = 2048;

pub struct Receipt {
    pub revision: String,
    pub files: BTreeMap<String, String>,
    directories: BTreeSet<String>,
    pub sha256: String,
}

fn field<'a>(object: &'a JsonValue, key: &str) -> Result<&'a str, String> {
    object.get(key).and_then(JsonValue::as_str).ok_or_else(|| format!("Invalid delivery field: {key}"))
}

pub fn load(state: &Path) -> Result<Receipt, String> {
    let text = read_control_file(&state.join("VERIFIED-CANDIDATE.json"))?;
    let value = json::parse_control(&text)?;
    let rows = value.get("files").and_then(JsonValue::as_object).ok_or("Missing receipt files")?;
    if rows.len() > MAX_FILES {
        return Err("Candidate file-count limit exceeded".into());
    }
    let mut files = BTreeMap::new();
    for (name, digest) in rows {
        files.insert(name.clone(), digest.as_str().ok_or("Invalid file digest")?.into());
    }
    let mut directories = BTreeSet::new();
    let dirs = value.get("directories").and_then(JsonValue::as_array).ok_or("Missing receipt directories")?;
    for dir in dirs {
        if !directories.insert(dir.as_str().ok_or("Invalid directory")?.to_owned()) {
            return Err("Duplicate candidate directory".into());
        }
    }
    Ok(Receipt {
        revision: field(&value, "revision")?.into(),
        sha256: sha256::hex(text.as_bytes()),
        files,
        directories,
    })
}

impl Receipt {
    /// Validate every entry but hold bytes only for destinations that may be applied.
    pub fn capture(&self, workspace: &Path, writable: &[String]) -> Result<BTreeMap<String, FileSnapshot>, String> {
        let root = Root::open(workspace)?;
        let mut remaining_files: BTreeSet<_> = self.files.keys().map(String::as_str).collect();
        let mut remaining_dirs: BTreeSet<_> = self.directories.iter().map(String::as_str).collect();
        let mut todo = vec![(String::new(), 0)];
        let mut captures = BTreeMap::new();
        let mut total = 0;
        while let Some((parent, depth)) = todo.pop() {
            if depth > 64 {
                return Err("Candidate nesting exceeds 64 levels".into());
            }
            let dir = if parent.is_empty() { workspace.to_owned() } else { workspace.join(&parent) };
            let _held = Root::open(&dir)?;
            for entry in fs::read_dir(&dir).map_err(|e| e.to_string())? {
                let entry = entry.map_err(|e| e.to_string())?;
                let leaf = entry.file_name().into_string().map_err(|_| "Non-Unicode candidate path")?;
                let name = if parent.is_empty() { leaf } else { format!("{parent}/{leaf}") };
                let kind = entry.file_type().map_err(|e| e.to_string())?;
                if kind.is_dir() && remaining_dirs.remove(name.as_str()) {
                    todo.push((name, depth + 1));
                    continue;
                }
                if !kind.is_file() || !remaining_files.remove(name.as_str()) {
                    return Err(format!("Unexpected candidate entry: {name}"));
                }
                let snap = root.read(&name, MAX_FILE as usize)?.ok_or("Candidate file disappeared")?;
                if self.files[&name] != snap.sha256 {
                    return Err(format!("Candidate differs from verified revision: {name}"));
                }
                total += snap.bytes.len() as u64;
                if total > MAX_TOTAL {
                    return Err("Candidate total-size limit exceeded".into());
                }
                if writable.contains(&name) {
                    captures.insert(name, snap);
                }
            }
            #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
            _held.verify_visible_root()?;
        }
        if !remaining_files.is_empty() || !remaining_dirs.is_empty() {
            return Err("Candidate files or directories are missing".into());
        }
        Ok(captures)
    }
}

/// A stored success is a pointer to mutable disk state, not proof that the
/// candidate still exists. Recheck it before returning a candidate to a client.
pub(crate) fn verify_delivery(install: &Path, result: &JsonValue) -> Result<(), String> {
    let run = Path::new(field(result, "artifacts")?);
    let runs = install.join("runs");
    if run.parent() != Some(runs.as_path()) || !run.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("run-")) {
        return Err("Invalid run reference".into());
    }
    let workspace = run.join("state/prepared/workspace");
    if Path::new(field(result, "candidate")?) != workspace {
        return Err("Invalid workspace reference".into());
    }
    let receipt = load(&run.join("state"))?;
    if receipt.sha256 != field(result, "candidate_receipt_sha256")?
        || receipt.revision != field(result, "candidate_revision")? {
        return Err("Candidate receipt changed".into());
    }
    receipt.capture(&workspace, &[])?;
    Ok(())
}
