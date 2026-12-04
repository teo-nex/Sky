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
    if parent.contains_directory_identity(source)? {
        return Err("private ancestor aliases source".into());
    }
    let result = parent.create_private_child(leaf)?;
    source.verify_visible_root()?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, time::{Instant, SystemTime, UNIX_EPOCH}};

    #[test]
    fn many_private_children_preserve_source_isolation() {
        let temp = std::env::temp_dir().canonicalize().unwrap();
        let temp = local_drive_path(&temp).unwrap();
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let fixture = temp.join(format!("sky-private-parents-{}-{nonce}", std::process::id()));
        fs::create_dir(&fixture).unwrap();
        let source_path = fixture.join("source");
        fs::create_dir(&source_path).unwrap();
        let source = Root::open(&source_path).unwrap();
        let mut parent = fixture.join("private");
        for _ in 0..12 { parent = parent.join("d"); }
        fs::create_dir_all(&parent).unwrap();
        {
            let pinned = Root::open(&parent).unwrap();
            let ancestor = Root::open(&fixture).unwrap();
            assert!(pinned.contains_directory_identity(&pinned).unwrap());
            assert!(pinned.contains_directory_identity(&ancestor).unwrap());
            assert!(!pinned.contains_directory_identity(&source).unwrap());
            assert!(create(&ancestor, &parent.join("forbidden")).is_err());
            assert!(!parent.join("forbidden").exists());
            assert!(fs::rename(&parent, parent.with_extension("moved")).is_err());
        }
        let started = Instant::now();
        for index in 0..128 {
            let child = create(&source, &parent.join(format!("child{index}"))).unwrap();
            child.verify_private_acl().unwrap();
        }
        eprintln!("private_children_128_ms={}", started.elapsed().as_millis());
        assert!(create(&source, &source_path.join("forbidden")).is_err());
        assert!(!source_path.join("forbidden").exists());
        drop(source);
        fs::remove_dir_all(fixture).unwrap();
    }
}
