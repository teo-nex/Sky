// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use std::collections::BTreeMap;
use std::path::Path;

use crate::envelope::Validated;
use crate::file_state::{State, MAX_CAPTURE_PER_FILE};
use crate::native_fs::{FileSnapshot, Root};
use crate::private_state;
use crate::revision;
use crate::sealed::Policy;

pub struct Prepared {
    pub(crate) state: State,
    pub(crate) workspace: Root,
    pub(crate) scratch: Root,
    pub(crate) control: Root,
    pub(crate) artifacts: Root,
    pub(crate) sealed: String,
    pub(crate) rules: BTreeMap<String, FileSnapshot>,
    pub(crate) authority_files: BTreeMap<String, FileSnapshot>,
    pub(crate) ready: bool,
    pub(crate) policy: Policy,
}

fn verify_original_snapshots(
    source: &Root,
    originals: &BTreeMap<String, Option<FileSnapshot>>,
) -> Result<(), String> {
    let entries: Vec<_> = originals.iter().collect();
    let verify = |chunk: &[(&String, &Option<FileSnapshot>)]| {
        for (path, expected) in chunk {
            // Metadata-first verification: a process-global hash-cache hit on
            // the exact (dev, ino, size, mtime, ctime) tuple proves the current
            // content hashes to the cached value (insertion is ctime-settlement
            // gated, so later userland modification can never reproduce the
            // key). If that hash, length, mode and identity all match the held
            // snapshot, the byte-level equality the full read would establish
            // is already proven — sha256 equality is the content proof the rest
            // of the system relies on everywhere. Anything else falls back to
            // the full verified read unchanged.
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            {
                let meta = source.read_metadata(path)?;
                match (expected, meta) {
                    (None, None) => continue,
                    (Some(exp), Some((dev, ino, mode, size, mt, mtn, ct, ctn))) => {
                        if dev == exp.dev
                            && ino == exp.inode
                            && mode == exp.mode
                            && size == exp.bytes.len() as u64
                        {
                            if let Some((hash, len)) = crate::revision::hash_cache_lookup_parts(
                                dev, ino, size, mt, mtn, ct, ctn,
                            ) {
                                if hash == exp.sha256 && len == exp.bytes.len() as u64 {
                                    continue;
                                }
                            }
                        }
                    }
                    (None, Some(_)) => {
                        return Err(format!("source file snapshot mismatch for '{}'", path));
                    }
                    (Some(_), None) => {
                        return Err(format!("source file snapshot mismatch for '{}'", path));
                    }
                }
            }
            let actual = source.read(path, MAX_CAPTURE_PER_FILE)?;
            if &actual != *expected {
                return Err(format!("source file snapshot mismatch for '{}'", path));
            }
        }
        Ok(())
    };
    if entries.len() < 8 {
        return verify(&entries);
    }

    // Each read retains its before/after identity checks; join before the next phase.
    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .clamp(1, 8);
    std::thread::scope(|scope| {
        let mut handles = Vec::new();
        let mut spawn_error = None;
        for chunk in entries.chunks(entries.len().div_ceil(workers)) {
            let verify = &verify;
            match std::thread::Builder::new().spawn_scoped(scope, move || verify(chunk)) {
                Ok(handle) => handles.push(handle),
                Err(error) => {
                    spawn_error = Some(format!("cannot start source snapshot verifier: {error}"));
                    break;
                }
            }
        }
        let mut result = Ok(());
        for handle in handles {
            let checked = handle.join().unwrap_or_else(|_| {
                Err("source snapshot verifier panicked".to_string())
            });
            if result.is_ok() {
                result = checked;
            }
        }
        result.and_then(|()| spawn_error.map_or(Ok(()), Err))
    })
}

