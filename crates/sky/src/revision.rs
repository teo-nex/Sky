// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::path::Path;

#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::collections::HashMap;
#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::sync::{Mutex, OnceLock};

#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

use crate::contract::security_name_fold;
use crate::sealed::{validate_draft_filesystem, Draft};

/// Complete the core projection for the full-casefold sigma/compatibility
/// class while contract.rs remains owned by another change. This helper never
/// rewrites paths; it is used only for collision comparison.
fn revision_security_name_fold(name: &str) -> String {
    security_name_fold(name)
        .chars()
        .map(|ch| match ch {
            'µ' => 'μ',
            'ς' => 'σ',
            'ϐ' => 'β',
            'ϑ' => 'θ',
            'ϕ' => 'φ',
            'ϖ' => 'π',
            'ϰ' => 'κ',
            'ϱ' => 'ρ',
            'ϵ' => 'ε',
            other => other,
        })
        .collect()
}
use crate::sha256;

pub const MAX_SNAPSHOT_FILE_BYTES: u64 = 4_194_304; // 4 MiB
pub const MAX_SNAPSHOT_TOTAL_BYTES: u64 = 33_554_432; // 32 MiB
pub const MAX_RULE_FILE_BYTES: u64 = 22_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectRule {
    pub source: String,
    pub sha256: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub baseline: BTreeMap<String, Option<String>>,
    pub project_rules: Vec<ProjectRule>,
}

#[derive(Debug)]
struct SecureRootDescriptor {
    #[cfg(target_os = "windows")]
    root: crate::native_fs::Root,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    _file: File,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    dev: u64,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    ino: u64,
}

impl SecureRootDescriptor {
    fn open(project: &Path) -> Result<Self, String> {
        #[cfg(target_os = "windows")]
        { return Ok(Self { root: crate::native_fs::Root::open(project)? }); }
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            
            const O_DIRECTORY: i32 = if cfg!(target_os = "linux") { 0o200000 } else { 0x0010_0000 };
            const O_NONBLOCK: i32 = if cfg!(target_os = "linux") { 0o4000 } else { 4 };

            

            let file = secure_open(project, O_DIRECTORY | O_NONBLOCK).map_err(|e| {
                format!(
                    "cannot securely open project root directory '{}': {e}",
                    project.display()
                )
            })?;

            let meta = file.metadata().map_err(|e| {
                format!(
                    "cannot access project root directory metadata '{}': {e}",
                    project.display()
                )
            })?;

            if !meta.file_type().is_dir() {
                return Err(format!(
                    "project root '{}' is not a directory",
                    project.display()
                ));
            }

            let path_meta = fs::symlink_metadata(project).map_err(|e| {
                format!(
                    "cannot verify project root path identity '{}': {e}",
                    project.display()
                )
            })?;

            if !path_meta.file_type().is_dir() || path_meta.file_type().is_symlink() {
                return Err(format!(
                    "project root '{}' is a symlink or not a directory",
                    project.display()
                ));
            }

            if meta.dev() != path_meta.dev() || meta.ino() != path_meta.ino() {
                return Err(format!(
                    "project root '{}' descriptor and path identity mismatch",
                    project.display()
                ));
            }

            Ok(SecureRootDescriptor {
                _file: file,
                dev: meta.dev(),
                ino: meta.ino(),
            })
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        {
            let _ = project;
            Err("secure snapshot is only supported on macOS".to_string())
        }
    }

    fn verify_current(&self, project: &Path) -> Result<(), String> {
        #[cfg(target_os = "windows")]
        {
            self.root.verify_visible_root()?;
            let current=crate::native_fs::Root::open(project)?;
            if current.dev!=self.root.dev || current.inode!=self.root.inode{return Err("snapshot root drift".into());}
            return Ok(());
        }
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            let current = SecureRootDescriptor::open(project)?;
            if current.dev != self.dev || current.ino != self.ino {
                return Err(format!(
                    "project root '{}' identity changed during snapshot",
                    project.display()
                ));
            }
            Ok(())
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        {
            let _ = project;
            Err("secure snapshot is only supported on macOS".to_string())
        }
    }
}

