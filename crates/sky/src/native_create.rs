// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use std::borrow::Cow;
use std::ffi::CString;
use std::ffi::c_char;
use std::ffi::c_int;
use std::fs::File;
use std::io::Write;
use std::os::unix::fs::MetadataExt;
use std::os::unix::io::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use crate::contract::validate_path_syntax;
use crate::native_fs::{FileSnapshot, Root};
use crate::sha256;

#[cfg(target_os = "macos")]
const O_RDONLY: c_int = 0x0000;
#[cfg(target_os = "macos")]
const O_RDWR: c_int = 0x0002;
#[cfg(target_os = "macos")]
const O_NONBLOCK: c_int = 0x0004;
#[cfg(target_os = "macos")]
const O_CREAT: c_int = 0x0200;
#[cfg(target_os = "macos")]
const O_EXCL: c_int = 0x0800;
#[cfg(target_os = "macos")]
const O_NOFOLLOW: c_int = 0x0100;
#[cfg(target_os = "macos")]
const O_DIRECTORY: c_int = 0x0010_0000;
#[cfg(target_os = "macos")]
const O_CLOEXEC: c_int = 0x0100_0000;
#[cfg(target_os = "macos")]
const RENAME_EXCL: c_int = 0x0000_0004;

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn openat(dirfd: c_int, path: *const c_char, flags: c_int, ...) -> c_int;
    fn renameatx_np(
        fromfd: c_int,
        from: *const c_char,
        tofd: c_int,
        to: *const c_char,
        flags: c_int,
    ) -> c_int;
    fn unlinkat(dirfd: c_int, path: *const c_char, flags: c_int) -> c_int;
    fn fchmod(fd: c_int, mode: u16) -> c_int;
}

#[cfg(target_os = "linux")]
use crate::linux_posix::{
    O_CLOEXEC, O_CREAT, O_DIRECTORY, O_EXCL, O_NOFOLLOW, O_NONBLOCK, O_RDONLY, O_RDWR, RENAME_EXCL,
    fchmod, openat, renameatx_np, unlinkat,
};

