// SPDX-License-Identifier: MPL-2.0
use crate::native_fs::{Root, local_drive_path};
use std::path::Path;

pub fn validate_lexical_path(path: &Path) -> Result<(&str, &str), String> {
    let path = local_drive_path(path)?;
    let raw = path.to_str().ok_or("invalid Unicode private path")?;
    if !path.is_absolute() || raw.contains('\0') || raw.ends_with(['\\', '/']) {
        return Err("private path requires canonical local absolute path".into());
    }
    if raw
        .split(['\\', '/'])
        .skip(1)
        .any(|s| s.is_empty() || s == "." || s == "..")
    {
        return Err("noncanonical private path".into());
    }
    let leaf = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or("private path leaf absent")?;
    Ok((raw, leaf))
}
pub fn create(source: &Root, private: &Path) -> Result<Root, String> {
    validate_lexical_path(private)?;
    let normalized: std::path::PathBuf = local_drive_path(private)?.components().collect();
    let private = normalized.as_path();
    let leaf = private
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or("private leaf absent")?;
    source.verify_visible_root()?;
    let source_text = source.path.to_string_lossy().to_lowercase();
    let private_text = private.to_string_lossy().to_lowercase();
    if private_text == source_text
        || private_text.starts_with(&(source_text.clone() + "\\"))
        || source_text.starts_with(&(private_text + "\\"))
    {
        return Err("private path overlaps source".into());
    }
    let parent = Root::open(private.parent().ok_or("private parent absent")?)?;
    // Root opens pin all ancestors. Compare identities to catch case/8.3 aliases
    // of the original source directory before any private directory is created.
    for ancestor in private
        .parent()
        .unwrap()
        .ancestors()
        .filter(|p| p.file_name().is_some())
    {
        let root = Root::open(ancestor)?;
        if root.dev == source.dev && root.inode == source.inode {
            return Err("private ancestor aliases source".into());
        }
    }
    let result = parent.create_private_child(leaf)?;
    source.verify_visible_root()?;
    Ok(result)
}