impl Prepared {
    pub fn allocate(
        project: &Path,
        sealed: &str,
        policy: &Policy,
        run: &Path,
    ) -> Result<Self, String> {
        let state = State::open(project, sealed, policy, run)?;

        let ws_path = state.private.path.join("workspace");
        let sc_path = state.private.path.join("scratch");
        let ct_path = state.private.path.join("control");
        let ar_path = state.private.path.join("artifacts");

        let workspace = private_state::create(&state.source, &ws_path)?;
        let scratch = private_state::create(&state.source, &sc_path)?;
        let control = private_state::create(&state.source, &ct_path)?;
        let artifacts = private_state::create(&state.source, &ar_path)?;

        // Verify visible roots after creation
        state.source.verify_visible_root()?;
        state.private.verify_visible_root()?;
        workspace.verify_visible_root()?;
        scratch.verify_visible_root()?;
        control.verify_visible_root()?;
        artifacts.verify_visible_root()?;

        Ok(Prepared {
            state,
            workspace,
            scratch,
            control,
            artifacts,
            sealed: sealed.to_string(),
            rules: BTreeMap::new(),
            authority_files: BTreeMap::new(),
            ready: false,
            policy: policy.clone(),
        })
    }

    pub fn source_project(&self) -> &Path {
        &self.state.source.path
    }

    pub fn workspace(&self) -> &Path {
        &self.workspace.path
    }

    pub fn scratch(&self) -> &Path {
        &self.scratch.path
    }

    pub fn control(&self) -> &Path {
        &self.control.path
    }

    pub fn artifacts(&self) -> &Path {
        &self.artifacts.path
    }

    pub fn policy(&self) -> &Policy {
        &self.policy
    }

    pub fn sealed(&self) -> &str {
        &self.sealed
    }

    pub fn is_ready(&self) -> bool {
        self.ready
    }

    pub(crate) fn authority(&self) -> &Validated {
        &self.state.validated
    }

    pub fn verify(&self) -> Result<(), String> {
        // 1. Verify visible identities of state.source, state.private, workspace/scratch/control/artifacts
        self.state.source.verify_visible_root()?;
        self.state.private.verify_visible_root()?;
        self.workspace.verify_visible_root()?;
        self.scratch.verify_visible_root()?;
        self.control.verify_visible_root()?;
        self.artifacts.verify_visible_root()?;

        // 2. Require source.read(path, MAX_CAPTURE_PER_FILE) equals state.originals[path]
        // for every selected full snapshot including absence
        verify_original_snapshots(&self.state.source, &self.state.originals)?;

        // 3. Reread every rules snapshot and authority_files control snapshot if populated and require complete FileSnapshot equality
        for (rule_path, expected_snap) in &self.rules {
            let actual_snap = self.state.source.read(rule_path, MAX_CAPTURE_PER_FILE)?;
            match actual_snap {
                Some(snap) if snap == *expected_snap => {}
                _ => {
                    return Err(format!(
                        "rule file snapshot mismatch for '{}'",
                        rule_path
                    ));
                }
            }
        }

        for (auth_path, expected_snap) in &self.authority_files {
            let actual_snap = self.control.read(auth_path, MAX_CAPTURE_PER_FILE)?;
            match actual_snap {
                Some(snap) if snap == *expected_snap => {}
                _ => {
                    return Err(format!(
                        "authority file snapshot mismatch in control root for '{}'",
                        auth_path
                    ));
                }
            }
        }

        // 4. Compute revision::snapshot(state.source.path, &state.validated.draft), require baseline AND project_rules equal original state.validated.snapshot
        let snap = revision::snapshot(&self.state.source.path, &self.state.validated.draft)?;
        if snap.baseline != self.state.validated.snapshot.baseline {
            return Err("source drift detected: baseline does not match validated snapshot".to_string());
        }
        if snap.project_rules != self.state.validated.snapshot.project_rules {
            return Err("source drift detected: project_rules do not match validated snapshot".to_string());
        }

        // 5. Verify all roots again after reads
        self.state.source.verify_visible_root()?;
        self.state.private.verify_visible_root()?;
        self.workspace.verify_visible_root()?;
        self.scratch.verify_visible_root()?;
        self.control.verify_visible_root()?;
        self.artifacts.verify_visible_root()?;

        Ok(())
    }
}