const MAX_CREATE_LIMIT: usize = 4_194_304;
type SyncParent = fn(BorrowedFd<'_>) -> rustix::io::Result<()>;
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(1);

impl Root {
    /// Public creation primitive creating a new file in an EXISTING parent directory.
    pub fn create(&self, path: &str, bytes: &[u8], mode: u32) -> Result<FileSnapshot, String> {
        self.create_preserving_xattrs(path, bytes, mode, None)
    }

    pub fn create_recorded(
        &self,
        path: &str,
        bytes: &[u8],
        mode: u32,
    ) -> Result<crate::source_metadata::PublishedFile, String> {
        let mut metadata = None;
        let snapshot = self.create_with(path, bytes, mode, |stage| {
            metadata = Some(crate::source_metadata::SourceMetadata::read(stage)?);
            Ok(())
        })?;
        Ok(crate::source_metadata::PublishedFile {
            snapshot,
            metadata: metadata.expect("create published the verified stage"),
        })
    }

    /// Restore a deleted publication with the captured attributes applied before rename.
    pub fn create_preserving_xattrs(
        &self,
        path: &str,
        bytes: &[u8],
        mode: u32,
        attrs: Option<&crate::file_xattrs::FileXattrs>,
    ) -> Result<FileSnapshot, String> {
        self.create_with(path, bytes, mode, |file| match attrs {
            Some(attrs) => attrs.copy_to_stage(file),
            None => Ok(()),
        })
    }

    pub fn create_preserving_metadata(
        &self,
        path: &str,
        bytes: &[u8],
        mode: u32,
        metadata: &crate::source_metadata::SourceMetadata,
    ) -> Result<FileSnapshot, String> {
        self.create_with(path, bytes, mode, |file| metadata.copy_to_stage(file))
    }

    fn create_with(
        &self,
        path: &str,
        bytes: &[u8],
        mode: u32,
        set_metadata: impl FnOnce(&File) -> Result<(), String>,
    ) -> Result<FileSnapshot, String> {
        if bytes.len() > MAX_CREATE_LIMIT {
            return Err(format!(
                "bytes length {} exceeds maximum limit {}",
                bytes.len(),
                MAX_CREATE_LIMIT
            ));
        }

        if mode > 0o777 {
            return Err(format!("mode {:o} exceeds octal 0777", mode));
        }
        if (mode & 0o400) == 0 {
            return Err("mode must include owner-read 0400".to_string());
        }

        validate_path_syntax(path, true)?;

        let segments: Vec<&str> = path.split('/').collect();
        for seg in &segments {
            let seg_lower = seg.to_ascii_lowercase();
            if seg_lower == "agents.md" || seg_lower == "license" {
                return Err(format!("protected path segment '{}' is prohibited", seg));
            }
        }

        self.verify_visible_root()?;

        self.do_create(
            path,
            &segments,
            bytes,
            mode,
            Some(|fd| rustix::fs::fsync(fd)),
            set_metadata,
        )
    }

    fn do_create(
        &self,
        path: &str,
        segments: &[&str],
        bytes: &[u8],
        mode: u32,
        sync_parent: Option<SyncParent>,
        set_metadata: impl FnOnce(&File) -> Result<(), String>,
    ) -> Result<FileSnapshot, String> {
        let (ancestors, leaf_name) = segments.split_at(segments.len() - 1);
        let leaf_name = leaf_name[0];

        let parent = self.open_parent(ancestors)?;
        let parent_fd = parent.as_ref().unwrap_or(&self.fd).as_fd();
        let parent_meta = rustix::fs::fstat(parent_fd)
            .map_err(|e| format!("failed to stat parent directory: {}", e))?;
        let parent_dev = parent_meta.st_dev;
        let parent_ino = parent_meta.st_ino;

        let pid = std::process::id();
        let ts = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let count = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let temp_name = format!(".sky_tmp_{}_{}_{}", pid, ts, count);

        let c_temp = CString::new(temp_name.as_bytes())
            .map_err(|_| "temp name contains NUL byte".to_string())?;

        let flags = O_RDWR | O_CREAT | O_EXCL | O_NOFOLLOW | O_CLOEXEC;
        let initial_mode: c_int = 0o600;

        let raw_temp =
            unsafe { openat(parent_fd.as_raw_fd(), c_temp.as_ptr(), flags, initial_mode) };
        if raw_temp < 0 {
            let err = std::io::Error::last_os_error();
            return Err(format!("failed to create temporary file: {}", err));
        }

        let owned_temp = unsafe { OwnedFd::from_raw_fd(raw_temp) };
        let mut temp_file = File::from(owned_temp);

        let temp_meta = match temp_file.metadata() {
            Ok(m) => m,
            Err(e) => {
                return Err(format!(
                    "failed to stat temporary file (untracked temp at '{}'): {}",
                    temp_name, e
                ));
            }
        };
        let temp_dev = temp_meta.dev();
        let temp_ino = temp_meta.ino();

        let mut published_leaf = false;

        let res = (|| -> Result<FileSnapshot, String> {
            let chmod_res = unsafe { fchmod(temp_file.as_raw_fd(), mode as _) };
            if chmod_res != 0 {
                return Err(format!(
                    "failed to fchmod temporary file: {}",
                    std::io::Error::last_os_error()
                ));
            }

            temp_file
                .write_all(bytes)
                .map_err(|e| format!("failed to write bytes to temp file: {}", e))?;
            set_metadata(&temp_file)?;
            if sync_parent.is_some() {
                temp_file
                    .sync_all()
                    .map_err(|e| format!("failed to sync temp file: {}", e))?;
            }

            self.verify_visible_root()?;
            let check_parent = self.open_parent(ancestors)?;
            let check_meta = rustix::fs::fstat(check_parent.as_ref().unwrap_or(&self.fd))
                .map_err(|e| format!("failed to stat rechecked parent directory: {}", e))?;
            if check_meta.st_dev != parent_dev || check_meta.st_ino != parent_ino {
                return Err("parent directory changed identity before rename".to_string());
            }

            let c_target =
                CString::new(leaf_name).map_err(|_| "target leaf contains NUL byte".to_string())?;

            let rename_res = unsafe {
                renameatx_np(
                    parent_fd.as_raw_fd(),
                    c_temp.as_ptr(),
                    parent_fd.as_raw_fd(),
                    c_target.as_ptr(),
                    RENAME_EXCL,
                )
            };
            if rename_res != 0 {
                let err = std::io::Error::last_os_error();
                return Err(format!("rename failed to create leaf: {}", err));
            }

            published_leaf = true;

            // Verify publication by inode identity instead of re-reading content.
            // The leaf is opened directly from the parent descriptor whose identity
            // was reverified immediately before the rename, so a dev/ino match with
            // the pre-rename temporary file proves the published object is the inode
            // written above. Disposable copies use this identity check and the outer
            // revision comparisons. Durable writes additionally read the published bytes.
            let verify_raw = unsafe {
                openat(
                    parent_fd.as_raw_fd(),
                    c_target.as_ptr(),
                    O_RDONLY | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC,
                    0,
                )
            };
            if verify_raw < 0 {
                let err = std::io::Error::last_os_error();
                return Err(format!("failed to reopen published leaf: {}", err));
            }
            let owned_verify = unsafe { OwnedFd::from_raw_fd(verify_raw) };
            let verify_meta = File::from(owned_verify)
                .metadata()
                .map_err(|e| format!("failed to stat published leaf: {}", e))?;

            if !verify_meta.is_file() {
                return Err("published leaf is not a regular file".to_string());
            }
            if verify_meta.nlink() != 1 {
                return Err("published leaf must be single-link".to_string());
            }
            if (verify_meta.mode() & 0o7000) != 0 {
                return Err("published leaf has special mode bits".to_string());
            }
            if verify_meta.dev() != temp_dev || verify_meta.ino() != temp_ino {
                return Err(format!(
                    "identity drift after create: expected dev={}, ino={}; got dev={}, ino={}",
                    temp_dev,
                    temp_ino,
                    verify_meta.dev(),
                    verify_meta.ino()
                ));
            }
            if (verify_meta.mode() & 0o777) != (mode & 0o777) {
                return Err(format!(
                    "mode drift after create: expected {:o}, got {:o}",
                    mode,
                    verify_meta.mode()
                ));
            }
            if verify_meta.len() != bytes.len() as u64 {
                return Err("size drift after create".to_string());
            }

            let read_snapshot = if sync_parent.is_some() {
                let snapshot = self
                    .read(path, bytes.len())?
                    .ok_or("read after create returned None")?;
                if snapshot.bytes != bytes
                    || snapshot.dev != temp_dev
                    || snapshot.inode != temp_ino
                    || (snapshot.mode & 0o777) != (mode & 0o777)
                {
                    return Err("published file changed during create verification".into());
                }
                snapshot
            } else {
                FileSnapshot {
                    sha256: sha256::hex(bytes),
                    mode: mode & 0o777,
                    dev: temp_dev,
                    inode: temp_ino,
                    bytes: bytes.to_vec(),
                }
            };

            #[cfg(feature = "study-public-inputs")]
            crate::contract::verify_study_public_input(path, &read_snapshot.sha256)?;

            self.verify_visible_root()?;
            let post_parent = self.open_parent(ancestors)?;
            let post_meta = rustix::fs::fstat(post_parent.as_ref().unwrap_or(&self.fd))
                .map_err(|e| format!("failed to stat parent after create verification: {}", e))?;
            if post_meta.st_dev != parent_dev || post_meta.st_ino != parent_ino {
                return Err(
                    "parent directory changed identity after create verification".to_string(),
                );
            }

            if let Some(sync) = sync_parent {
                sync(parent_fd).map_err(|e| {
                    format!("Failed to sync published directory entry '{path}': {e}")
                })?;
            }
            Ok(read_snapshot)
        })();

        match res {
            Ok(snap) => Ok(snap),
            Err(orig_err) => {
                let (cleanup_target, expect_dev, expect_ino) = if published_leaf {
                    (leaf_name, temp_dev, temp_ino)
                } else {
                    (temp_name.as_str(), temp_dev, temp_ino)
                };

                let c_cleanup = CString::new(cleanup_target)
                    .map_err(|_| "cleanup target name contains NUL byte".to_string())?;

                let verify_fd = unsafe {
                    openat(
                        parent_fd.as_raw_fd(),
                        c_cleanup.as_ptr(),
                        O_RDONLY | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC,
                    )
                };

                if verify_fd >= 0 {
                    let owned_vfd = unsafe { OwnedFd::from_raw_fd(verify_fd) };
                    let vfile = File::from(owned_vfd);
                    match vfile.metadata() {
                        Ok(vmeta) => {
                            if vmeta.dev() == expect_dev && vmeta.ino() == expect_ino {
                                let unlink_res = unsafe {
                                    unlinkat(parent_fd.as_raw_fd(), c_cleanup.as_ptr(), 0)
                                };
                                if unlink_res != 0 {
                                    let uerr = std::io::Error::last_os_error();
                                    return Err(format!(
                                        "{}; cleanup unlinkat failed for '{}': {}",
                                        orig_err, cleanup_target, uerr
                                    ));
                                }
                            } else {
                                return Err(format!(
                                    "{}; cleanup refused: identity conflict for recovery location '{}' (expected dev={}, ino={}; got dev={}, ino={})",
                                    orig_err,
                                    cleanup_target,
                                    expect_dev,
                                    expect_ino,
                                    vmeta.dev(),
                                    vmeta.ino()
                                ));
                            }
                        }
                        Err(e) => {
                            return Err(format!(
                                "{}; cleanup stat failed for recovery location '{}': {}",
                                orig_err, cleanup_target, e
                            ));
                        }
                    }
                } else {
                    let err = std::io::Error::last_os_error();
                    if err.raw_os_error() != Some(2) {
                        return Err(format!(
                            "{}; cleanup openat failed for recovery location '{}': {}",
                            orig_err, cleanup_target, err
                        ));
                    }
                }

                if published_leaf {
                    if let Some(sync) = sync_parent {
                        sync(parent_fd).map_err(|e| format!(
                            "{orig_err}; cleanup of published '{path}' could not be made durable: {e}"
                        ))?;
                    }
                }
                Err(orig_err)
            }
        }
    }

    // None means the parent is the already-held root.
    fn open_parent(&self, ancestors: &[&str]) -> Result<Option<OwnedFd>, String> {
        let mut current_fd_holder: Option<OwnedFd> = None;

        for seg in ancestors {
            let parent_raw: RawFd = match &current_fd_holder {
                Some(f) => f.as_raw_fd(),
                None => self.fd.as_raw_fd(),
            };

            let c_seg =
                CString::new(*seg).map_err(|_| format!("segment '{}' contains NUL byte", seg))?;

            let next_raw = unsafe {
                openat(
                    parent_raw,
                    c_seg.as_ptr(),
                    O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC,
                )
            };

            if next_raw < 0 {
                let err = std::io::Error::last_os_error();
                return Err(format!("failed to traverse ancestor '{}': {}", seg, err));
            }

            let next_owned = unsafe { OwnedFd::from_raw_fd(next_raw) };
            current_fd_holder = Some(next_owned);
        }

        Ok(current_fd_holder)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn directory_sync_failure_reverses_published_entry_and_syncs_cleanup() {
        use rustix::fs::{AtFlags, statat};
        use std::sync::atomic::AtomicUsize;
        static SYNCS: AtomicUsize = AtomicUsize::new(0);
        fn fail_after_publication(parent: BorrowedFd<'_>) -> rustix::io::Result<()> {
            let present = statat(parent, "result", AtFlags::SYMLINK_NOFOLLOW);
            match SYNCS.fetch_add(1, Ordering::SeqCst) {
                0 => {
                    assert!(present.is_ok());
                    Err(rustix::io::Errno::IO)
                }
                1 => {
                    assert_eq!(present.unwrap_err(), rustix::io::Errno::NOENT);
                    Ok(())
                }
                _ => panic!("unexpected directory sync"),
            }
        }
        let temp = std::env::temp_dir().join(format!("sky-create-fsync-{}", std::process::id()));
        fs::create_dir(&temp).unwrap();
        let base = fs::canonicalize(&temp).unwrap();
        fs::create_dir(base.join("sub")).unwrap();
        let root = Root::open(&base).unwrap();
        let err = root
            .do_create(
                "sub/result",
                &["sub", "result"],
                b"verified",
                0o644,
                Some(fail_after_publication),
                |_| Ok(()),
            )
            .unwrap_err();
        assert!(err.contains("sync published directory entry"));
        assert_eq!(SYNCS.load(Ordering::SeqCst), 2);
        assert!(root.read("sub/result", 64).unwrap().is_none());
        fs::remove_dir_all(&temp).unwrap();
    }

    #[test]
    fn test_native_create_success_and_exclusive_collision() {
        let temp_dir = std::env::temp_dir().join(format!(
            "sky_test_native_create_basic_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&temp_dir).unwrap();
        let canonical_root = fs::canonicalize(&temp_dir).unwrap();

        let sub = canonical_root.join("sub");
        fs::create_dir_all(&sub).unwrap();

        let root = Root::open(&canonical_root).unwrap();

        // 1. Success create in existing parent
        let snap = root
            .create("sub/file.bin", b"\x00\x01\x02\x03", 0o644)
            .expect("should create file");
        assert_eq!(snap.bytes, b"\x00\x01\x02\x03");
        assert_eq!(snap.mode & 0o777, 0o644);

        // 2. Exclusive collision: creating again on same target must fail and never overwrite
        let col_res = root.create("sub/file.bin", b"new content", 0o644);
        assert!(col_res.is_err());

        // Verify original content preserved
        let read_snap = root.read("sub/file.bin", 1024).unwrap().unwrap();
        assert_eq!(read_snap.bytes, b"\x00\x01\x02\x03");

        // 3. Empty file
        let empty_snap = root.create("sub/empty.txt", b"", 0o600).unwrap();
        assert_eq!(empty_snap.bytes, b"");

        let _ = fs::remove_dir_all(&canonical_root);
    }

    #[test]
    fn test_native_create_absent_parent_and_protected_paths() {
        let temp_dir = std::env::temp_dir().join(format!(
            "sky_test_native_create_denials_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&temp_dir).unwrap();
        let canonical_root = fs::canonicalize(&temp_dir).unwrap();

        let root = Root::open(&canonical_root).unwrap();

        // 1. Absent parent directory without any directory creation
        let abs_res = root.create("nonexistent/child.txt", b"abc", 0o644);
        assert!(abs_res.is_err());
        assert!(!canonical_root.join("nonexistent").exists());

        // 2. Protected paths: AGENTS.md and LICENSE in any case
        assert!(root.create("AGENTS.md", b"test", 0o644).is_err());
        assert!(root.create("agents.md", b"test", 0o644).is_err());
        assert!(root.create("sub/license", b"test", 0o644).is_err());
        assert!(root.create("LICENSE", b"test", 0o644).is_err());

        // 3. Unreadable/invalid mode without owner-read (0o200, 0o000)
        assert!(root.create("forbidden_mode.txt", b"x", 0o200).is_err());
        assert!(root.create("forbidden_mode.txt", b"x", 0o000).is_err());
        assert!(root.create("forbidden_mode.txt", b"x", 0o1000).is_err());

        let _ = fs::remove_dir_all(&canonical_root);
    }
}

pub(crate) fn copy_selected(
    source: &Root,
    destination: &Root,
    path: &str,
    expected: &FileSnapshot,
) -> Result<FileSnapshot, String> {
    validate_path_syntax(path, false)?;

    source.verify_visible_root()?;
    destination.verify_visible_root()?;

    if source.dev == destination.dev && source.inode == destination.inode {
        return Err("source and destination roots must not share identity".to_string());
    }

    let src_canon = std::fs::canonicalize(&source.path)
        .map_err(|e| format!("failed to canonicalize source root: {}", e))?;
    let dst_canon = std::fs::canonicalize(&destination.path)
        .map_err(|e| format!("failed to canonicalize destination root: {}", e))?;

    if dst_canon == src_canon
        || dst_canon.starts_with(&src_canon)
        || src_canon.starts_with(&dst_canon)
    {
        return Err("destination root must be independent and outside source".to_string());
    }

    if expected.bytes.len() > MAX_CREATE_LIMIT {
        return Err(format!(
            "bytes length {} exceeds maximum limit {}",
            expected.bytes.len(),
            MAX_CREATE_LIMIT
        ));
    }
    if expected.mode > 0o777 {
        return Err(format!("mode {:o} exceeds octal 0777", expected.mode));
    }
    if (expected.mode & 0o400) == 0 {
        return Err("mode must include owner-read 0400".to_string());
    }

    let src_snap = source
        .read_with_expected(path, MAX_CREATE_LIMIT, Some(expected))?
        .ok_or_else(|| format!("source path '{}' does not exist", path))?;

    if matches!(src_snap, Cow::Owned(actual) if &actual != expected) {
        return Err("source snapshot does not match expected snapshot".to_string());
    }

    let segments: Vec<&str> = path.split('/').collect();
    let dest_snap = destination.do_create(
        path,
        &segments,
        &expected.bytes,
        expected.mode,
        None,
        |_| Ok(()),
    )?;

    let post_source = source
        .read_with_expected(path, MAX_CREATE_LIMIT, Some(expected))?
        .ok_or_else(|| "source file vanished after copy".to_string())?;

    if matches!(post_source, Cow::Owned(actual) if &actual != expected) {
        return Err("source snapshot drifted during copy".to_string());
    }

    source.verify_visible_root()?;
    destination.verify_visible_root()?;

    // The disposable copy proved publication identity and mode. This digest
    // compares the written payload with the expected source snapshot.
    if dest_snap.sha256 != expected.sha256 {
        return Err("destination snapshot does not match expected snapshot".to_string());
    }

    Ok(dest_snap)
}
