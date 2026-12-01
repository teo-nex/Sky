// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

//! Small JSON/file helpers shared by the draft `sky-rs` launcher.

use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use sky::json::{self, JsonValue};

pub fn s(value: impl Into<String>) -> JsonValue {
    JsonValue::String(value.into())
}

pub fn n(value: u64) -> JsonValue {
    JsonValue::Number(value.to_string())
}

pub fn strings(values: &[String]) -> JsonValue {
    JsonValue::Array(values.iter().map(|v| s(v.clone())).collect())
}

pub fn obj(fields: Vec<(&str, JsonValue)>) -> JsonValue {
    JsonValue::Object(fields.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

fn is_link_or_reparse(meta: &fs::Metadata) -> bool {
    let symlink = meta.file_type().is_symlink();
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        symlink || meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        symlink
    }
}

/// Rejects every visible symlink/reparse component in `path`, including
/// ancestors. Missing leaves are allowed because callers use this before
/// creation; existing symlink leaves are never followed by the operations here.
/// This is pathname validation for launcher-owned locations, not a race-proof
/// openat/openat2-style resolver.
pub(crate) fn reject_symlink_components(path: &Path) -> Result<(), String> {
    let mut current = Some(path);
    while let Some(part) = current {
        match fs::symlink_metadata(part) {
            Ok(meta) if is_link_or_reparse(&meta) => {
                return Err(format!(
                    "'{}' must not be a symlink or reparse point",
                    part.display()
                ));
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("cannot stat '{}': {e}", part.display())),
        }
        current = part.parent();
    }
    Ok(())
}

fn require_real_dir(path: &Path) -> Result<(), String> {
    reject_symlink_components(path)?;
    let meta = fs::symlink_metadata(path)
        .map_err(|e| format!("cannot stat directory '{}': {e}", path.display()))?;
    if !meta.is_dir() {
        return Err(format!("'{}' is not an ordinary directory", path.display()));
    }
    Ok(())
}

fn random_suffix() -> Result<String, String> {
    let mut random = [0u8; 8];
    sky::secutil::fill_random(&mut random).map_err(|_| "Cannot allocate temporary name")?;
    Ok(random.iter().map(|b| format!("{b:02x}")).collect())
}

pub fn opt_s(value: Option<&str>) -> JsonValue {
    value.map(|v| s(v)).unwrap_or(JsonValue::Null)
}

pub fn set_field(object: &mut JsonValue, key: &str, value: JsonValue) {
    let JsonValue::Object(fields) = object else {
        unreachable!("launcher result must be an object");
    };
    if let Some((_, previous)) = fields.iter_mut().find(|(name, _)| name == key) {
        *previous = value;
    } else {
        fields.push((key.into(), value));
    }
}

pub fn parse_json(text: &str) -> Result<JsonValue, String> {
    json::parse_control(text).map_err(|e| format!("invalid JSON: {e}"))
}

pub fn read_text(path: &Path, max: usize) -> Result<String, String> {
    reject_symlink_components(path)?;
    let meta = fs::symlink_metadata(path)
        .map_err(|e| format!("cannot stat '{}': {e}", path.display()))?;
    if !meta.file_type().is_file() || meta.file_type().is_symlink() {
        return Err(format!("'{}' must be an ordinary file", path.display()));
    }
    if meta.len() > max as u64 {
        return Err(format!("'{}' exceeds {} bytes", path.display(), max));
    }
    let bytes = fs::read(path).map_err(|e| format!("cannot read '{}': {e}", path.display()))?;
    String::from_utf8(bytes).map_err(|_| format!("'{}' is not UTF-8", path.display()))
}

/// Reads an operator-managed directory entry independently of worker path policy.
pub fn read_operator_file(path: &Path, max: usize) -> Result<Option<(Vec<u8>, u32)>, String> {
    Ok(read_operator_handle(path, max)?.map(|(_, bytes, mode)| (bytes, mode)))
}

fn read_operator_handle(path: &Path, max: usize) -> Result<Option<(fs::File, Vec<u8>, u32)>, String> {
    reject_symlink_components(path)?;
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => (),
        Ok(_) => return Err(format!("'{}' must be an ordinary file", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.to_string()),
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        use std::os::unix::fs::OpenOptionsExt;
        use rustix::fs::OFlags;
        options.custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32);
    }
    let file = options.open(path).map_err(|e| e.to_string())?;
    let meta = file.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err(format!("'{}' must be an ordinary file", path.display()));
    }
    if meta.len() > max as u64 {
        return Err(format!("'{}' exceeds {max} bytes", path.display()));
    }
    let mut bytes = Vec::new();
    (&file).take(max as u64 + 1).read_to_end(&mut bytes).map_err(|error| error.to_string())?;
    if bytes.len() > max {
        return Err(format!("'{}' exceeds {max} bytes", path.display()));
    }
    reject_symlink_components(path)?;
    #[cfg(unix)]
    let mode = {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o777
    };
    #[cfg(not(unix))]
    let mode = 0o600;
    Ok(Some((file, bytes, mode)))
}

