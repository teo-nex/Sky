// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::os::unix::fs::{MetadataExt, PermissionsExt};

use crate::contract::validate_path_syntax;
use crate::native_fs::Root;

pub(crate) fn verify(
    root: &Root,
    files: &BTreeSet<String>,
    dirs: &BTreeSet<String>,
) -> Result<(), String> {
    // Expected sets must contain strictly validated relative paths using validate_path_syntax(path, false);
    // dirs excludes root and equals precisely necessary parent dirs.
    // Reject files+dirs > 8192
    if files.len().saturating_add(dirs.len()) > 8192 {
        return Err("expected tree entries exceed limit of 8192".to_string());
    }

    for path in files {
        validate_path_syntax(path, false)?;
    }
    for path in dirs {
        crate::contract::validate_private_directory_path(path)?;
    }

    // Verify original root before traversal
    root.verify_visible_root()?;

    // Inspect held cloned directory FD metadata via std File::from(fd.try_clone()), require mode & 0777 == 0700
    let root_file = File::from(
        root.fd
            .try_clone()
            .map_err(|e| format!("failed to clone root fd: {}", e))?,
    );
    let root_meta = root_file
        .metadata()
        .map_err(|e| format!("failed to stat root fd: {}", e))?;
    if (root_meta.permissions().mode() & 0o777) != 0o700 {
        return Err("root directory mode is not 0700".to_string());
    }
    if !root_meta.is_dir() {
        return Err("root is not a directory".to_string());
    }

    let mut seen_files: BTreeSet<String> = BTreeSet::new();
    let mut seen_dirs: BTreeSet<String> = BTreeSet::new();
    let mut seen_inodes: BTreeMap<u64, String> = BTreeMap::new();
    seen_inodes.insert(root.inode, String::new());

    let mut total_walked_entries: usize = 0;

    // Stack of relative directory paths to visit. Root is "" (empty string).
    let mut stack: Vec<String> = vec![String::new()];

    while let Some(rel_dir) = stack.pop() {
        let pinned_opt = if rel_dir.is_empty() {
            None
        } else {
            // Pin/open directory with Root::open and verify visible identity before and after listing
            let abs_path = root.path.join(&rel_dir);
            let pinned = Root::open(&abs_path)?;
            pinned.verify_visible_root()?;
            Some(pinned)
        };

        let current_root: &Root = match &pinned_opt {
            Some(p) => p,
            None => root,
        };

        let cur_file = File::from(
            current_root
                .fd
                .try_clone()
                .map_err(|e| format!("failed to clone directory fd: {}", e))?,
        );
        let cur_meta = cur_file
            .metadata()
            .map_err(|e| format!("failed to stat directory fd: {}", e))?;

        if (cur_meta.permissions().mode() & 0o777) != 0o700 {
            return Err("directory mode is not 0700".to_string());
        }
        if !cur_meta.is_dir() {
            return Err("pinned path is not a directory".to_string());
        }

        // Before listing: verify visible identity
        current_root.verify_visible_root()?;

        // Use std::fs::read_dir only to list names under this pinned/verified directory;
        // never return outside file names in errors.
        let entries = std::fs::read_dir(&current_root.path)
            .map_err(|_| "failed to read directory entries".to_string())?;

        let mut subdirs: Vec<String> = Vec::new();

        for entry_res in entries {
            let entry = entry_res.map_err(|_| "failed to read directory entry".to_string())?;
            total_walked_entries = total_walked_entries
                .checked_add(1)
                .ok_or_else(|| "walked entries overflow".to_string())?;
            if total_walked_entries > 8192 {
                return Err("walked entries exceed limit of 8192".to_string());
            }

            let file_name = entry.file_name();
            let name_str = file_name
                .to_str()
                .ok_or_else(|| "directory entry name is not valid UTF-8".to_string())?;

            let rel_entry_path = if rel_dir.is_empty() {
                name_str.to_string()
            } else {
                format!("{}/{}", rel_dir, name_str)
            };

            // Inspect entry metadata with symlink_metadata to reject symlinks
            let entry_sym_meta = entry
                .metadata()
                .map_err(|_| "failed to read entry metadata".to_string())?;

            let file_type = entry_sym_meta.file_type();
            if file_type.is_symlink() {
                return Err("symlinks are rejected".to_string());
            }

            let ino = entry_sym_meta.ino();

            if file_type.is_dir() {
                crate::contract::validate_private_directory_path(&rel_entry_path)?;
                // A directory must belong to expected dirs, have 0700 mode, and be ordinary/pinned before descent.
                if !dirs.contains(&rel_entry_path) {
                    return Err("unexpected directory encountered".to_string());
                }
                if (entry_sym_meta.permissions().mode() & 0o777) != 0o700 {
                    return Err("directory mode is not 0700".to_string());
                }
                if seen_inodes.contains_key(&ino) {
                    return Err("duplicate directory inode encountered".to_string());
                }
                seen_inodes.insert(ino, rel_entry_path.clone());

                if !seen_dirs.insert(rel_entry_path.clone()) {
                    return Err("duplicate directory encountered".to_string());
                }

                subdirs.push(rel_entry_path);
            } else if file_type.is_file() {
                validate_path_syntax(&rel_entry_path, false)?;
                // Leaf non-regular check
                if !file_type.is_file() {
                    return Err("nonregular leaf rejected".to_string());
                }

                // A file must belong to expected files and Root::read(relative, MAX_CAPTURE_PER_FILE) must return Some
                // (accepted reader rejects links/multiple nlink/device/races).
                if !files.contains(&rel_entry_path) {
                    return Err("unexpected file encountered".to_string());
                }

                // Verify file identity via the metadata-only secure read: the
                // full content read previously performed here validated nothing
                // content-related — only the inode proof was consumed — yet it
                // dominated verification cost on large trees (two full-tree
                // content passes per workspace revision).
                let snap_opt = root
                    .read_metadata(&rel_entry_path)
                    .map_err(|_| "failed to read file".to_string())?;
                let (_dev, ino) = snap_opt.ok_or_else(|| "expected file is missing on read".to_string())?;

                if seen_inodes.contains_key(&ino) {
                    return Err("duplicate inode or hardlink detected".to_string());
                }
                seen_inodes.insert(ino, rel_entry_path.clone());

                if !seen_files.insert(rel_entry_path) {
                    return Err("duplicate file encountered".to_string());
                }
            } else {
                return Err("nonregular entry encountered".to_string());
            }
        }

        // After listing: verify visible identity
        current_root.verify_visible_root()?;

        // Descend into subdirectories
        for subdir in subdirs {
            stack.push(subdir);
        }
    }

    // At end require exact set equality (missing expected file/dir fails)
    if seen_files != *files {
        return Err("seen files do not match expected files".to_string());
    }
    if seen_dirs != *dirs {
        return Err("seen dirs do not match expected dirs".to_string());
    }

    // Verify original root again before successful return.
    root.verify_visible_root()?;

    Ok(())
}
