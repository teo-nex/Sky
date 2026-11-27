// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use std::collections::BTreeMap;
use std::path::Path;
#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::os::unix::fs::MetadataExt;
#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::time::{SystemTime, UNIX_EPOCH};

use crate::envelope::{validate, Validated};
use crate::json::{stringify, JsonValue};
use crate::native_fs::{FileSnapshot, Root};
use crate::private_state;
use crate::revision::snapshot;
use crate::sealed::Policy;
use crate::sha256;

pub const MAX_CAPTURE_PER_FILE: usize = 4_194_304; // 4 MiB
pub const MAX_CAPTURE_TOTAL: usize = 33_554_432;   // 32 MiB

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[derive(Debug, Clone, PartialEq, Eq)]
struct VerifiedStat {
    dev: u64,
    ino: u64,
    len: u64,
    mtime: i64,
    mtime_nsec: i64,
    ctime: i64,
    ctime_nsec: i64,
    mode: u32,
    verified_at_sec: i64,
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn current_unix_sec() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn verified_stat_from_meta(meta: &std::fs::Metadata, verified_at_sec: i64) -> Option<VerifiedStat> {
    if !meta.file_type().is_file() || meta.file_type().is_symlink() || meta.nlink() != 1 {
        return None;
    }
    Some(VerifiedStat {
        dev: meta.dev(),
        ino: meta.ino(),
        len: meta.len(),
        mtime: meta.mtime(),
        mtime_nsec: meta.mtime_nsec(),
        ctime: meta.ctime(),
        ctime_nsec: meta.ctime_nsec(),
        mode: meta.mode(),
        verified_at_sec,
    })
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn meta_matches_racy_clean(meta: &std::fs::Metadata, cached: &VerifiedStat) -> bool {
    meta.file_type().is_file()
        && !meta.file_type().is_symlink()
        && meta.nlink() == 1
        && meta.dev() == cached.dev
        && meta.ino() == cached.ino
        && meta.len() == cached.len
        && meta.mtime() == cached.mtime
        && meta.mtime_nsec() == cached.mtime_nsec
        && meta.ctime() == cached.ctime
        && meta.ctime_nsec() == cached.ctime_nsec
        && meta.mode() == cached.mode
        && meta.ctime() < cached.verified_at_sec.saturating_sub(1)
        && meta.mtime() < cached.verified_at_sec.saturating_sub(1)
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn collect_unique_ancestors(paths: &[String]) -> Vec<String> {
    let mut dirs = std::collections::BTreeSet::new();
    for path in paths {
        let mut rest = path.as_str();
        while let Some((parent, _)) = rest.rsplit_once('/') {
            if !dirs.insert(parent.to_string()) {
                break;
            }
            rest = parent;
        }
    }
    dirs.into_iter().collect()
}

#[derive(Debug)]
pub struct State {
    pub(crate) source: Root,
    pub(crate) private: Root,
    pub(crate) validated: Validated,
    pub(crate) selected: Vec<String>,
    pub(crate) originals: BTreeMap<String, Option<FileSnapshot>>,
    pub(crate) hashes: BTreeMap<String, Option<String>>,
    pub(crate) revision: String,
    pub(crate) poisoned: bool,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    stat_cache: BTreeMap<String, Option<VerifiedStat>>,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    rule_stat_cache: BTreeMap<String, VerifiedStat>,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    cached_ancestors: Vec<String>,
}

impl State {
    pub fn open(
        project: &Path,
        sealed: &str,
        policy: &Policy,
        private: &Path,
    ) -> Result<State, String> {
        // 1. Open validates the sealed envelope and exact operator policy BEFORE creating private state.
        let validated = validate(project, sealed, policy)?;
        Self::open_validated(validated, project, private)
    }

    pub(crate) fn open_validated(
        validated: Validated,
        project: &Path,
        private: &Path,
    ) -> Result<State, String> {
        // 2. Open held source Root and verify it.
        let source = Root::open(project)?;
        source.verify_visible_root()?;

        // 3. Capture selected union of draft.inputs and draft.write_scope.
        let mut selected_set = std::collections::BTreeSet::new();
        for inp in &validated.draft.inputs {
            selected_set.insert(inp.clone());
        }
        for ws in &validated.draft.write_scope {
            selected_set.insert(ws.clone());
        }
        let selected_paths: Vec<String> = selected_set.into_iter().collect();

        // Root.read(path, MAX_CAPTURE_PER_FILE): each present raw snapshot must exactly match sealed baseline SHA,
        // absent outputs remain None; total original bytes <= MAX_CAPTURE_TOTAL.
        let mut captured: Vec<(String, Option<FileSnapshot>)> = Vec::with_capacity(selected_paths.len());
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        let use_parallel = selected_paths.len() >= 16;
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        let use_parallel = false;

        if use_parallel {
            let workers = std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4)
                .clamp(1, 8);
            let chunk_size = selected_paths.len().div_ceil(workers);
            let src = &source;
            let parts: Result<Vec<Vec<(String, Option<FileSnapshot>)>>, String> =
                std::thread::scope(|scope| {
                    let mut handles = Vec::new();
                    for chunk in selected_paths.chunks(chunk_size) {
                        handles.push(scope.spawn(move || {
                            let mut out = Vec::with_capacity(chunk.len());
                            for path in chunk {
                                let snap_opt = src.read(path, MAX_CAPTURE_PER_FILE)?;
                                out.push((path.clone(), snap_opt));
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
                                    first_err = Some("state capture worker panicked".to_string());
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
            for part in parts? {
                captured.extend(part);
            }
        } else {
            for path in &selected_paths {
                let snap_opt = source.read(path, MAX_CAPTURE_PER_FILE)?;
                captured.push((path.clone(), snap_opt));
            }
        }

        let mut originals = BTreeMap::new();
        let mut hashes = BTreeMap::new();
        let mut total_bytes: usize = 0;

        for (path, snap_opt) in captured {
            let expected_baseline = validated.snapshot.baseline.get(&path);

            match &snap_opt {
                Some(snap) => {
                    total_bytes = total_bytes.checked_add(snap.bytes.len()).ok_or_else(|| {
                        "total original bytes exceeded usize limit".to_string()
                    })?;
                    if total_bytes > MAX_CAPTURE_TOTAL {
                        return Err(format!(
                            "total original bytes {} exceeds limit {}",
                            total_bytes, MAX_CAPTURE_TOTAL
                        ));
                    }

                    match expected_baseline {
                        Some(Some(expected_sha)) => {
                            if &snap.sha256 != expected_sha {
                                return Err(format!(
                                    "captured snapshot SHA '{}' for '{}' does not match sealed baseline SHA '{}'",
                                    snap.sha256, path, expected_sha
                                ));
                            }
                        }
                        _ => {
                            return Err(format!(
                                "file '{}' is present in source Root read, but sealed baseline expects absent",
                                path
                            ));
                        }
                    }

                    hashes.insert(path.clone(), Some(snap.sha256.clone()));
                }
                None => {
                    match expected_baseline {
                        Some(None) | None => {
                            // Absent file correctly matches baseline None (or unlisted output)
                        }
                        Some(Some(expected_sha)) => {
                            return Err(format!(
                                "file '{}' is absent in source Root read, but sealed baseline expects SHA '{}'",
                                path, expected_sha
                            ));
                        }
                    }

                    hashes.insert(path.clone(), None);
                }
            }

            originals.insert(path, snap_opt);
        }

        // 4. After capture, verify source, take SECOND revision::snapshot(project, &validated.draft),
        // verify source again, and compare BOTH its baseline and full project_rules to the initial validated snapshot.
        source.verify_visible_root()?;
        let second_snapshot = snapshot(project, &validated.draft)?;
        source.verify_visible_root()?;

        if second_snapshot.baseline != validated.snapshot.baseline {
            return Err("source drift detected: baseline changed after initial validation".to_string());
        }
        if second_snapshot.project_rules != validated.snapshot.project_rules {
            return Err("source drift detected: project_rules changed after initial validation".to_string());
        }

        // 5. Only then private_state::create(&source, private).
        let private_root = private_state::create(&source, private)?;

        // 6. Check source AND private visible roots once more before returning State.
        source.verify_visible_root()?;
        private_root.verify_visible_root()?;

        // 7. Compute canonical revision:
        // Use canonical JSON plus sha256 to compute content revision from sorted selected current
        // hash-or-null, full applicable rule identities/hashes, contract digest and operator SHA.
        let rev = compute_revision(
            &hashes,
            &validated.snapshot.project_rules,
            &validated.digest,
            &validated.operator_sha256,
        );

        #[cfg(any(target_os = "macos", target_os = "linux"))]
        let cached_ancestors = collect_unique_ancestors(&selected_paths);

        let mut state = State {
            source,
            private: private_root,
            validated,
            selected: selected_paths,
            originals,
            hashes,
            revision: rev,
            poisoned: false,
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            stat_cache: BTreeMap::new(),
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            rule_stat_cache: BTreeMap::new(),
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            cached_ancestors,
        };
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        state.populate_stat_cache();

        Ok(state)
    }

    pub fn selected(&self) -> &[String] {
        &self.selected
    }

    pub fn can_write(&self, path: &str) -> bool {
        self.validated.draft.write_scope.iter().any(|ws| ws == path)
    }

    pub fn revision(&self) -> &str {
        &self.revision
    }

    pub fn hashes(&self) -> &BTreeMap<String, Option<String>> {
        &self.hashes
    }

    pub fn original(&self, path: &str) -> Result<Option<&FileSnapshot>, String> {
        match self.originals.get(path) {
            Some(snap_opt) => Ok(snap_opt.as_ref()),
            None => Err(format!("unknown path '{}' not in selected paths", path)),
        }
    }

    pub fn is_poisoned(&self) -> bool {
        self.poisoned
    }

    pub fn refresh(&mut self) -> Result<(), String> {
        if self.poisoned {
            return Err("state is poisoned".to_string());
        }

        match self.internal_refresh() {
            Ok(()) => Ok(()),
            Err(e) => {
                self.poisoned = true;
                Err(e)
            }
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn populate_stat_cache(&mut self) {
        let now_sec = current_unix_sec();
        let mut next_cache = BTreeMap::new();
        for path in &self.selected {
            match self.hashes.get(path) {
                Some(Some(_)) => {
                    let full = self.source.path.join(path);
                    if let Ok(meta) = std::fs::symlink_metadata(&full) {
                        if let Some(st) = verified_stat_from_meta(&meta, now_sec) {
                            next_cache.insert(path.clone(), Some(st));
                        }
                    }
                }
                Some(None) => {
                    next_cache.insert(path.clone(), None);
                }
                None => {}
            }
        }
        let mut next_rules = BTreeMap::new();
        for rule in &self.validated.snapshot.project_rules {
            let full = self.source.path.join(&rule.source);
            if let Ok(meta) = std::fs::symlink_metadata(&full) {
                if let Some(st) = verified_stat_from_meta(&meta, now_sec) {
                    next_rules.insert(rule.source.clone(), st);
                }
            }
        }
        self.stat_cache = next_cache;
        self.rule_stat_cache = next_rules;
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn is_path_racy_clean(&self, path: &str) -> bool {
        let Some(Some(cached)) = self.stat_cache.get(path) else {
            return false;
        };
        let full = self.source.path.join(path);
        match std::fs::symlink_metadata(&full) {
            Ok(meta) => meta_matches_racy_clean(&meta, cached),
            Err(_) => false,
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn try_fast_refresh(&self) -> Result<bool, String> {
        if self.stat_cache.len() != self.selected.len()
            || self.rule_stat_cache.len() != self.validated.snapshot.project_rules.len()
        {
            return Ok(false);
        }

        // 1. Verify source and private visible roots before stat checks.
        self.source.verify_visible_root()?;
        self.private.verify_visible_root()?;

        // 2. Verify operator policy SHA has not drifted.
        let policy_val = self.validated.policy.to_json_value();
        let policy_json = stringify(&policy_val);
        let current_operator_sha = sha256::hex(policy_json.as_bytes());
        if current_operator_sha != self.validated.operator_sha256 {
            return Err("operator policy drifted: SHA mismatch".to_string());
        }

        // 3. Verify all unique ancestor directories (no symlinks) and check for unexpected AGENTS.md.
        let expected_rules: std::collections::HashSet<&str> = self
            .validated
            .snapshot
            .project_rules
            .iter()
            .map(|r| r.source.as_str())
            .collect();

        match std::fs::symlink_metadata(self.source.path.join("AGENTS.md")) {
            Ok(_) if !expected_rules.contains("AGENTS.md") => return Ok(false),
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Ok(false),
            _ => {}
        }

        for dir in &self.cached_ancestors {
            let full_dir = self.source.path.join(dir);
            match std::fs::symlink_metadata(&full_dir) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
                        return Ok(false);
                    }
                    let rule_rel = format!("{dir}/AGENTS.md");
                    if !expected_rules.contains(rule_rel.as_str()) {
                        match std::fs::symlink_metadata(self.source.path.join(&rule_rel)) {
                            Ok(_) => return Ok(false),
                            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Ok(false),
                            Err(_) => {}
                        }
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => return Ok(false),
            }
        }

        // 4. Verify every selected file matches its racy-clean cached stat with unique inodes.
        let mut seen_inodes = std::collections::HashSet::with_capacity(
            self.selected.len() + self.validated.snapshot.project_rules.len(),
        );
        for path in &self.selected {
            let Some(cached_opt) = self.stat_cache.get(path) else {
                return Ok(false);
            };
            let full = self.source.path.join(path);
            match cached_opt {
                Some(cached) => {
                    let Ok(meta) = std::fs::symlink_metadata(&full) else {
                        return Ok(false);
                    };
                    if !meta_matches_racy_clean(&meta, cached) {
                        return Ok(false);
                    }
                    if !seen_inodes.insert((meta.dev(), meta.ino())) {
                        return Ok(false);
                    }
                }
                None => match std::fs::symlink_metadata(&full) {
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    _ => return Ok(false),
                },
            }
        }

        // 5. Verify every applicable rule file matches its racy-clean cached stat.
        for rule in &self.validated.snapshot.project_rules {
            let Some(cached) = self.rule_stat_cache.get(&rule.source) else {
                return Ok(false);
            };
            let full = self.source.path.join(&rule.source);
            let Ok(meta) = std::fs::symlink_metadata(&full) else {
                return Ok(false);
            };
            if !meta_matches_racy_clean(&meta, cached) {
                return Ok(false);
            }
            if !self.stat_cache.contains_key(&rule.source) && !seen_inodes.insert((meta.dev(), meta.ino())) {
                return Ok(false);
            }
        }

        // 6. Verify source and private visible roots again after stat checks.
        self.source.verify_visible_root()?;
        self.private.verify_visible_root()?;

        Ok(true)
    }

    fn internal_refresh(&mut self) -> Result<(), String> {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        if self.try_fast_refresh()? {
            return Ok(());
        }

        // 1. First verify source AND private visible roots.
        self.source.verify_visible_root()?;
        self.private.verify_visible_root()?;

        // 2. Derive readonly original inputs = validated.draft.inputs excluding exact write_scope entries.
        // Internal inputs contain those readonly paths plus NOW PRESENT write_scope paths,
        // detected with bounded Root.read; sorted unique.
        let readonly_paths = derive_readonly_inputs(
            &self.validated.draft.inputs,
            &self.validated.draft.write_scope,
        );

        let mut internal_inputs_set = std::collections::BTreeSet::new();
        for p in readonly_paths {
            internal_inputs_set.insert(p);
        }

        for ws in &self.validated.draft.write_scope {
            let snap_opt = self.source.read(ws, MAX_CAPTURE_PER_FILE)?;
            if snap_opt.is_some() {
                internal_inputs_set.insert(ws.clone());
            }
        }

        let internal_inputs: Vec<String> = internal_inputs_set.into_iter().collect();

        // 3. Clone validated.draft and alter ONLY the internal clone inputs, never public sealed authority/originals.
        let mut internal_draft = self.validated.draft.clone();
        internal_draft.inputs = internal_inputs;

        // 4. Call revision::snapshot(&source.path, &internal_draft)
        let snap = snapshot(&self.source.path, &internal_draft)?;

        // 5. Compare each readonly original full hash to snapshot; missing or changed poisons.
        for inp in &self.validated.draft.inputs {
            if !self.validated.draft.write_scope.iter().any(|ws| ws == inp) {
                let orig_entry = self.originals.get(inp).ok_or_else(|| {
                    format!("missing original entry for readonly input '{}'", inp)
                })?;
                let orig_snap = orig_entry.as_ref().ok_or_else(|| {
                    format!("readonly input '{}' was absent in originals", inp)
                })?;
                match snap.baseline.get(inp) {
                    Some(Some(snap_sha)) => {
                        if snap_sha != &orig_snap.sha256 {
                            return Err(format!(
                                "readonly input '{}' hash changed: expected {}, found {}",
                                inp, orig_snap.sha256, snap_sha
                            ));
                        }
                    }
                    _ => {
                        return Err(format!(
                            "readonly input '{}' missing or absent in snapshot baseline",
                            inp
                        ));
                    }
                }
            }
        }

        // 6. Compare full project_rules equality to the initial validated snapshot.
        if snap.project_rules != self.validated.snapshot.project_rules {
            return Err("project_rules changed compared to initial validated snapshot".to_string());
        }

        // 7. Check SHA of canonical validated.policy.to_json_value against original operator_sha256; no silent policy drift.
        let policy_val = self.validated.policy.to_json_value();
        let policy_json = stringify(&policy_val);
        let current_operator_sha = sha256::hex(policy_json.as_bytes());
        if current_operator_sha != self.validated.operator_sha256 {
            return Err("operator policy drifted: SHA mismatch".to_string());
        }

        // 8. Require returned hash-map selected set to match the exact selected paths.
        // snap.baseline keys must match self.selected.
        let snap_keys: Vec<String> = snap.baseline.keys().cloned().collect();
        if snap_keys != self.selected {
            return Err("snapshot baseline keys do not match exact selected paths".to_string());
        }

        // 9. After snapshot and comparisons, verify source AND private visible roots AGAIN before committing hashes and canonical revision.
        // A root displaced immediately after snapshot MUST fail+poison, with previous hashes/revision intact.
        self.source.verify_visible_root()?;
        self.private.verify_visible_root()?;

        // 10. Commit hashes and canonical revision.
        let new_revision = compute_revision(
            &snap.baseline,
            &self.validated.snapshot.project_rules,
            &self.validated.digest,
            &self.validated.operator_sha256,
        );

        self.hashes = snap.baseline;
        self.revision = new_revision;
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        self.populate_stat_cache();

        Ok(())
    }

    pub(crate) fn scan_selected(
        &mut self,
        paths: &[String],
        mut stop: impl FnMut(&str, &[u8]) -> bool,
    ) -> Result<(), String> {
        self.refresh()?;
        let revision = self.revision.clone();
        let result = (|| {
            for path in paths {
                let expected = self.hashes.get(path)
                    .ok_or_else(|| format!("path '{path}' not in selected paths"))?;
                #[cfg(any(target_os = "macos", target_os = "linux"))]
                if !self.can_write(path) && self.is_path_racy_clean(path) {
                    if let Some(Some(orig)) = self.originals.get(path) {
                        if expected.as_deref() == Some(orig.sha256.as_str()) {
                            if stop(path, &orig.bytes) {
                                break;
                            }
                            continue;
                        }
                    }
                }
                let snapshot = self.source.read(path, MAX_CAPTURE_PER_FILE)?;
                if snapshot.as_ref().map(|s| &s.sha256) != expected.as_ref() {
                    return Err(format!("path '{path}' changed during search"));
                }
                if let Some(snapshot) = snapshot {
                    if stop(path, &snapshot.bytes) {
                        break;
                    }
                }
            }
            self.internal_refresh()?;
            if self.revision != revision {
                return Err("workspace revision changed during search".into());
            }
            Ok(())
        })();
        if result.is_err() {
            self.poisoned = true;
        }
        result
    }

    pub fn read(&mut self, path: &str) -> Result<Option<FileSnapshot>, String> {
        // read checks exact selected grant BEFORE filesystem access;
        // unknown path returns Err without poisoning a healthy State.
        if !self.selected.iter().any(|p| p == path) {
            return Err(format!("path '{}' not in selected paths", path));
        }

        // Existing poison denies.
        if self.poisoned {
            return Err("state is poisoned".to_string());
        }

        match self.internal_read(path) {
            Ok(snap_opt) => Ok(snap_opt),
            Err(e) => {
                self.poisoned = true;
                Err(e)
            }
        }
    }

    fn internal_read(&mut self, path: &str) -> Result<Option<FileSnapshot>, String> {
        // Then refresh
        self.internal_refresh()?;

        // Then source.read(path, 4194304)
        let snap_opt = self.source.read(path, MAX_CAPTURE_PER_FILE)?;

        // Readonly returned raw SHA must still match the immutable original (missing denied).
        let is_readonly = !self.validated.draft.write_scope.iter().any(|ws| ws == path);
        if is_readonly {
            match &snap_opt {
                Some(snap) => {
                    let orig_entry = self.originals.get(path).ok_or_else(|| {
                        format!("missing original entry for readonly path '{}'", path)
                    })?;
                    let orig_snap = orig_entry.as_ref().ok_or_else(|| {
                        format!("readonly path '{}' missing in originals", path)
                    })?;
                    if snap.sha256 != orig_snap.sha256 {
                        return Err(format!(
                            "readonly path '{}' hash mismatch: expected {}, got {}",
                            path, orig_snap.sha256, snap.sha256
                        ));
                    }
                }
                None => {
                    return Err(format!("readonly path '{}' is missing on disk", path));
                }
            }
        }

        // Verify source/private visible roots after actual bounded read before updating current hash/revision.
        self.source.verify_visible_root()?;
        self.private.verify_visible_root()?;

        // Update actual current hash/null and canonical revision using existing helper only after all checks, leave originals untouched.
        let current_sha = snap_opt.as_ref().map(|s| s.sha256.clone());
        self.hashes.insert(path.to_string(), current_sha);

        let new_revision = compute_revision(
            &self.hashes,
            &self.validated.snapshot.project_rules,
            &self.validated.digest,
            &self.validated.operator_sha256,
        );
        self.revision = new_revision;

        Ok(snap_opt)
    }
}

pub(crate) fn derive_readonly_inputs(inputs: &[String], write_scope: &[String]) -> Vec<String> {
    inputs
        .iter()
        .filter(|inp| !write_scope.iter().any(|ws| ws == *inp))
        .cloned()
        .collect()
}

pub(crate) fn compute_revision(
    hashes: &BTreeMap<String, Option<String>>,
    rules: &[crate::revision::ProjectRule],
    contract_digest: &str,
    operator_sha256: &str,
) -> String {
    let hashes_json: Vec<JsonValue> = hashes
        .iter()
        .map(|(path, hash_opt)| {
            let h = match hash_opt {
                Some(sha) => JsonValue::String(sha.clone()),
                None => JsonValue::Null,
            };
            JsonValue::Array(vec![JsonValue::String(path.clone()), h])
        })
        .collect();

    let rules_json: Vec<JsonValue> = rules
        .iter()
        .map(|rule| {
            JsonValue::Object(vec![
                ("sha256".to_string(), JsonValue::String(rule.sha256.clone())),
                ("source".to_string(), JsonValue::String(rule.source.clone())),
                ("text".to_string(), JsonValue::String(rule.text.clone())),
            ])
        })
        .collect();

    let payload = JsonValue::Object(vec![
        ("contract_digest".to_string(), JsonValue::String(contract_digest.to_string())),
        ("hashes".to_string(), JsonValue::Array(hashes_json)),
        ("operator_sha256".to_string(), JsonValue::String(operator_sha256.to_string())),
        ("rules".to_string(), JsonValue::Array(rules_json)),
    ]);

    let canonical_str = stringify(&payload);
    sha256::hex(canonical_str.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::revision::ProjectRule;

    #[test]
    fn test_canonical_revision_determinism() {
        let mut hashes = BTreeMap::new();
        hashes.insert("a.txt".to_string(), Some("1111111111111111111111111111111111111111111111111111111111111111".to_string()));
        hashes.insert("b.txt".to_string(), None);

        let rules = vec![ProjectRule {
            source: "AGENTS.md".to_string(),
            sha256: "2222222222222222222222222222222222222222222222222222222222222222".to_string(),
            text: "rule text".to_string(),
        }];

        let digest = "3333333333333333333333333333333333333333333333333333333333333333";
        let op_sha = "4444444444444444444444444444444444444444444444444444444444444444";

        let rev1 = compute_revision(&hashes, &rules, digest, op_sha);
        let rev2 = compute_revision(&hashes, &rules, digest, op_sha);

        assert_eq!(rev1, rev2);
        assert_eq!(rev1.len(), 64);
        assert!(rev1.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn test_canonical_revision_sensitivity() {
        let mut hashes = BTreeMap::new();
        hashes.insert("a.txt".to_string(), Some("1111111111111111111111111111111111111111111111111111111111111111".to_string()));
        hashes.insert("b.txt".to_string(), None);

        let rules = vec![ProjectRule {
            source: "AGENTS.md".to_string(),
            sha256: "2222222222222222222222222222222222222222222222222222222222222222".to_string(),
            text: "rule text".to_string(),
        }];

        let digest = "3333333333333333333333333333333333333333333333333333333333333333";
        let op_sha = "4444444444444444444444444444444444444444444444444444444444444444";

        let base_rev = compute_revision(&hashes, &rules, digest, op_sha);

        // 1. Sensitivity to bytes / hash change
        let mut h2 = hashes.clone();
        h2.insert("a.txt".to_string(), Some("aaaa111111111111111111111111111111111111111111111111111111111111".to_string()));
        assert_ne!(base_rev, compute_revision(&h2, &rules, digest, op_sha));

        // 2. Sensitivity to null vs some
        let mut h3 = hashes.clone();
        h3.insert("b.txt".to_string(), Some("bbbb111111111111111111111111111111111111111111111111111111111111".to_string()));
        assert_ne!(base_rev, compute_revision(&h3, &rules, digest, op_sha));

        // 3. Sensitivity to rules change
        let mut r2 = rules.clone();
        r2[0].text = "different rule text".to_string();
        assert_ne!(base_rev, compute_revision(&hashes, &r2, digest, op_sha));

        // 4. Sensitivity to contract digest change
        let digest2 = "5555555555555555555555555555555555555555555555555555555555555555";
        assert_ne!(base_rev, compute_revision(&hashes, &rules, digest2, op_sha));

        // 5. Sensitivity to operator SHA change
        let op_sha2 = "6666666666666666666666666666666666666666666666666666666666666666";
        assert_ne!(base_rev, compute_revision(&hashes, &rules, digest, op_sha2));
    }

    #[test]
    fn test_derive_readonly_inputs() {
        let inputs = vec![
            "a.txt".to_string(),
            "b.txt".to_string(),
            "c.txt".to_string(),
        ];
        let write_scope = vec!["b.txt".to_string(), "d.txt".to_string()];
        let readonly = derive_readonly_inputs(&inputs, &write_scope);
        assert_eq!(readonly, vec!["a.txt".to_string(), "c.txt".to_string()]);
    }

    #[test]
    fn test_internal_inputs_selection_logic() {
        let inputs = vec!["in1.txt".to_string(), "shared.txt".to_string()];
        let write_scope = vec!["shared.txt".to_string(), "out.txt".to_string()];
        let readonly = derive_readonly_inputs(&inputs, &write_scope);
        assert_eq!(readonly, vec!["in1.txt".to_string()]);

        let mut internal_set = std::collections::BTreeSet::new();
        for p in readonly {
            internal_set.insert(p);
        }
        // suppose only out.txt is present out of write_scope
        let present_writes = vec!["out.txt".to_string()];
        for ws in present_writes {
            internal_set.insert(ws);
        }
        let internal: Vec<String> = internal_set.into_iter().collect();
        assert_eq!(internal, vec!["in1.txt".to_string(), "out.txt".to_string()]);
    }
}