/// Publishes operator settings only if the previous content still matches.
pub fn write_operator_file(
    path: &Path,
    bytes: &[u8],
    expected_sha: Option<&str>,
    max: usize,
    new_mode: u32,
) -> Result<(), String> {
    if bytes.len() > max {
        return Err(format!("'{}' exceeds {max} bytes", path.display()));
    }
    let Some(expected) = expected_sha else {
        return write_new(path, bytes, new_mode);
    };
    let parent = path.parent().ok_or("Invalid settings destination")?;
    require_real_dir(parent)?;
    let current = || -> Result<(u32, sky::file_xattrs::FileXattrs), String> {
        let (file, previous, mode) = read_operator_handle(path, max)?.ok_or("Settings disappeared")?;
        if sky::sha256::hex(&previous) != expected {
            return Err("Settings changed during registration; retry".into());
        }
        Ok((mode, sky::file_xattrs::FileXattrs::read(&file)?))
    };
    let previous = current()?;
    let staged = stage_file(parent, bytes, previous.0, true, Some(&previous.1))?;
    let result = (|| {
        if current()? != previous {
            return Err("Settings metadata changed during registration; retry".into());
        }
        fs::rename(&staged, path).map_err(|error| error.to_string())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&staged);
    }
    result
}

pub fn remove_operator_file(path: &Path, expected_sha: &str, max: usize) -> Result<(), String> {
    let (bytes, _) = read_operator_file(path, max)?.ok_or("Managed file disappeared")?;
    if sky::sha256::hex(&bytes) != expected_sha {
        return Err("Managed file changed; review it before removal".into());
    }
    fs::remove_file(path).map_err(|error| error.to_string())
}

pub fn read_json(path: &Path, max: usize) -> Result<JsonValue, String> {
    parse_json(&read_text(path, max)?)
}

pub fn save_json(path: &Path, value: &JsonValue) -> Result<(), String> {
    let mut data = json::stringify(value).into_bytes();
    data.push(b'\n');
    write_new(path, &data, 0o600)
}

/// Same as `save_json`, without fsyncing. Use only for disposable per-run inputs.
pub fn save_json_unsynced(path: &Path, value: &JsonValue) -> Result<(), String> {
    let mut data = json::stringify(value).into_bytes();
    data.push(b'\n');
    write_new_unsynced(path, &data, 0o600)
}

fn stage_file(parent: &Path, bytes: &[u8], mode: u32, sync: bool, attrs: Option<&sky::file_xattrs::FileXattrs>) -> Result<PathBuf, String> {
    for _ in 0..8 {
        let temporary = parent.join(format!(".sky-stage-{}", random_suffix()?));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            // Keep the incomplete staging file owner-only; the requested mode
            // is applied with fchmod only after all bytes are written.
            options.mode(0o600);
        }
        let mut file = match options.open(&temporary) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(format!(
                    "cannot create temporary file in '{}': {e}",
                    parent.display()
                ));
            }
        };
        let written = (|| {
            file.write_all(bytes)
                .map_err(|e| format!("cannot write '{}': {e}", temporary.display()))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                file.set_permissions(fs::Permissions::from_mode(mode & 0o777))
                    .map_err(|e| format!("cannot chmod '{}': {e}", temporary.display()))?;
            }
            #[cfg(not(unix))]
            let _ = mode;
            if let Some(attrs) = attrs {
                attrs.copy_to_stage(&file)?;
            }
            if sync {
                file.sync_all()
                    .map_err(|e| format!("cannot sync '{}': {e}", temporary.display()))?;
            }
            Ok(())
        })();
        drop(file);
        if let Err(error) = written {
            let _ = fs::remove_file(&temporary);
            return Err(error);
        }
        return Ok(temporary);
    }
    Err("Cannot allocate temporary file".into())
}

/// Creates a new file atomically and never overwrites an existing destination.
/// The complete file is staged beside its destination and then published with a
/// hard-link operation. Like `rename-no-replace`, that operation is atomic and
/// fails for any existing destination, including a dangling symlink; unlike the
/// replace-capable `atomic_rename` helper it preserves `create_new` semantics.
pub fn write_new(path: &Path, bytes: &[u8], mode: u32) -> Result<(), String> {
    write_new_inner(path, bytes, mode, true)
}

/// Same atomic publish as write_new, but does not fsync the staged bytes.
/// Use only for disposable run artifacts whose loss on a crash is harmless.
pub fn write_new_unsynced(path: &Path, bytes: &[u8], mode: u32) -> Result<(), String> {
    write_new_inner(path, bytes, mode, false)
}