#[derive(Debug, Clone)]
struct FileMetaInfo {
    dev: u64,
    ino: u64,
    size: u64,
    mtime_sec: i64,
    mtime_nsec: i64,
    ctime_sec: i64,
    ctime_nsec: i64,
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
impl FileMetaInfo {
    /// Capture identity and change-detection metadata. The caller guarantees the
    /// metadata comes from fstat on the open descriptor (or an equivalent
    /// same-inode source), so the captured tuple always describes the exact file
    /// the scanner holds open rather than a re-stat of a racing path.
    fn from_metadata(meta: &fs::Metadata) -> Self {
        FileMetaInfo {
            dev: meta.dev(),
            ino: meta.ino(),
            size: meta.len(),
            mtime_sec: meta.mtime(),
            mtime_nsec: meta.mtime_nsec(),
            ctime_sec: meta.ctime(),
            ctime_nsec: meta.ctime_nsec(),
        }
    }

    /// Full identity-and-state equality. If every field matches, the inode is the
    /// same object and no modification event can have happened in between: any
    /// write, truncate, chmod, chown, link or utimensat updates ctime, and ctime
    /// cannot be set backwards by userland.
    fn same_file_state(&self, other: &FileMetaInfo) -> bool {
        self.dev == other.dev
            && self.ino == other.ino
            && self.size == other.size
            && self.mtime_sec == other.mtime_sec
            && self.mtime_nsec == other.mtime_nsec
            && self.ctime_sec == other.ctime_sec
            && self.ctime_nsec == other.ctime_nsec
    }

