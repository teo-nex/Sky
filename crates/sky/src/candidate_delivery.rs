// SPDX-License-Identifier: MPL-2.0
//! Validate a delivered workspace against the receipt produced by `code_verify`.

use std::collections::{BTreeMap, BTreeSet};
#[cfg(not(unix))]
use std::fs;
use std::path::Path;

#[cfg(unix)]
use rustix::fd::OwnedFd;
#[cfg(unix)]
use rustix::fs::{AtFlags, Dir, FileType, Mode, OFlags};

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

struct ScanState<'a> {
    receipt: &'a Receipt,
    remaining_files: BTreeSet<&'a str>,
    remaining_dirs: BTreeSet<&'a str>,
    scanned: BTreeMap<String, FileSnapshot>,
    dirs_seen: BTreeSet<String>,
    total: u64,
}

impl<'a> ScanState<'a> {
    fn new(receipt: &'a Receipt) -> Self {
        Self {
            receipt,
            remaining_files: receipt.files.keys().map(String::as_str).collect(),
            remaining_dirs: receipt.directories.iter().map(String::as_str).collect(),
            scanned: BTreeMap::new(),
            dirs_seen: BTreeSet::new(),
            total: 0,
        }
    }

    fn directory(&mut self, name: &str) -> Result<(), String> {
        if !self.remaining_dirs.remove(name) {
            return Err(format!("Unexpected candidate entry: {name}"));
        }
        self.dirs_seen.insert(name.to_owned());
        Ok(())
    }

    fn admit_file(&mut self, name: &str) -> Result<(), String> {
        if !self.remaining_files.remove(name) {
            return Err(format!("Unexpected candidate entry: {name}"));
        }
        Ok(())
    }

    fn record_file(&mut self, name: String, snap: FileSnapshot) -> Result<(), String> {
        if self.receipt.files.get(&name) != Some(&snap.sha256) {
            return Err(format!("Candidate differs from verified revision: {name}"));
        }
        self.total = self
            .total
            .checked_add(snap.bytes.len() as u64)
            .ok_or("Candidate total size overflow")?;
        if self.total > MAX_TOTAL {
            return Err("Candidate total-size limit exceeded".into());
        }
        self.scanned.insert(name, snap);
        Ok(())
    }

    fn finish(mut self, root: &Root, writable: &[String]) -> Result<BTreeMap<String, FileSnapshot>, String> {
        if !self.remaining_files.is_empty() || !self.remaining_dirs.is_empty() {
            return Err("Candidate files or directories are missing".into());
        }
        // The receipt format is hash-only because that is what beta/sky.py
        // consumes. Compensate at the delivery boundary by proving that the
        // complete snapshots, including mode and inode identity, remained
        // stable while the exact tree was validated.
        let entries: Vec<(&String, &FileSnapshot)> = self.scanned.iter().collect();
        if entries.len() < 16 {
            for (name, held) in entries {
                let repeat = root.read(name, MAX_FILE as usize)?;
                if repeat.as_ref() != Some(held) {
                    return Err(format!("Candidate changed during delivery validation: {name}"));
                }
            }
        } else {
            let workers = std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4)
                .clamp(1, 8);
            std::thread::scope(|scope| {
                let mut handles = Vec::new();
                for chunk in entries.chunks(entries.len().div_ceil(workers)) {
                    handles.push(scope.spawn(move || {
                        for (name, held) in chunk {
                            let repeat = root.read(name, MAX_FILE as usize)?;
                            if repeat.as_ref() != Some(*held) {
                                return Err(format!("Candidate changed during delivery validation: {name}"));
                            }
                        }
                        Ok::<(), String>(())
                    }));
                }
                let mut first_err: Option<String> = None;
                for handle in handles {
                    match handle.join() {
                        Ok(Ok(())) => {}
                        Ok(Err(e)) => {
                            if first_err.is_none() {
                                first_err = Some(e);
                            }
                        }
                        Err(_) => {
                            if first_err.is_none() {
                                first_err = Some("candidate validation worker panicked".to_string());
                            }
                        }
                    }
                }
                first_err.map_or(Ok(()), Err)
            })?;
        }