/// Snapshot-only direct create: the destination is a fresh path in a
/// caller-validated disposable run directory, so staging plus hard-link
/// publication only adds syscalls. O_EXCL still refuses an existing entry.
pub fn write_new_snapshot(path: &Path, bytes: &[u8], mode: u32) -> Result<(), String> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .map_err(|e| format!("cannot create '{}': {e}", path.display()))?;
    file.write_all(bytes)
        .map_err(|e| format!("cannot write '{}': {e}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(mode & 0o777))
            .map_err(|e| format!("cannot chmod '{}': {e}", path.display()))?;
    }
    #[cfg(not(unix))]
    let _ = mode;
    Ok(())
}

fn write_new_inner(path: &Path, bytes: &[u8], mode: u32, sync: bool) -> Result<(), String> {
    let parent = path.parent().ok_or("Invalid file destination")?;
    if path.file_name().is_none() {
        return Err("Invalid file destination".into());
    }
    require_real_dir(parent)?;
    let temporary = stage_file(parent, bytes, mode, sync, None)?;
    let published = fs::hard_link(&temporary, path)
        .map_err(|e| format!("cannot create '{}': {e}", path.display()));
    let _ = fs::remove_file(&temporary);
    published
}

pub fn set_mode(path: &Path, mode: u32) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        reject_symlink_components(path)?;
        fs::set_permissions(path, fs::Permissions::from_mode(mode & 0o777))
            .map_err(|e| format!("cannot chmod '{}': {e}", path.display()))?;
    }
    #[cfg(not(unix))]
    let _ = (path, mode);
    Ok(())
}

pub fn ensure_dir(path: &Path, mode: u32) -> Result<(), String> {
    reject_symlink_components(path)?;
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => return Ok(()),
        Ok(_) => return Err(format!("'{}' exists and is not a directory", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("cannot stat '{}': {e}", path.display())),
    }
    fs::create_dir_all(path).map_err(|e| format!("cannot create '{}': {e}", path.display()))?;
    // A pre-existing/racing link must never be treated as the created directory.
    reject_symlink_components(path)?;
    let meta = fs::symlink_metadata(path)
        .map_err(|e| format!("cannot stat '{}': {e}", path.display()))?;
    if !meta.is_dir() {
        return Err(format!("'{}' exists and is not a directory", path.display()));
    }
    set_mode(path, mode)
}

#[cfg(any(windows, test))]
pub fn windows_owner_sid(csv: &[u8]) -> Result<&str, String> {
    let field = csv.rsplit(|byte| *byte == b',').next().unwrap_or_default();
    let sid = std::str::from_utf8(field)
        .map_err(|_| "Invalid Windows owner SID")?
        .trim()
        .trim_matches('"');
    let valid = sid.strip_prefix("S-1-").is_some_and(|parts| {
        parts.split('-').all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
    });
    if valid {
        Ok(sid)
    } else {
        Err("Invalid Windows owner SID".into())
    }
}

#[cfg(test)]
#[test]
fn windows_owner_sid_ignores_non_utf8_account_name() {
    assert_eq!(windows_owner_sid(b"\"users\\\x96\x97\",\"S-1-5-21-66\"\r\n").unwrap(), "S-1-5-21-66");
    assert!(windows_owner_sid(b"a,\"S-1-5-\"").is_err());
}

pub fn get_str<'a>(value: &'a JsonValue, key: &str) -> Option<&'a str> {
    value.get(key).and_then(JsonValue::as_str)
}

pub fn require_str(value: &JsonValue, key: &str) -> Result<String, String> {
    get_str(value, key)
        .map(str::to_string)
        .ok_or_else(|| format!("missing string '{key}'"))
}

/// Minimal temporary directory with random suffix and owner-only mode.
/// Removed recursively on drop. Unlike the `tempfile` crate this does not
/// retry forever: a few collisions or a hostile pre-created entry are errors.
pub struct TempDir(std::path::PathBuf);