    fn hash_cache_key(&self) -> HashCacheKey {
        (
            self.dev,
            self.ino,
            self.size,
            self.mtime_sec,
            self.mtime_nsec,
            self.ctime_sec,
            self.ctime_nsec,
        )
    }
}

/// Process-global content-hash cache key: (dev, ino, size, mtime sec+nsec,
/// ctime sec+nsec). The ctime nanoseconds are a mandatory part of the key:
/// mtime can be forged backwards by userland through utimensat, but ctime
/// cannot — every modification event sets ctime to the current time and no
/// userland API moves it backwards. A full key match therefore implies the
/// inode is the same object whose content is byte-identical to the cached read
/// (an attacker restoring identical content is harmless: same content hashes
/// the same). The residual risk is two modification events landing in the same
/// clock tick with identical nanosecond stamps, which is not attacker
/// controllable and is accepted by the scan-window design.
#[cfg(any(target_os = "macos", target_os = "linux"))]
type HashCacheKey = (u64, u64, u64, i64, i64, i64, i64);

#[cfg(any(target_os = "macos", target_os = "linux"))]
static CONTENT_HASH_CACHE: OnceLock<Mutex<HashMap<HashCacheKey, (String, u64)>>> = OnceLock::new();

/// Hard bound on cache entries; simple clear-on-overflow keeps memory bounded
/// without eviction-order complexity. 65536 entries is far beyond any single
/// revision working set.
#[cfg(any(target_os = "macos", target_os = "linux"))]
const CONTENT_HASH_CACHE_MAX_ENTRIES: usize = 65_536;

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn hash_cache_lookup(key: &HashCacheKey) -> Option<(String, u64)> {
    let cache = CONTENT_HASH_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let guard = cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    guard.get(key).cloned()
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn hash_cache_insert(key: &HashCacheKey, hash_hex: String, len: u64) {
    let cache = CONTENT_HASH_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if guard.len() >= CONTENT_HASH_CACHE_MAX_ENTRIES && !guard.contains_key(key) {
        guard.clear();
    }
    guard.insert(*key, (hash_hex, len));
}

/// Test-only log of every full content read, keyed by absolute path so parallel
/// tests can filter to their own tree. This is the primary evidence that the
/// metadata fast path skips redundant content reads.
#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
static CONTENT_READ_LOG: OnceLock<Mutex<Vec<String>>> = OnceLock::new();

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
fn log_content_read(path: &Path) {
    let log = CONTENT_READ_LOG.get_or_init(|| Mutex::new(Vec::new()));
    let mut guard = log
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    guard.push(path.to_string_lossy().to_string());
}

fn open_and_read_regular_file(
    _root: &SecureRootDescriptor,
    path: &Path,
    path_display: &str,
    max_bytes: u64,
) -> Result<(Vec<u8>, FileMetaInfo), String> {
    #[cfg(target_os = "windows")]
    {
        let value = _root.root.read(path_display, max_bytes as usize)?
            .ok_or("snapshot leaf absent")?;
        let size = value.bytes.len() as u64;
        return Ok((value.bytes, FileMetaInfo {
            dev: value.dev,
            ino: value.inode,
            size,
            mtime_sec: 0,
            mtime_nsec: 0,
            ctime_sec: 0,
            ctime_nsec: 0,
        }));
    }
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        let (file, info) = secure_open_stat_regular_file(path, path_display, max_bytes)?;
        return finish_verified_read(file, info, path, path_display, max_bytes);
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = (path, path_display, max_bytes);
        Err("secure file read is only supported on macOS".to_string())
    }
}

/// Open a regular file through the no-symlink secure open path and capture full
/// identity metadata from fstat on that same open descriptor. Enforces the
/// regular-file, single-link and per-file size invariants before the caller
/// decides whether content needs to be read at all, so the byte cap applies
/// even when a cache hit lets the scanner skip reading entirely.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn secure_open_stat_regular_file(
    path: &Path,
    path_display: &str,
    max_bytes: u64,
) -> Result<(File, FileMetaInfo), String> {
    const O_NONBLOCK: i32 = if cfg!(target_os = "linux") { 0o4000 } else { 4 };

    let file = secure_open(path, O_NONBLOCK)
        .map_err(|e| format!("cannot open file '{}': {e}", path_display))?;

    // std File::metadata() is fstat on the open descriptor on Unix: the captured
    // metadata describes the exact file the scanner holds open, never a re-stat
    // of a possibly swapped path.
    let meta = file
        .metadata()
        .map_err(|e| format!("cannot access metadata for '{}': {e}", path_display))?;

    if !meta.file_type().is_file() {
        return Err(format!(
            "file '{}' is not a regular file (symlinks, directories and devices are denied)",
            path_display
        ));
    }

    if meta.nlink() != 1 {
        return Err(format!(
            "file '{}' has link count {} (hard links denied)",
            path_display,
            meta.nlink()
        ));
    }

    if meta.len() > max_bytes {
        return Err(format!(
            "file '{}' exceeds maximum allowed size of {} bytes",
            path_display, max_bytes
        ));
    }

    Ok((file, FileMetaInfo::from_metadata(&meta)))
}

/// Pin the open-descriptor metadata against the visible path identity. The
/// no-follow secure open already guarantees the descriptor was reached without
/// symlink traversal; this comparison additionally detects the path having been
/// swapped to a different inode around the open.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn verify_path_identity(
    info: &FileMetaInfo,
    path: &Path,
    path_display: &str,
) -> Result<(), String> {
    let path_meta = fs::symlink_metadata(path)
        .map_err(|e| format!("cannot verify file path '{}': {e}", path_display))?;

    if !path_meta.file_type().is_file()
        || path_meta.nlink() != 1
        || path_meta.dev() != info.dev
        || path_meta.ino() != info.ino
        || path_meta.len() != info.size
        || path_meta.mtime() != info.mtime_sec
        || path_meta.mtime_nsec() != info.mtime_nsec
        || path_meta.ctime() != info.ctime_sec
        || path_meta.ctime_nsec() != info.ctime_nsec
    {
        return Err(format!(
            "file '{}' path identity changed",
            path_display
        ));
    }
    Ok(())
}