        // BUG 4 fix: the per-file re-reads above only re-prove files the first
        // scan already saw. They cannot see a file added mid-scan into a directory
        // that was enumerated before the addition. Perform a complete second
        // enumeration of the namespace and require it to match the first pass
        // exactly — every name, entry type, and per-file metadata proof (content
        // hash, mode, dev/inode). Any difference fails closed.
        //
        // Residual: the two enumerations are still not atomic with the live tree.
        // An entry created and removed entirely within the gap between the two
        // passes, or after the second pass enumerates its parent, remains
        // invisible. That window is irreducible without freezing the workspace.
        let mut rescan = ScanState::new(self.receipt);
        scan_candidate_tree(root, &mut rescan)?;
        if !rescan.remaining_files.is_empty() || !rescan.remaining_dirs.is_empty() {
            return Err("Candidate files or directories changed during delivery validation".into());
        }
        if rescan.dirs_seen != self.dirs_seen {
            return Err("Candidate directory namespace changed during delivery validation".into());
        }
        if rescan.scanned != self.scanned {
            return Err("Candidate file namespace or metadata changed during delivery validation".into());
        }
        self.scanned.retain(|name, _| writable.iter().any(|path| path == name));
        Ok(self.scanned)
    }
}

#[cfg(unix)]
struct PinnedDirectory {
    relative: String,
    depth: usize,
    fd: OwnedFd,
    dir: Dir,
}

#[cfg(unix)]
enum PinnedEntry {
    End,
    Entry {
        name: String,
        kind: FileType,
        child_fd: Option<OwnedFd>,
        child_depth: usize,
    },
}

#[cfg(unix)]
impl PinnedDirectory {
    const OPEN_FLAGS: OFlags = OFlags::RDONLY
        .union(OFlags::DIRECTORY)
        .union(OFlags::NOFOLLOW)
        .union(OFlags::CLOEXEC);

    fn root(root: &Root) -> Result<Self, String> {
        let fd = rustix::fs::openat(&root.fd, c".", Self::OPEN_FLAGS, Mode::empty())
            .map_err(|e| format!("cannot pin candidate root: {e}"))?;
        Self::with_fd(fd, String::new(), 0)
    }

    fn with_fd(fd: OwnedFd, relative: String, depth: usize) -> Result<Self, String> {
        let dir = Dir::read_from(&fd).map_err(|e| format!("cannot enumerate pinned candidate directory: {e}"))?;
        Ok(Self { relative, depth, fd, dir })
    }

    fn next_entry(&mut self) -> Result<PinnedEntry, String> {
        loop {
            let Some(row) = self.dir.next() else {
                return Ok(PinnedEntry::End);
            };
            let row = row.map_err(|e| format!("cannot enumerate pinned candidate directory: {e}"))?;
            let leaf_c = row.file_name().to_owned();
            if leaf_c.to_bytes() == b"." || leaf_c.to_bytes() == b".." {
                continue;
            }
            let leaf = std::str::from_utf8(leaf_c.to_bytes())
                .map_err(|_| "Non-Unicode candidate path")?;
            let name = if self.relative.is_empty() {
                leaf.to_owned()
            } else {
                format!("{}/{leaf}", self.relative)
            };
            let stat = rustix::fs::statat(&self.fd, &leaf_c, AtFlags::SYMLINK_NOFOLLOW)
                .map_err(|e| format!("cannot inspect candidate entry '{name}': {e}"))?;
            let kind = FileType::from_raw_mode(stat.st_mode);
            let child_depth = self.depth + 1;
            if child_depth > 64 {
                return Err("Candidate nesting exceeds 64 levels".into());
            }
            let child_fd = if kind == FileType::Directory {
                Some(
                    rustix::fs::openat(&self.fd, &leaf_c, Self::OPEN_FLAGS, Mode::empty())
                        .map_err(|e| format!("cannot pin candidate directory '{name}': {e}"))?,
                )
            } else {
                None
            };
            return Ok(PinnedEntry::Entry { name, kind, child_fd, child_depth });
        }
    }
}

