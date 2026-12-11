// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use crate::native_fs::Root;
use std::ffi::CString;
use std::fs::File;
use std::os::unix::fs::MetadataExt;
use std::os::unix::io::AsRawFd;
use std::path::Path;

#[cfg(target_os = "macos")]
type Mode = u16;
#[cfg(target_os = "linux")]
type Mode = u32;

#[cfg(any(target_os = "macos", target_os = "linux"))]
unsafe extern "C" {
    fn mkdirat(fd: std::ffi::c_int, path: *const std::ffi::c_char, mode: Mode) -> std::ffi::c_int;
}

/// Pure lexical validator for absolute private paths.
///
/// Rejects non-absolute paths, root '/', trailing slashes, empty segments,
/// '.' or '..' components, and interior NUL bytes.
pub fn validate_lexical_path(path: &Path) -> Result<(&str, &str), String> {
    if !path.is_absolute() {
        return Err(format!(
            "private path '{}' must be absolute",
            path.display()
        ));
    }
    let path_str = path
        .to_str()
        .ok_or_else(|| format!("private path '{}' must be valid UTF-8", path.display()))?;
    if path_str.contains('\0') {
        return Err("private path must not contain NUL byte".to_string());
    }
    if path_str == "/" {
        return Err("root path '/' is invalid for private directory".to_string());
    }
    if !path_str.starts_with('/') {
        return Err("private path must start with '/'".to_string());
    }
    if path_str.ends_with('/') {
        return Err(format!(
            "private path '{}' must not contain trailing slash",
            path_str
        ));
    }
    let segments: Vec<&str> = path_str[1..].split('/').collect();
    if segments.is_empty() {
        return Err("private path has no components".to_string());
    }
    for seg in &segments {
        if seg.is_empty() {
            return Err(
                "private path must not contain empty segments or duplicate slashes".to_string(),
            );
        }
        if *seg == "." {
            return Err("private path must not contain '.' components".to_string());
        }
        if *seg == ".." {
            return Err("private path must not contain '..' components".to_string());
        }
    }
    let leaf = *segments
        .last()
        .ok_or_else(|| "private path has no leaf component".to_string())?;
    Ok((path_str, leaf))
}

