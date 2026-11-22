// SPDX-License-Identifier: MPL-2.0
use crate::native_fs::Root;
use std::collections::BTreeSet;
pub(crate) fn verify(
    root: &Root,
    files: &BTreeSet<String>,
    dirs: &BTreeSet<String>,
) -> Result<(), String> {
    if files.len().saturating_add(dirs.len()) > 8192 {
        return Err("private tree limit".into());
    }
    for path in files {
        crate::contract::validate_path_syntax(path, false)?;
    }
    for path in dirs {
        crate::contract::validate_private_directory_path(path)?;
    }
    root.verify_private_acl()?;
    let mut seen_files = BTreeSet::new();
    let mut seen_dirs = BTreeSet::new();
    let mut stack = vec![String::new()];
    let mut walked = 0;
    while let Some(relative) = stack.pop() {
        let pinned = if relative.is_empty() {
            None
        } else {
            let path: std::path::PathBuf = root.path.join(&relative).components().collect();
            let dir = Root::open(&path)?;
            dir.verify_private_acl()?;
            Some(dir)
        };
        let dir = pinned.as_ref().unwrap_or(root);
        for name in dir.directory_names()? {
            walked += 1;
            if walked > 8192 {
                return Err("private tree walked limit".into());
            }
            let entry = if relative.is_empty() {
                name
            } else {
                format!("{relative}/{name}")
            };
            if dirs.contains(&entry) {
                let path: std::path::PathBuf = root.path.join(&entry).components().collect();
                let child = Root::open(&path)?;
                child.verify_private_acl()?;
                if !seen_dirs.insert(entry.clone()) {
                    return Err("duplicate private directory".into());
                }
                stack.push(entry);
            } else if files.contains(&entry) {
                root.read(&entry, 4_194_304)?
                    .ok_or("expected private file absent")?;
                if !seen_files.insert(entry) {
                    return Err("duplicate private file".into());
                }
            } else {
                return Err("unexpected private entry".into());
            }
        }
        dir.verify_visible_root()?;
    }
    root.verify_private_acl()?;
    if &seen_files != files || &seen_dirs != dirs {
        return Err("private tree set mismatch".into());
    }
    Ok(())
}