/// Read file content from an already open, already fstat-validated descriptor
/// and prove the file did not change during the read: metadata before and after
/// the read must be identical, the link count must stay 1, the byte count must
/// match the size, and the visible path identity must match the descriptor.
/// The returned FileMetaInfo is therefore a proven-stable description of the
/// exact bytes returned alongside it.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn finish_verified_read(
    mut file: File,
    info: FileMetaInfo,
    path: &Path,
    path_display: &str,
    max_bytes: u64,
) -> Result<(Vec<u8>, FileMetaInfo), String> {
    #[cfg(test)]
    log_content_read(path);

    let mut buf = Vec::new();
    file.by_ref()
        .take(max_bytes + 1)
        .read_to_end(&mut buf)
        .map_err(|e| format!("cannot read file '{}': {e}", path_display))?;

    if buf.len() > max_bytes as usize {
        return Err(format!(
            "file '{}' exceeds maximum allowed size of {} bytes",
            path_display, max_bytes
        ));
    }

    let meta_after = file
        .metadata()
        .map_err(|e| format!("cannot access metadata after read for '{}': {e}", path_display))?;

    let after = FileMetaInfo::from_metadata(&meta_after);

    if !info.same_file_state(&after)
        || meta_after.nlink() != 1
        || buf.len() as u64 != meta_after.len()
    {
        return Err(format!(
            "file '{}' metadata changed during read",
            path_display
        ));
    }

    verify_path_identity(&info, path, path_display)?;

    const O_NONBLOCK: i32 = if cfg!(target_os = "linux") { 0o4000 } else { 4 };
    let _ = secure_open(path, O_NONBLOCK)
        .map_err(|e| format!("cannot re-verify file path '{}': {e}", path_display))?;

    Ok((buf, info))
}