fn read_candidate_files(
    root: &Root,
    state: &mut ScanState,
    file_names: Vec<String>,
) -> Result<(), String> {
    if file_names.len() < 16 {
        for name in file_names {
            let snap = root
                .read(&name, MAX_FILE as usize)?
                .ok_or("Candidate file disappeared")?;
            state.record_file(name, snap)?;
        }
        return Ok(());
    }
    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .clamp(1, 8);
    let results: Vec<(String, FileSnapshot)> = std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for chunk in file_names.chunks(file_names.len().div_ceil(workers)) {
            handles.push(scope.spawn(move || {
                let mut out = Vec::with_capacity(chunk.len());
                for name in chunk {
                    let snap = root
                        .read(name, MAX_FILE as usize)?
                        .ok_or_else(|| "Candidate file disappeared".to_string())?;
                    out.push((name.clone(), snap));
                }
                Ok::<Vec<(String, FileSnapshot)>, String>(out)
            }));
        }
        let mut collected = Vec::with_capacity(file_names.len());
        let mut first_err: Option<String> = None;
        for handle in handles {
            match handle.join() {
                Ok(Ok(batch)) => {
                    if first_err.is_none() {
                        collected.extend(batch);
                    }
                }
                Ok(Err(e)) => {
                    if first_err.is_none() {
                        first_err = Some(e);
                    }
                }
                Err(_) => {
                    if first_err.is_none() {
                        first_err = Some("candidate scan worker panicked".to_string());
                    }
                }
            }
        }
        match first_err {
            Some(err) => Err(err),
            None => Ok(collected),
        }
    })?;
    for (name, snap) in results {
        state.record_file(name, snap)?;
    }
    Ok(())
}

#[cfg(unix)]
fn scan_candidate_tree(root: &Root, state: &mut ScanState) -> Result<(), String> {
    let mut stack = vec![PinnedDirectory::root(root)?];
    let mut file_names = Vec::new();
    while !stack.is_empty() {
        let step = {
            let frame = stack.last_mut().expect("non-empty scan stack");
            frame.next_entry()?
        };
        match step {
            PinnedEntry::End => {
                stack.pop();
            }
            PinnedEntry::Entry { name, kind, child_fd, child_depth } => match kind {
                FileType::Directory => {
                    state.directory(&name)?;
                    let fd = child_fd.ok_or("pinned candidate directory missing descriptor")?;
                    stack.push(PinnedDirectory::with_fd(fd, name, child_depth)?);
                }
                FileType::RegularFile => {
                    state.admit_file(&name)?;
                    file_names.push(name);
                }
                _ => return Err(format!("Unexpected candidate entry: {name}")),
            },
        }
    }
    read_candidate_files(root, state, file_names)?;
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    root.verify_visible_root()?;
    Ok(())
}

#[cfg(not(unix))]
fn scan_candidate_tree(root: &Root, state: &mut ScanState) -> Result<(), String> {
    let workspace = root.path.clone();
    let mut todo = vec![(String::new(), 0usize)];
    let mut file_names = Vec::new();
    while let Some((parent, depth)) = todo.pop() {
        if depth > 64 {
            return Err("Candidate nesting exceeds 64 levels".into());
        }
        let dir = if parent.is_empty() { workspace.clone() } else { workspace.join(&parent) };
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        let held = Root::open(&dir)?;
        for entry in fs::read_dir(&dir).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let leaf = entry.file_name().into_string().map_err(|_| "Non-Unicode candidate path")?;
            let name = if parent.is_empty() { leaf } else { format!("{parent}/{leaf}") };
            let kind = entry.file_type().map_err(|e| e.to_string())?;
            if kind.is_dir() {
                state.directory(&name)?;
                todo.push((name, depth + 1));
            } else if kind.is_file() {
                state.admit_file(&name)?;
                file_names.push(name);
            } else {
                return Err(format!("Unexpected candidate entry: {name}"));
            }
        }
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        held.verify_visible_root()?;
    }
    read_candidate_files(root, state, file_names)?;
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    root.verify_visible_root()?;
    Ok(())
}