/// Creates a new private state directory pinned under a validated parent.
///
/// Ensures strict isolation from source, validates ancestor chains,
/// verifies root descriptors, sets permission 0700, and returns the new Root.
pub fn create(source: &Root, private: &Path) -> Result<Root, String> {
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = source;
        let _ = private;
        return Err("private_state allocator is only supported on macOS".to_string());
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        // 1. Initial source verification gate
        source.verify_visible_root()?;

        // 2. Strict lexical path validation
        let (_path_str, leaf) = validate_lexical_path(private)?;

        // Lexical containment check against source
        if private.starts_with(&source.path) || source.path.starts_with(private) {
            return Err(format!(
                "private path '{}' must not contain or be contained within source '{}'",
                private.display(),
                source.path.display()
            ));
        }

        // 3. Existing private path check: reject existing path including dangling symlinks
        match std::fs::symlink_metadata(private) {
            Ok(_) => {
                return Err(format!(
                    "private path '{}' already exists",
                    private.display()
                ));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // NotFound permits create attempt
            }
            Err(e) => {
                return Err(format!("failed to check private path existence: {}", e));
            }
        }

        // 4. Validate parent and walk all ancestors safely
        let parent = private
            .parent()
            .ok_or_else(|| format!("private path '{}' has no parent", private.display()))?;

        for ancestor in parent.ancestors() {
            let meta = std::fs::symlink_metadata(ancestor).map_err(|e| {
                format!("failed to inspect ancestor '{}': {}", ancestor.display(), e)
            })?;
            if !meta.is_dir() {
                return Err(format!(
                    "ancestor '{}' is not a directory",
                    ancestor.display()
                ));
            }
            if meta.file_type().is_symlink() {
                return Err(format!("ancestor '{}' is a symlink", ancestor.display()));
            }
            if meta.dev() == source.dev && meta.ino() == source.inode {
                return Err(format!(
                    "ancestor '{}' matches source directory identity",
                    ancestor.display()
                ));
            }
        }

        // 5. Open and pin immediate parent directory with ANYnofollow
        let parent_root = Root::open(parent)?;
        if parent_root.dev == source.dev && parent_root.inode == source.inode {
            return Err(format!(
                "parent directory '{}' matches source directory identity",
                parent.display()
            ));
        }

        // 6. Parent verification gate immediately before create
        parent_root.verify_visible_root()?;

        // 7. mkdirat syscall with mode 0700 on Darwin
        let leaf_c = CString::new(leaf)
            .map_err(|e| format!("leaf component contains interior NUL: {}", e))?;

        // SAFETY:
        // 1. `raw_parent_fd` is a valid open file descriptor owned by `parent_root`.
        // 2. `leaf_c` is a valid null-terminated CString with no interior NUL bytes.
        // 3. `mode` is passed as 0o700 (owner read/write/search only).
        let raw_parent_fd = parent_root.fd.as_raw_fd();
        let ret = unsafe { mkdirat(raw_parent_fd, leaf_c.as_ptr(), 0o700) };
        if ret < 0 {
            let err = std::io::Error::last_os_error();
            return Err(format!(
                "mkdirat failed for '{}': {}",
                private.display(),
                err
            ));
        }

        // 8. Parent and source verification after create
        parent_root.verify_visible_root()?;
        source.verify_visible_root()?;

        // 9. Open new private Root via accepted Root::open
        let private_root = Root::open(private)?;

        // 10. Metadata inspection via safe OWNED duplicate fd
        let cloned_fd = private_root
            .fd
            .try_clone()
            .map_err(|e| format!("failed to clone private root descriptor: {}", e))?;
        let file = File::from(cloned_fd);
        let meta = file
            .metadata()
            .map_err(|e| format!("failed to read private root metadata: {}", e))?;

        if !meta.is_dir() {
            return Err(format!(
                "created private path '{}' is not a directory",
                private.display()
            ));
        }

        if meta.dev() != private_root.dev || meta.ino() != private_root.inode {
            return Err(format!(
                "private root identity drift: expected dev={}, ino={}; got dev={}, ino={}",
                private_root.dev,
                private_root.inode,
                meta.dev(),
                meta.ino()
            ));
        }

        let mode = meta.mode() as u32 & 0o777;
        if mode != 0o700 {
            return Err(format!(
                "private root '{}' mode is {:04o}, expected 0700",
                private.display(),
                mode
            ));
        }

        // 11. Final visible gates before return
        parent_root.verify_visible_root()?;
        source.verify_visible_root()?;
        private_root.verify_visible_root()?;

        Ok(private_root)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn test_lexical_path_rejections() {
        // Relative paths must be rejected
        assert!(validate_lexical_path(Path::new("relative/path")).is_err());
        assert!(validate_lexical_path(Path::new("foo")).is_err());

        // Root '/' alone must be rejected
        assert!(validate_lexical_path(Path::new("/")).is_err());

        // Trailing slash must be rejected
        assert!(validate_lexical_path(Path::new("/tmp/dir/")).is_err());

        // Empty segments or double slashes must be rejected
        assert!(validate_lexical_path(Path::new("//tmp/dir")).is_err());
        assert!(validate_lexical_path(Path::new("/tmp//dir")).is_err());

        // Dot '.' components must be rejected
        assert!(validate_lexical_path(Path::new("/tmp/./dir")).is_err());
        assert!(validate_lexical_path(Path::new("/.")).is_err());
        assert!(validate_lexical_path(Path::new("/tmp/.")).is_err());

        // Dot-dot '..' components must be rejected
        assert!(validate_lexical_path(Path::new("/tmp/../dir")).is_err());
        assert!(validate_lexical_path(Path::new("/..")).is_err());
        assert!(validate_lexical_path(Path::new("/tmp/..")).is_err());

        // Empty path
        assert!(validate_lexical_path(Path::new("")).is_err());
    }

    #[test]
    fn test_lexical_path_success() {
        let (full1, leaf1) = validate_lexical_path(Path::new("/tmp/my_private_dir"))
            .expect("valid path should succeed");
        assert_eq!(full1, "/tmp/my_private_dir");
        assert_eq!(leaf1, "my_private_dir");

        let (full2, leaf2) = validate_lexical_path(Path::new("/var/folders/sub/state"))
            .expect("valid nested path should succeed");
        assert_eq!(full2, "/var/folders/sub/state");
        assert_eq!(leaf2, "state");

        let (full3, leaf3) =
            validate_lexical_path(Path::new("/isolated")).expect("valid root child should succeed");
        assert_eq!(full3, "/isolated");
        assert_eq!(leaf3, "isolated");
    }
}