impl TempDir {
    pub fn new_in(parent: &Path) -> Result<Self, String> {
        require_real_dir(parent)?;
        for _ in 0..8 {
            let suffix = random_suffix()?;
            let path = parent.join(format!("sky-tmp-{suffix}"));
            match fs::create_dir(&path) {
                Ok(()) => {
                    set_mode(&path, 0o700)?;
                    return Ok(TempDir(path));
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(format!("cannot create temporary directory: {e}")),
            }
        }
        Err("Cannot allocate temporary directory".into())
    }

    pub fn new() -> Result<Self, String> {
        // Some platforms expose /tmp through a compatibility symlink. Use the
        // canonical parent so the no-link boundary check cannot be bypassed or
        // rejected merely because of that system-level alias.
        let parent = std::env::temp_dir()
            .canonicalize()
            .map_err(|e| format!("cannot resolve temporary directory: {e}"))?;
        Self::new_in(&parent)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Renames `from` onto `to`, replacing an existing destination. Both endpoint
/// paths are constrained to non-link components first; rename itself does not
/// follow a leaf link, but following a linked parent would publish outside the
/// intended credential directory.
pub fn atomic_rename(from: &Path, to: &Path) -> Result<(), String> {
    reject_symlink_components(from).map_err(|_| "Cannot publish credentials")?;
    reject_symlink_components(to).map_err(|_| "Cannot publish credentials")?;
    fs::rename(from, to).map_err(|_| "Cannot publish credentials".into())
}

/// Free bytes available to the current user on the volume containing `path`.
pub fn available_space(path: &Path) -> Result<u64, String> {
    reject_symlink_components(path)?;
    #[cfg(unix)]
    {
        let stats = rustix::fs::statfs(path).map_err(|_| "cannot measure volume".to_string())?;
        #[cfg(target_os = "macos")]
        let unit = stats.f_bsize as u64;
        #[cfg(not(target_os = "macos"))]
        let unit = stats.f_frsize as u64;
        Ok(stats.f_bavail.saturating_mul(unit))
    }
    #[cfg(windows)]
    {
        sky::winffi::available_space(path)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        Err("cannot measure volume on this platform".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn test_root(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let root = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("sky-rs-util-{label}-{}-{nanos}", std::process::id()));
        fs::create_dir(&root).unwrap();
        root
    }

    #[test]
    fn write_new_is_no_clobber_and_leaves_no_stage() {
        let root = test_root("write-new");
        let target = root.join("config.json");
        write_new(&target, b"first", 0o600).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"first");
        assert!(write_new(&target, b"second", 0o600).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"first");
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&target).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn write_new_unsynced_publishes_content_and_mode_without_stage() {
        let root = test_root("write-new-unsynced");
        let target = root.join("snapshot.txt");
        write_new_unsynced(&target, b"snapshot", 0o644).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"snapshot");
        assert!(write_new_unsynced(&target, b"again", 0o644).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"snapshot");
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&target).unwrap().permissions().mode() & 0o777,
                0o644
            );
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn write_new_rejects_dangling_target_and_linked_parent() {
        use std::os::unix::fs::symlink;

        let root = test_root("write-links");
        let dangling = root.join("dangling-target");
        symlink(root.join("missing"), &dangling).unwrap();
        assert!(write_new(&dangling, b"data", 0o600).is_err());
        assert!(
            fs::symlink_metadata(&dangling)
                .unwrap()
                .file_type()
                .is_symlink()
        );

        let outside = root.join("outside");
        fs::create_dir(&outside).unwrap();
        let linked_parent = root.join("linked-parent");
        symlink(&outside, &linked_parent).unwrap();
        assert!(write_new(&linked_parent.join("file"), b"data", 0o600).is_err());
        assert!(!outside.join("file").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn ensure_dir_rejects_leaf_and_ancestor_symlinks() {
        use std::os::unix::fs::symlink;

        let root = test_root("ensure-links");
        let outside = root.join("outside");
        fs::create_dir(&outside).unwrap();
        let leaf = root.join("leaf-link");
        symlink(&outside, &leaf).unwrap();
        assert!(ensure_dir(&leaf, 0o700).is_err());

        let real_parent = root.join("real-parent");
        fs::create_dir(&real_parent).unwrap();
        let linked_ancestor = real_parent.join("linked-ancestor");
        symlink(&outside, &linked_ancestor).unwrap();
        assert!(ensure_dir(&linked_ancestor.join("child"), 0o700).is_err());
        assert!(!outside.join("child").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn tempdir_and_atomic_rename_reject_linked_parents() {
        use std::os::unix::fs::symlink;

        let root = test_root("temp-links");
        let outside = root.join("outside");
        fs::create_dir(&outside).unwrap();
        let linked = root.join("linked");
        symlink(&outside, &linked).unwrap();
        assert!(TempDir::new_in(&linked).is_err());

        let source = root.join("source");
        fs::write(&source, b"credentials").unwrap();
        assert!(atomic_rename(&source, &linked.join("target")).is_err());
        assert!(!outside.join("target").exists());
        assert_eq!(fs::read(&source).unwrap(), b"credentials");

        let destination = root.join("destination");
        fs::write(&destination, b"old").unwrap();
        atomic_rename(&source, &destination).unwrap();
        assert_eq!(fs::read(&destination).unwrap(), b"credentials");
        assert!(!source.exists());
        let _ = fs::remove_dir_all(&root);
    }
}