/// Baseline-file content read with the process-global hash cache. The size cap,
/// regular-file and link-count invariants are enforced from the open-descriptor
/// fstat before any cache decision, so oversized files error even on a hit.
/// On a hit the cached hash is provably the hash of the current content (see
/// HashCacheKey), and the fd-to-path identity is still pinned; on a miss the
/// read verification path is identical to the uncached secure read.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn read_baseline_file_content(
    _root: &SecureRootDescriptor,
    full_path: &Path,
    path_str: &str,
) -> Result<(String, u64, FileMetaInfo), String> {
    let (file, info) = secure_open_stat_regular_file(full_path, path_str, MAX_SNAPSHOT_FILE_BYTES)?;

    let key = info.hash_cache_key();
    if let Some((hash_hex, len)) = hash_cache_lookup(&key) {
        verify_path_identity(&info, full_path, path_str)?;
        return Ok((hash_hex, len, info));
    }

    let (bytes, info) = finish_verified_read(file, info, full_path, path_str, MAX_SNAPSHOT_FILE_BYTES)?;
    let len = bytes.len() as u64;
    let hash_hex = sha256::hex(&bytes);
    hash_cache_insert(&key, hash_hex.clone(), len);
    Ok((hash_hex, len, info))
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn read_baseline_file_content(
    root: &SecureRootDescriptor,
    full_path: &Path,
    path_str: &str,
) -> Result<(String, u64, FileMetaInfo), String> {
    let (bytes, info) = open_and_read_regular_file(root, full_path, path_str, MAX_SNAPSHOT_FILE_BYTES)?;
    let len = bytes.len() as u64;
    let hash_hex = sha256::hex(&bytes);
    Ok((hash_hex, len, info))
}

fn collect_snapshot_once(
    project: &Path,
    draft: &Draft,
    root: &SecureRootDescriptor,
) -> Result<
    (
        BTreeMap<String, Option<String>>,
        Vec<ProjectRule>,
        Vec<(String, Vec<u8>)>,
    ),
    String,
> {
    // 1. Check case aliases among all selected paths (union of inputs and write_scope)
    let mut selected_paths = HashSet::new();
    let mut case_check = HashSet::new();
    let mut inputs_set = HashSet::with_capacity(draft.inputs.len());
    for inp in &draft.inputs {
        let lower = revision_security_name_fold(inp);
        if !case_check.insert(lower) {
            return Err(format!(
                "case alias conflict detected for selected path '{}'",
                inp
            ));
        }
        inputs_set.insert(inp.as_str());
        selected_paths.insert(inp.clone());
    }
    for wr in &draft.write_scope {
        let lower = revision_security_name_fold(wr);
        if !selected_paths.contains(wr) {
            if !case_check.insert(lower) {
                return Err(format!(
                    "case alias conflict detected for selected write path '{}'",
                    wr
                ));
            }
            selected_paths.insert(wr.clone());
        }
    }

    let mut union_paths: Vec<String> = selected_paths.into_iter().collect();
    union_paths.sort();

    // 2. Read baseline files (parallelized on Unix for large repositories)
    let read_one = |path_str: &String| -> Result<(String, Option<(String, u64, FileMetaInfo)>), String> {
        let full_path = project.join(path_str);
        match fs::symlink_metadata(&full_path) {
            Ok(sym_meta) => {
                if sym_meta.file_type().is_symlink() {
                    return Err(format!("selected path '{}' is a symlink", path_str));
                }
                if !sym_meta.file_type().is_file() {
                    return Err(format!(
                        "selected path '{}' is not a regular file",
                        path_str
                    ));
                }

                let (bytes, meta_info) = open_and_read_regular_file(
                    root,
                    &full_path,
                    path_str,
                    MAX_SNAPSHOT_FILE_BYTES,
                )?;
                let len = bytes.len() as u64;
                let hash_hex = sha256::hex(&bytes);
                Ok((path_str.clone(), Some((hash_hex, len, meta_info))))
            }
            Err(e) => {
                if e.kind() == std::io::ErrorKind::NotFound {
                    if inputs_set.contains(path_str.as_str()) {
                        return Err(format!(
                            "input file '{}' is absent (inputs cannot be null)",
                            path_str
                        ));
                    }
                    Ok((path_str.clone(), None))
                } else {
                    Err(format!(
                        "error checking selected path '{}': {e}",
                        path_str
                    ))
                }
            }
        }
    };

    let mut scanned: Vec<(String, Option<(String, u64, FileMetaInfo)>)> =
        Vec::with_capacity(union_paths.len());

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    let use_parallel = union_paths.len() >= 16;
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let use_parallel = false;

    if use_parallel {
        let workers = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .clamp(1, 8);
        let chunk_size = union_paths.len().div_ceil(workers);
        let chunk_results: Result<Vec<Vec<(String, Option<(String, u64, FileMetaInfo)>)>>, String> =
            std::thread::scope(|scope| {
                let mut handles = Vec::new();
                for chunk in union_paths.chunks(chunk_size) {
                    let read_one = &read_one;
                    handles.push(scope.spawn(move || {
                        let mut out = Vec::with_capacity(chunk.len());
                        for path_str in chunk {
                            out.push(read_one(path_str)?);
                        }
                        Ok::<_, String>(out)
                    }));
                }
                let mut all = Vec::with_capacity(handles.len());
                let mut first_err: Option<String> = None;
                for handle in handles {
                    match handle.join() {
                        Ok(Ok(part)) => all.push(part),
                        Ok(Err(e)) => {
                            if first_err.is_none() {
                                first_err = Some(e);
                            }
                        }
                        Err(_) => {
                            if first_err.is_none() {
                                first_err = Some("snapshot worker panicked".to_string());
                            }
                        }
                    }
                }
                if let Some(e) = first_err {
                    Err(e)
                } else {
                    Ok(all)
                }
            });
        for part in chunk_results? {
            scanned.extend(part);
        }
    } else {
        for path_str in &union_paths {
            scanned.push(read_one(path_str)?);
        }
    }

    let mut baseline = BTreeMap::new();
    let mut seen_inodes: BTreeMap<(u64, u64), String> = BTreeMap::new();
    let mut total_selected_bytes: u64 = 0;

    for (path_str, entry) in scanned {
        match entry {
            Some((hash_hex, len, meta_info)) => {
                if let Some(other_path) = seen_inodes.get(&(meta_info.dev, meta_info.ino)) {
                    if other_path != &path_str {
                        return Err(format!(
                            "duplicate inode detected between '{}' and '{}' (hardlinks denied)",
                            other_path, path_str
                        ));
                    }
                } else {
                    seen_inodes.insert((meta_info.dev, meta_info.ino), path_str.clone());
                }

                total_selected_bytes = total_selected_bytes
                    .checked_add(len)
                    .ok_or_else(|| "total selected bytes overflow".to_string())?;
                if total_selected_bytes > MAX_SNAPSHOT_TOTAL_BYTES {
                    return Err(format!(
                        "total selected bytes {} exceeds maximum allowed {}",
                        total_selected_bytes, MAX_SNAPSHOT_TOTAL_BYTES
                    ));
                }

                baseline.insert(path_str, Some(hash_hex));
            }
            None => {
                baseline.insert(path_str, None);
            }
        }
    }

    // 3. Collect applicable rules
    // Rule ordering: exact root AGENTS.md first, then lexical nested ancestor AGENTS.md
    let mut applicable_rule_sources = Vec::new();
    let root_rule_rel = "AGENTS.md";
    let root_rule_path = project.join(root_rule_rel);
    match fs::symlink_metadata(&root_rule_path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err("root AGENTS.md is a symlink".to_string());
            }
            if !meta.file_type().is_file() {
                return Err("root AGENTS.md is not a regular file".to_string());
            }
            applicable_rule_sources.push(root_rule_rel.to_string());
        }
        Err(e) => {
            if e.kind() != std::io::ErrorKind::NotFound {
                return Err(format!("cannot access root AGENTS.md: {e}"));
            }
        }
    }

    let mut nested_sources = BTreeMap::new();
    for path_str in &union_paths {
        let segments: Vec<&str> = path_str.split('/').collect();
        if segments.len() > 1 {
            let mut prefix = String::new();
            for seg in &segments[..segments.len() - 1] {
                if !prefix.is_empty() {
                    prefix.push('/');
                }
                prefix.push_str(seg);
                let rule_rel = format!("{}/AGENTS.md", prefix);
                if !nested_sources.contains_key(&rule_rel) {
                    let full_rule_path = project.join(&rule_rel);
                    match fs::symlink_metadata(&full_rule_path) {
                        Ok(meta) => {
                            if meta.file_type().is_symlink() {
                                return Err(format!("rule file '{}' is a symlink", rule_rel));
                            }
                            if !meta.file_type().is_file() {
                                return Err(format!(
                                    "rule file '{}' is not a regular file",
                                    rule_rel
                                ));
                            }
                            nested_sources.insert(rule_rel, true);
                        }
                        Err(e) => {
                            if e.kind() != std::io::ErrorKind::NotFound {
                                return Err(format!("cannot access rule file '{}': {e}", rule_rel));
                            }
                        }
                    }
                }
            }
        }
    }

    let mut nested_keys: Vec<String> = nested_sources.into_keys().collect();
    nested_keys.sort();
    for k in nested_keys {
        applicable_rule_sources.push(k);
    }

    // Read and parse each rule file
    let mut project_rules = Vec::new();
    let mut rule_raw_bytes = Vec::new();

    for rule_rel in &applicable_rule_sources {
        let full_rule_path = project.join(rule_rel);
        let (bytes, meta_info) = open_and_read_regular_file(
            root,
            &full_rule_path,
            rule_rel,
            MAX_RULE_FILE_BYTES,
        )?;

        if let Some(other_path) = seen_inodes.get(&(meta_info.dev, meta_info.ino)) {
            if other_path != rule_rel {
                return Err(format!(
                    "duplicate inode detected between rule '{}' and baseline path '{}' (hardlinks denied)",
                    rule_rel, other_path
                ));
            }
        } else {
            seen_inodes.insert((meta_info.dev, meta_info.ino), rule_rel.clone());
        }

        let text = String::from_utf8(bytes.clone()).map_err(|e| {
            format!("rule file '{}' is not valid strict UTF-8: {e}", rule_rel)
        })?;
        let hash_hex = sha256::hex(&bytes);

        project_rules.push(ProjectRule {
            source: rule_rel.clone(),
            sha256: hash_hex,
            text,
        });
        rule_raw_bytes.push((rule_rel.clone(), bytes));
    }

    Ok((baseline, project_rules, rule_raw_bytes))
}

