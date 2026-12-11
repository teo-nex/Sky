// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use std::os::unix::fs::MetadataExt;
use std::path::Path;

use crate::artifact_capture;
use crate::artifacts::Package;
use crate::workspace::Prepared;

pub(crate) fn prepare(
    producer: &Prepared,
    package: &Package,
    run: &Path,
) -> Result<Prepared, String> {
    // 1. Package.verify(producer) first.
    package.verify(producer)?;

    // 2. Require fresh absolute normal run path (RootDir/Normal components only), no existing path.
    if !run.is_absolute() {
        return Err(format!("run path '{}' must be absolute", run.display()));
    }

    let run_str = run
        .to_str()
        .ok_or_else(|| format!("run path '{}' must be valid UTF-8", run.display()))?;

    if run_str.contains('\0') {
        return Err("run path must not contain NUL bytes".to_string());
    }

    if run_str.ends_with('/') {
        return Err(format!(
            "run path '{}' must not contain trailing slash",
            run_str
        ));
    }

    let mut has_root = false;
    let mut normal_count = 0;
    for comp in run.components() {
        match comp {
            std::path::Component::RootDir => {
                if has_root || normal_count > 0 {
                    return Err("invalid root component in run path".to_string());
                }
                has_root = true;
            }
            std::path::Component::Normal(_) => {
                if !has_root {
                    return Err("run path must be absolute".to_string());
                }
                normal_count += 1;
            }
            _ => {
                return Err("run path must contain RootDir and Normal components only".to_string());
            }
        }
    }

    if !has_root || normal_count == 0 {
        return Err("run path must contain at least one normal component".to_string());
    }

    // Reject lexical overlap either direction with all producer roots
    let producer_roots = [
        &producer.state.source,
        &producer.state.private,
        &producer.workspace,
        &producer.scratch,
        &producer.control,
        &producer.artifacts,
    ];

    for root in &producer_roots {
        if run.starts_with(&root.path) || root.path.starts_with(run) {
            return Err(format!(
                "run path '{}' lexically overlaps with producer root '{}'",
                run.display(),
                root.path.display()
            ));
        }
    }

    // No existing path
    match std::fs::symlink_metadata(run) {
        Ok(_) => {
            return Err(format!("run path '{}' already exists", run.display()));
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(format!(
                "failed to stat run path '{}': {}",
                run.display(),
                e
            ));
        }
    }

    // Walk existing run ancestors with symlink_metadata MetadataExt before allocation:
    // ordinary dirs only, reject any dev/inode equal held producer roots, including filesystem case/Unicode aliases.
    // Missing prospective components allowed, other errors fail; do not create anything during this check.
    let parent = run
        .parent()
        .ok_or_else(|| format!("run path '{}' has no parent", run.display()))?;

    for ancestor in parent.ancestors() {
        match std::fs::symlink_metadata(ancestor) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
                    return Err(format!(
                        "run ancestor '{}' is not an ordinary directory",
                        ancestor.display()
                    ));
                }
                let dev = meta.dev();
                let ino = meta.ino();
                for root in &producer_roots {
                    if dev == root.dev && ino == root.inode {
                        return Err(format!(
                            "run ancestor '{}' matches held producer root dev/inode",
                            ancestor.display()
                        ));
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // Missing prospective components allowed
            }
            Err(e) => {
                return Err(format!(
                    "failed to stat run ancestor '{}': {}",
                    ancestor.display(),
                    e
                ));
            }
        }
    }

    // 3. Allocate fresh selected private clone via Prepared::open
    let clone = Prepared::open(
        producer.source_project(),
        producer.sealed(),
        producer.policy(),
        run,
    )?;

    // Require clone original source root identity and full state.originals/rules snapshots equal producer original captures
    if clone.state.source.dev != producer.state.source.dev
        || clone.state.source.inode != producer.state.source.inode
        || clone.state.source.path != producer.state.source.path
    {
        return Err("clone source root identity does not match producer source root".to_string());
    }

    if clone.state.originals != producer.state.originals {
        return Err(
            "clone state.originals snapshots do not match producer state.originals".to_string(),
        );
    }

    if clone.rules != producer.rules {
        return Err("clone rules snapshots do not match producer rules".to_string());
    }

    // 4. For each package.changes path, clone current snapshot must match change.before DATA/hash/mode/absence
    for change in &package.changes {
        let curr_snap = clone
            .workspace
            .read(&change.path, crate::file_state::MAX_CAPTURE_PER_FILE)?;

        match (&change.before, &curr_snap) {
            (None, None) => {}
            (Some(before_snap), Some(curr)) => {
                if curr.bytes != before_snap.bytes
                    || curr.sha256 != before_snap.sha256
                    || curr.mode != before_snap.mode
                {
                    return Err(format!(
                        "clone current snapshot for '{}' does not match change.before data/hash/mode",
                        change.path
                    ));
                }
            }
            (None, Some(_)) => {
                return Err(format!(
                    "change.before expects absent file for '{}', but clone has existing file",
                    change.path
                ));
            }
            (Some(_), None) => {
                return Err(format!(
                    "change.before expects existing file for '{}', but clone file is absent",
                    change.path
                ));
            }
        }

        // Create after bytes/mode exclusively if absent; replace/remove using new captured native entry and clone current complete snapshot
        match (&change.before, &change.after) {
            (None, Some(after_snap)) => {
                let _created =
                    clone
                        .workspace
                        .create(&change.path, &after_snap.bytes, after_snap.mode)?;
            }
            (Some(_), Some(after_snap)) => {
                let curr = curr_snap
                    .as_ref()
                    .ok_or_else(|| format!("target file '{}' missing for replace", change.path))?;
                let _replaced =
                    clone
                        .workspace
                        .replace_captured(&change.path, curr, &after_snap.bytes)?;
            }
            (Some(_), None) => {
                let curr = curr_snap
                    .as_ref()
                    .ok_or_else(|| format!("target file '{}' missing for remove", change.path))?;
                clone.workspace.remove_captured(&change.path, curr)?;
            }
            (None, None) => {
                return Err(format!(
                    "invalid change for '{}': both before and after are absent",
                    change.path
                ));
            }
        }

        // Reverify producer package after each row
        package.verify(producer)?;
    }

    // 5. Capture replayed clone via artifact_capture::capture
    let clone_capture = artifact_capture::capture(&clone)?;

    if clone_capture.revision != package.revision() {
        return Err(format!(
            "clone capture revision '{}' does not match package revision '{}'",
            clone_capture.revision,
            package.revision()
        ));
    }

    if clone_capture.files.len() != package.captured.len() {
        return Err(format!(
            "clone capture files count {} does not match package captured count {}",
            clone_capture.files.len(),
            package.captured.len()
        ));
    }

    for (key, pkg_snap_opt) in &package.captured {
        let clone_snap_opt = clone_capture
            .files
            .get(key)
            .ok_or_else(|| format!("clone capture missing expected file key '{}'", key))?;

        match (pkg_snap_opt, clone_snap_opt) {
            (None, None) => {}
            (Some(pkg_snap), Some(clone_snap)) => {
                if clone_snap.bytes != pkg_snap.bytes
                    || clone_snap.sha256 != pkg_snap.sha256
                    || clone_snap.mode != pkg_snap.mode
                {
                    return Err(format!(
                        "clone capture file '{}' data/hash/mode mismatch with package captured",
                        key
                    ));
                }
            }
            (None, Some(_)) => {
                return Err(format!(
                    "clone capture file '{}' is present, but package captured expects absent",
                    key
                ));
            }
            (Some(_), None) => {
                return Err(format!(
                    "clone capture file '{}' is absent, but package captured expects present",
                    key
                ));
            }
        }
    }

    // 6. Producer Package.verify again and clone.verify before return
    package.verify(producer)?;
    clone.verify()?;

    Ok(clone)
}