#[cfg(all(test, target_os = "macos"))]
mod parallel_snapshot_tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct Fixture {
        parent: PathBuf,
        source: Root,
        originals: BTreeMap<String, Option<FileSnapshot>>,
    }

    impl Fixture {
        fn new(count: usize) -> Self {
            let temp = fs::canonicalize(std::env::temp_dir()).unwrap();
            let parent = temp.join(format!("sky_parallel_verify_{}_{}", std::process::id(),
                COUNTER.fetch_add(1, Ordering::Relaxed)));
            fs::create_dir(&parent).unwrap();
            let project = parent.join("source");
            fs::create_dir(&project).unwrap();
            let source = Root::open(&project).unwrap();
            let mut originals = BTreeMap::new();
            for index in 0..count {
                let path = format!("f{index:03}.txt");
                fs::write(project.join(&path), format!("original {index}\n")).unwrap();
                originals.insert(path.clone(), source.read(&path, MAX_CAPTURE_PER_FILE).unwrap());
            }
            originals.insert("missing.txt".to_string(), None);
            Self { parent, source, originals }
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.parent);
        }
    }

    #[test]
    fn sequential_and_parallel_originals_accept_exact_snapshots() {
        for count in [0, 1, 6, 7, 8, 9, 32, 128] {
            let fixture = Fixture::new(count);
            verify_original_snapshots(&fixture.source, &fixture.originals).unwrap();
        }
    }

    #[test]
    fn parallel_originals_reject_drift_in_any_chunk_with_ordered_error() {
        for changed in [0, 7, 15, 23, 31] {
            let fixture = Fixture::new(32);
            let path = format!("f{changed:03}.txt");
            fs::write(fixture.source.path.join(&path), "changed\n").unwrap();
            let error = verify_original_snapshots(&fixture.source, &fixture.originals).unwrap_err();
            assert_eq!(error, format!("source file snapshot mismatch for '{path}'"));
        }
        let fixture = Fixture::new(32);
        for path in ["f000.txt", "f031.txt"] {
            fs::write(fixture.source.path.join(path), "changed\n").unwrap();
        }
        assert_eq!(verify_original_snapshots(&fixture.source, &fixture.originals).unwrap_err(),
            "source file snapshot mismatch for 'f000.txt'");
    }

    #[test]
    fn parallel_originals_reject_mode_absence_symlink_and_root_drift() {
        let fixture = Fixture::new(32);
        fs::set_permissions(fixture.source.path.join("f020.txt"), fs::Permissions::from_mode(0o400)).unwrap();
        assert!(verify_original_snapshots(&fixture.source, &fixture.originals).is_err());

        let fixture = Fixture::new(32);
        fs::write(fixture.source.path.join("missing.txt"), "unexpected\n").unwrap();
        assert!(verify_original_snapshots(&fixture.source, &fixture.originals).is_err());

        let fixture = Fixture::new(32);
        fs::remove_file(fixture.source.path.join("f020.txt")).unwrap();
        symlink("f001.txt", fixture.source.path.join("f020.txt")).unwrap();
        assert!(verify_original_snapshots(&fixture.source, &fixture.originals).is_err());

        let fixture = Fixture::new(32);
        fs::rename(&fixture.source.path, fixture.parent.join("moved")).unwrap();
        fs::create_dir(&fixture.source.path).unwrap();
        assert!(verify_original_snapshots(&fixture.source, &fixture.originals).is_err());
    }
}