pub fn snapshot(project: &Path, draft: &Draft) -> Result<Snapshot, String> {
    // 1. Initial secure root identity check
    let root_desc = SecureRootDescriptor::open(project)?;

    // 2. First pass read (validates case aliases, file existence, sizes, caps, inodes, rules)
    let (baseline1, rules1, rule_bytes1) = collect_snapshot_once(project, draft, &root_desc)?;

    // 3. Validate draft filesystem via accepted helper
    validate_draft_filesystem(project, draft)?;

    // Verify root descriptor identity after pass 1
    root_desc.verify_current(project)?;

    // 4. Second pass rereading whole snapshot to prevent concurrent modification
    let (baseline2, rules2, rule_bytes2) = collect_snapshot_once(project, draft, &root_desc)?;

    // Verify root descriptor identity after pass 2
    root_desc.verify_current(project)?;

    // 5. Compare baseline and rules
    if baseline1 != baseline2 {
        return Err("baseline content changed during snapshot collection".to_string());
    }

    if rules1 != rules2 || rule_bytes1 != rule_bytes2 {
        return Err("project rules content changed during snapshot collection".to_string());
    }

    Ok(Snapshot {
        baseline: baseline1,
        project_rules: rules1,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sealed::{parse_draft, Draft};
    use std::fs;

    fn test_temp_dir() -> std::path::PathBuf {
        let path = std::env::temp_dir();
        #[cfg(windows)]
        return path;
        #[cfg(not(windows))]
        return path.canonicalize().unwrap();
    }

    fn create_test_draft(inputs: Vec<&str>, write: Vec<&str>) -> Draft {
        let draft_json = format!(
            r#"{{
                "schema_version": 2,
                "task_id": "test-task",
                "goal": "Test snapshot",
                "inputs": {:?},
                "scope": {{
                    "write": {:?}
                }},
                "checks": ["unit-test"],
                "commands": [],
                "context": {{
                    "summary": "Test summary"
                }},
                "requirements": [
                    {{
                        "text": "Must test snapshot",
                        "source": "user",
                        "checks": ["unit-test"]
                    }}
                ],
                "budgets": {{
                    "model_calls": 10,
                    "tool_calls": 20,
                    "seconds": 300,
                    "context_chars": 8000
                }}
            }}"#,
            inputs, write
        );
        parse_draft(&draft_json).expect("valid draft JSON")
    }

    #[test]
    fn test_snapshot_rule_ordering_and_readonly_agents() {
        let project = test_temp_dir().join(format!("sky_test_snap_{}", std::process::id()));
        let _ = fs::remove_dir_all(&project);
        fs::create_dir_all(project.join("b_sub")).unwrap();
        fs::create_dir_all(project.join("a_sub")).unwrap();

        fs::write(project.join("AGENTS.md"), b"root rule text").unwrap();
        fs::write(project.join("b_sub/AGENTS.md"), b"b rule text").unwrap();
        fs::write(project.join("a_sub/AGENTS.md"), b"a rule text").unwrap();
        fs::write(project.join("b_sub/file.txt"), b"b content").unwrap();
        fs::write(project.join("a_sub/file.txt"), b"a content").unwrap();

        let draft = create_test_draft(
            vec!["AGENTS.md", "b_sub/file.txt", "a_sub/file.txt"],
            vec!["b_sub/file.txt", "a_sub/file.txt", "absent_out.txt"],
        );

        let snap = snapshot(&project, &draft).expect("snapshot should succeed");

        assert!(snap.baseline.contains_key("AGENTS.md"));
        assert!(snap.baseline.contains_key("b_sub/file.txt"));
        assert!(snap.baseline.contains_key("a_sub/file.txt"));
        assert_eq!(snap.baseline.get("absent_out.txt"), Some(&None));

        assert_eq!(snap.project_rules.len(), 3);
        assert_eq!(snap.project_rules[0].source, "AGENTS.md");
        assert_eq!(snap.project_rules[0].text, "root rule text");
        assert_eq!(snap.project_rules[1].source, "a_sub/AGENTS.md");
        assert_eq!(snap.project_rules[1].text, "a rule text");
        assert_eq!(snap.project_rules[2].source, "b_sub/AGENTS.md");
        assert_eq!(snap.project_rules[2].text, "b rule text");

        let _ = fs::remove_dir_all(&project);
    }

    #[test]
    fn test_snapshot_case_alias_rejected() {
        let project = test_temp_dir().join(format!("sky_test_snap_case_{}", std::process::id()));
        let _ = fs::remove_dir_all(&project);
        fs::create_dir_all(&project).unwrap();

        fs::write(project.join("file.txt"), b"content").unwrap();

        let draft = create_test_draft(
            vec!["file.txt"],
            vec!["FILE.TXT"],
        );

        let res = snapshot(&project, &draft);
        assert!(res.is_err());
        assert!(res.unwrap_err().contains("case alias conflict detected"));

        let _ = fs::remove_dir_all(&project);
    }

    #[test]
    fn test_snapshot_unicode_security_name_fold_collision_and_allowed_unicode() {
        let project = test_temp_dir().join(format!("sky_test_snap_uni_{}", std::process::id()));
        let _ = fs::remove_dir_all(&project);
        fs::create_dir_all(&project).unwrap();

        fs::write(project.join("test_ſile.txt"), b"test").unwrap();
        // Collision between test_ſile.txt and test_sile.txt in selected paths
        let draft_collision = create_test_draft(
            vec!["test_ſile.txt"],
            vec!["test_sile.txt"],
        );
        let res_collision = snapshot(&project, &draft_collision);
        assert!(res_collision.is_err());
        assert!(res_collision.unwrap_err().contains("case alias conflict detected"));

        // Generic Unicode non-conflicting path succeeds
        fs::write(project.join("документ.txt"), b"doc").unwrap();
        let draft_valid = create_test_draft(
            vec!["test_ſile.txt", "документ.txt"],
            vec!["test_ſile.txt"],
        );
        let res_valid = snapshot(&project, &draft_valid);
        assert!(res_valid.is_ok());

        let _ = fs::remove_dir_all(&project);
    }
}
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn secure_open(path: &Path, flags: i32) -> std::io::Result<std::fs::File> {
    #[cfg(target_os = "linux")] { crate::linux_posix::open_nofollow(path, flags) }
    #[cfg(target_os = "macos")] { OpenOptions::new().read(true).custom_flags(0x2000_0000 | flags).open(path) }
}