impl Receipt {
    /// Validate every entry but hold bytes only for destinations that may be applied.
    pub fn capture(&self, workspace: &Path, writable: &[String]) -> Result<BTreeMap<String, FileSnapshot>, String> {
        let root = Root::open(workspace)?;
        let mut state = ScanState::new(self);
        scan_candidate_tree(&root, &mut state)?;
        state.finish(&root, writable)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn capture_accepts_exact_pinned_tree_and_rejects_unexpected_entries() {
        let id = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("sky-candidate-delivery-{}-{id}", std::process::id()));
        let workspace = base.join("workspace");
        std::fs::create_dir_all(workspace.join("sub")).unwrap();
        std::fs::write(workspace.join("sub/ok.txt"), b"ok").unwrap();
        let hash = sha256::hex(b"ok");
        let make_receipt = || Receipt {
            revision: "r".into(),
            files: BTreeMap::from([("sub/ok.txt".to_string(), hash.clone())]),
            directories: BTreeSet::from(["sub".to_string()]),
            sha256: "0".repeat(64),
        };
        let captured = make_receipt()
            .capture(&workspace, &["sub/ok.txt".to_string()])
            .unwrap();
        assert_eq!(captured["sub/ok.txt"].bytes, b"ok");

        std::fs::write(workspace.join("sub/extra.txt"), b"extra").unwrap();
        let error = make_receipt()
            .capture(&workspace, &["sub/ok.txt".to_string()])
            .unwrap_err();
        assert!(error.contains("Unexpected candidate entry"), "{error}");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn delivery_moves_verified_writable_bytes_from_the_first_scan() {
        let id = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("sky-delivery-capture-{}-{id}", std::process::id()));
        std::fs::create_dir(&base).unwrap();
        std::fs::write(base.join("read.txt"), b"read").unwrap();
        std::fs::write(base.join("write.txt"), b"write").unwrap();
        let receipt = Receipt {
            revision: "r".into(),
            files: BTreeMap::from([
                ("read.txt".into(), sha256::hex(b"read")),
                ("write.txt".into(), sha256::hex(b"write")),
            ]),
            directories: BTreeSet::new(),
            sha256: "0".repeat(64),
        };
        let root = Root::open(&base).unwrap();
        let mut state = ScanState::new(&receipt);
        scan_candidate_tree(&root, &mut state).unwrap();
        let writable_bytes = state.scanned["write.txt"].bytes.as_ptr();

        let captured = state.finish(&root, &["write.txt".into()]).unwrap();
        assert_eq!(captured.len(), 1);
        assert_eq!(captured["write.txt"].bytes, b"write");
        assert_eq!(captured["write.txt"].bytes.as_ptr(), writable_bytes);
        std::fs::remove_dir_all(&base).unwrap();
    }

    // BUG 4 regression: a file created after a directory was enumerated but while
    // the rest of the tree is still being scanned must not be silently adopted.
    // The second full enumeration in `finish` re-scans the tree and detects the
    // addition. A moderately large tree keeps the scan window wide enough that the
    // concurrent write lands inside it deterministically enough for a regression
    // guard; the fail-closed property (the addition is rejected) is what is asserted.
    #[cfg(unix)]
    #[test]
    fn capture_rejects_file_added_mid_scan() {
        let base = std::env::temp_dir().join(format!(
            "sky-candidate-scanrace-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let workspace = base.join("workspace");
        // Build a tree large enough that one scan pass takes measurable time.
        let mut files = BTreeMap::new();
        let mut directories = BTreeSet::new();
        let mut writable = Vec::new();
        let body = vec![b'x'; 512];
        let body_hash = sha256::hex(&body);
        for d in 0..40 {
            let dir = format!("d{d:02}");
            directories.insert(dir.clone());
            std::fs::create_dir_all(workspace.join(&dir)).unwrap();
            for f in 0..20 {
                let rel = format!("{dir}/f{f:02}.bin");
                std::fs::write(workspace.join(&rel), &body).unwrap();
                files.insert(rel.clone(), body_hash.clone());
                writable.push(rel);
            }
        }
        let receipt = Receipt {
            revision: "r".into(),
            files,
            directories,
            sha256: "0".repeat(64),
        };

        // Concurrently add a brand-new file while capture scans; it persists, so
        // even if the first enumeration already passed its directory the second
        // enumeration must observe it and fail closed.
        let plant_dir = workspace.join("d00");
        let planter = std::thread::spawn(move || {
            std::fs::write(plant_dir.join("zz-injected.bin"), b"injected").unwrap();
        });

        let result = receipt.capture(&workspace, &writable);
        planter.join().unwrap();

        assert!(
            result.is_err(),
            "a file injected during the scan must not be adopted into the capture"
        );
        let _ = std::fs::remove_dir_all(&base);
    }
}