impl Prepared {
    pub fn open(
        project: &Path,
        sealed: &str,
        policy: &Policy,
        run: &Path,
    ) -> Result<Self, String> {
        let mut prepared = Self::allocate(project, sealed, policy, run)?;
        prepared.verify()?;

        // 1. Build a BTreeMap<String, FileSnapshot> of every present state.originals snapshot (union inputs/writes)
        let mut to_copy: BTreeMap<String, FileSnapshot> = BTreeMap::new();
        for (path, snap_opt) in &prepared.state.originals {
            if let Some(snap) = snap_opt {
                to_copy.insert(path.clone(), snap.clone());
            }
        }

        // 2. Capture all applicable state.validated.snapshot.project_rules from held source.read(MAX_CAPTURE_PER_FILE),
        // require sha256 and strict UTF-8 bytes equal sealed rule sha/text, retain raw full snapshots in self.rules;
        // merge overlaps without duplicate copying and require equal snapshots.
        let mut rules_map: BTreeMap<String, FileSnapshot> = BTreeMap::new();
        for rule in &prepared.state.validated.snapshot.project_rules {
            let snap = prepared
                .state
                .source
                .read(&rule.source, MAX_CAPTURE_PER_FILE)?
                .ok_or_else(|| format!("rule source '{}' does not exist", rule.source))?;

            if snap.sha256 != rule.sha256 {
                return Err(format!(
                    "rule file '{}' SHA mismatch: expected {}, got {}",
                    rule.source, rule.sha256, snap.sha256
                ));
            }

            let text = std::str::from_utf8(&snap.bytes)
                .map_err(|e| format!("rule file '{}' contains invalid UTF-8: {}", rule.source, e))?;
            if text != rule.text {
                return Err(format!("rule file '{}' text mismatch", rule.source));
            }

            if let Some(existing) = rules_map.get(&rule.source) {
                if existing != &snap {
                    return Err(format!(
                        "conflicting snapshots captured for rule file '{}'",
                        rule.source
                    ));
                }
            } else {
                rules_map.insert(rule.source.clone(), snap.clone());
            }

            if let Some(existing) = to_copy.get(&rule.source) {
                if existing != &snap {
                    return Err(format!(
                        "conflicting snapshots between inputs/writes and rule for '{}'",
                        rule.source
                    ));
                }
            } else {
                to_copy.insert(rule.source.clone(), snap);
            }
        }

        // 3. Sum unique copied bytes <= MAX_CAPTURE_TOTAL, per-file <= MAX_CAPTURE_PER_FILE
        let mut total_copied_bytes: usize = 0;
        let copy_started = std::time::Instant::now();
        for (path, snap) in &to_copy {
            if snap.bytes.len() > MAX_CAPTURE_PER_FILE {
                return Err(format!(
                    "copied file '{}' size {} exceeds MAX_CAPTURE_PER_FILE",
                    path,
                    snap.bytes.len()
                ));
            }
            total_copied_bytes = total_copied_bytes
                .checked_add(snap.bytes.len())
                .ok_or_else(|| "total copied bytes overflowed usize".to_string())?;
            if total_copied_bytes > crate::file_state::MAX_CAPTURE_TOTAL {
                return Err(format!(
                    "total copied bytes {} exceeds MAX_CAPTURE_TOTAL",
                    total_copied_bytes
                ));
            }
        }

        // 4. Build only necessary parent directories for ALL selected paths (including absent outputs) plus rule paths.
        // Sort unique parents before children; check all existing held roots before/after each directory creation.
        // Allocate each fresh directory via private_state::create(&self.state.source, &self.workspace.path.join(relative_parent));
        // use ORIGINAL source isolation authority and existing parent, no direct create_dir/fs recursion.
        let mut all_paths: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        for path in prepared.state.originals.keys() {
            all_paths.insert(path.clone());
        }
        for rule_path in rules_map.keys() {
            all_paths.insert(rule_path.clone());
        }

        let mut required_parents: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        for path in &all_paths {
            let parts: Vec<&str> = path.split('/').collect();
            if parts.len() > 1 {
                let mut current = String::new();
                for &part in &parts[..parts.len() - 1] {
                    if !current.is_empty() {
                        current.push('/');
                    }
                    current.push_str(part);
                    required_parents.insert(current.clone());
                }
            }
        }

        let mut sorted_parents: Vec<String> = required_parents.into_iter().collect();
        sorted_parents.sort_by(|a, b| {
            let count_a = a.matches('/').count();
            let count_b = b.matches('/').count();
            count_a.cmp(&count_b).then_with(|| a.cmp(b))
        });

        for rel_parent in &sorted_parents {
            let target_path = prepared.workspace.path.join(rel_parent);
            {
                prepared.state.source.verify_visible_root()?;
                prepared.state.private.verify_visible_root()?;
                prepared.workspace.verify_visible_root()?;
                prepared.scratch.verify_visible_root()?;
                prepared.control.verify_visible_root()?;
                prepared.artifacts.verify_visible_root()?;

                let _ = private_state::create(&prepared.state.source, &target_path)?;

                prepared.state.source.verify_visible_root()?;
                prepared.state.private.verify_visible_root()?;
                prepared.workspace.verify_visible_root()?;
                prepared.scratch.verify_visible_root()?;
                prepared.control.verify_visible_root()?;
                prepared.artifacts.verify_visible_root()?;
            }
        }

        // 5. For each present file call native_create::copy_selected(&self.state.source, &self.workspace, path, &expected).
        let copy_entries: Vec<(&String, &FileSnapshot)> = to_copy.iter().collect();
        if copy_entries.len() < 16 {
            for (path, snap) in &copy_entries {
                let _dest_snap = crate::native_create::copy_selected(
                    &prepared.state.source,
                    &prepared.workspace,
                    path,
                    snap,
                )?;
            }
        } else {
            let workers = std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4)
                .clamp(1, 8);
            let source = &prepared.state.source;
            let workspace = &prepared.workspace;
            std::thread::scope(|scope| {
                let mut handles = Vec::new();
                for chunk in copy_entries.chunks(copy_entries.len().div_ceil(workers)) {
                    handles.push(scope.spawn(move || {
                        for (path, snap) in chunk {
                            let _dest_snap = crate::native_create::copy_selected(
                                source,
                                workspace,
                                path,
                                snap,
                            )?;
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
                                first_err = Some("workspace copy worker panicked".to_string());
                            }
                        }
                    }
                }
                first_err.map_or(Ok(()), Err)
            })?;
        }
        eprintln!("sky prepare_copy_ms {}", copy_started.elapsed().as_millis());

        prepared.rules = rules_map;

        // 6. Publish exact sealed bytes as control/contract.json and canonical json::stringify(policy.to_json_value())
        // as control/policy.json, mode 0400 via Root::create.
        let contract_snap = prepared.control.create("contract.json", sealed.as_bytes(), 0o400)?;
        let policy_json_str = crate::json::stringify(&policy.to_json_value());
        let policy_snap = prepared.control.create("policy.json", policy_json_str.as_bytes(), 0o400)?;

        prepared
            .authority_files
            .insert("contract.json".to_string(), contract_snap);
        prepared
            .authority_files
            .insert("policy.json".to_string(), policy_snap);

        // 7. Run self.verify(), then envelope::validate(workspace, sealed, policy), verify again; only then set self.ready=true.
        let verify_started = std::time::Instant::now();
        prepared.verify()?;
        crate::envelope::validate(&prepared.workspace.path, sealed, policy)?;
        prepared.verify()?;

        crate::private_tree::verify(
            &prepared.workspace,
            &to_copy.keys().cloned().collect(),
            &sorted_parents.iter().cloned().collect(),
        )?;
        prepared.verify()?;
        eprintln!("sky prepare_verify_ms {}", verify_started.elapsed().as_millis());

        prepared.ready = true;
        Ok(prepared)
    }
}
