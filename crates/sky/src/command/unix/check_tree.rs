// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use super::{COMMAND_FAILED, File, OpenOptions, Path, PathBuf, check_execution, fs};
use std::io::Read;
#[cfg(target_os = "linux")]
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
#[cfg(test)]
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(test)]
static COW_CLONES: AtomicU64 = AtomicU64::new(0);
#[cfg(test)]
fn record_cow_clone() {
    let _ = COW_CLONES.fetch_add(1, Ordering::Relaxed);
}

#[cfg(not(test))]
fn record_cow_clone() {}

pub(super) struct DisposableCheckTree(pub(super) PathBuf);

impl Drop for DisposableCheckTree {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct CloneSourceMeta {
    size: u64,
    permission_mode: u32,
    mode: u32,
    dev: u64,
    inode: u64,
    mtime: i64,
    mtime_nsec: i64,
    ctime: i64,
    ctime_nsec: i64,
}

struct CloneSource {
    file: File,
    parent: Option<File>,
    leaf_name: String,
    meta: CloneSourceMeta,
}

fn capture_clone_source_metadata(
    leaf_name: &str,
    meta: &fs::Metadata,
    max_bytes: usize,
) -> Result<CloneSourceMeta, String> {
    use std::os::unix::fs::MetadataExt;
    if !meta.is_file() {
        return Err(format!(
            "leaf '{}' is not a regular file (directory, FIFO, or special)",
            leaf_name
        ));
    }
    if meta.nlink() != 1 {
        return Err(format!(
            "leaf '{}' has nlink={}, expected 1",
            leaf_name,
            meta.nlink()
        ));
    }
    if (meta.mode() & 0o7000) != 0 {
        return Err(format!(
            "leaf '{}' has unsupported special mode bits: 0o{:o}",
            leaf_name,
            meta.mode()
        ));
    }
    if meta.size() > max_bytes as u64 {
        return Err(format!(
            "file size {} exceeds maximum requested bytes {}",
            meta.size(),
            max_bytes
        ));
    }
    Ok(CloneSourceMeta {
        size: meta.size(),
        permission_mode: meta.mode() & 0o777,
        mode: meta.mode(),
        dev: meta.dev(),
        inode: meta.ino(),
        mtime: meta.mtime(),
        mtime_nsec: meta.mtime_nsec(),
        ctime: meta.ctime(),
        ctime_nsec: meta.ctime_nsec(),
    })
}

fn open_clone_source(
    root: &crate::native_fs::Root,
    relative: &str,
    max_bytes: usize,
) -> Result<Option<CloneSource>, String> {
    use std::os::fd::AsFd;
    crate::contract::validate_path_syntax(relative, false)?;

    let segments: Vec<&str> = relative.split('/').collect();
    if segments.is_empty() {
        return Err("empty relative path segments".to_string());
    }
    let (ancestors, leaf_name) = segments.split_at(segments.len() - 1);
    let leaf_name = leaf_name[0];
    let directory_flags = rustix::fs::OFlags::RDONLY
        | rustix::fs::OFlags::DIRECTORY
        | rustix::fs::OFlags::NOFOLLOW
        | rustix::fs::OFlags::CLOEXEC;
    let leaf_flags = rustix::fs::OFlags::RDONLY
        | rustix::fs::OFlags::NOFOLLOW
        | rustix::fs::OFlags::NONBLOCK
        | rustix::fs::OFlags::CLOEXEC;

    let mut current: Option<File> = None;
    for segment in ancestors {
        let parent_fd = current.as_ref().map_or(root.fd.as_fd(), File::as_fd);
        let next = match rustix::fs::openat(
            parent_fd,
            *segment,
            directory_flags,
            rustix::fs::Mode::empty(),
        ) {
            Ok(fd) => fd,
            Err(error) if error == rustix::io::Errno::NOENT => return Ok(None),
            Err(error) => {
                return Err(format!(
                    "failed to traverse ancestor '{}' in '{}': {}",
                    segment, relative, error
                ));
            }
        };
        let file = File::from(next);
        let meta = file
            .metadata()
            .map_err(|error| format!("failed to stat ancestor '{}': {}", segment, error))?;
        if !meta.is_dir() {
            return Err(format!("ancestor '{}' is not a directory", segment));
        }
        current = Some(file);
    }

    let parent_fd = current.as_ref().map_or(root.fd.as_fd(), File::as_fd);
    let leaf = match rustix::fs::openat(parent_fd, leaf_name, leaf_flags, rustix::fs::Mode::empty())
    {
        Ok(fd) => fd,
        Err(error) if error == rustix::io::Errno::NOENT => return Ok(None),
        Err(error) => {
            return Err(format!(
                "failed to open leaf '{}' in '{}': {}",
                leaf_name, relative, error
            ));
        }
    };
    let file = File::from(leaf);
    let pre_meta = file
        .metadata()
        .map_err(|error| format!("failed to stat leaf '{}': {}", leaf_name, error))?;
    let meta = capture_clone_source_metadata(leaf_name, &pre_meta, max_bytes)?;
    Ok(Some(CloneSource {
        file,
        parent: current,
        leaf_name: leaf_name.to_string(),
        meta,
    }))
}

fn clone_source_metadata_matches(meta: &fs::Metadata, captured: &CloneSourceMeta) -> bool {
    use std::os::unix::fs::MetadataExt;
    meta.dev() == captured.dev
        && meta.ino() == captured.inode
        && meta.mode() == captured.mode
        && meta.size() == captured.size
        && meta.mtime() == captured.mtime
        && meta.mtime_nsec() == captured.mtime_nsec
        && meta.ctime() == captured.ctime
        && meta.ctime_nsec() == captured.ctime_nsec
}

fn verify_clone_source(root: &crate::native_fs::Root, source: &CloneSource) -> Result<(), String> {
    use std::os::fd::AsFd;
    use std::os::unix::fs::MetadataExt;
    let leaf_flags = rustix::fs::OFlags::RDONLY
        | rustix::fs::OFlags::NOFOLLOW
        | rustix::fs::OFlags::NONBLOCK
        | rustix::fs::OFlags::CLOEXEC;
    let parent_fd = source.parent.as_ref().map_or(root.fd.as_fd(), File::as_fd);
    let reopened = rustix::fs::openat(
        parent_fd,
        source.leaf_name.as_str(),
        leaf_flags,
        rustix::fs::Mode::empty(),
    )
    .map_err(|error| {
        format!(
            "mandatory leaf reopen check failed for '{}': {}",
            source.leaf_name, error
        )
    })?;
    let reopened_file = File::from(reopened);
    let reopen_meta = reopened_file.metadata().map_err(|error| {
        format!(
            "failed to stat reopened leaf '{}': {}",
            source.leaf_name, error
        )
    })?;
    if !reopen_meta.is_file() || reopen_meta.nlink() != 1 {
        return Err(format!(
            "reopened leaf '{}' is not regular file with nlink==1",
            source.leaf_name
        ));
    }

    let post_meta = source
        .file
        .metadata()
        .map_err(|error| format!("failed to restat original leaf descriptor: {}", error))?;
    if !clone_source_metadata_matches(&post_meta, &source.meta) {
        return Err(format!(
            "leaf '{}' metadata drifted during read on original descriptor",
            source.leaf_name
        ));
    }
    if !clone_source_metadata_matches(&reopen_meta, &source.meta) {
        return Err(format!(
            "reopened leaf '{}' metadata does not match captured descriptor",
            source.leaf_name
        ));
    }
    Ok(())
}

fn read_source_bytes(source: &CloneSource, max_bytes: usize) -> Result<Vec<u8>, String> {
    let input = &source.file;
    let mut handle = input.take((max_bytes as u64) + 1);
    let mut buf = Vec::with_capacity(std::cmp::min(source.meta.size as usize, max_bytes) + 1);
    handle
        .read_to_end(&mut buf)
        .map_err(|error| format!("failed to read leaf '{}': {}", source.leaf_name, error))?;
    if buf.len() > max_bytes {
        return Err(format!(
            "leaf '{}' content exceeds max_bytes limit {}",
            source.leaf_name, max_bytes
        ));
    }
    if buf.len() as u64 != source.meta.size {
        return Err(format!(
            "leaf '{}' metadata drifted during read on original descriptor",
            source.leaf_name
        ));
    }
    Ok(buf)
}

fn copy_source_bytes(
    source: &CloneSource,
    output: &mut File,
    max_bytes: usize,
) -> Result<Option<String>, String> {
    use std::io::Write;
    let buf = read_source_bytes(source, max_bytes)?;
    #[cfg(feature = "study-public-inputs")]
    let digest = Some(crate::sha256::hex(&buf));
    #[cfg(not(feature = "study-public-inputs"))]
    let digest = None;
    output.write_all(&buf).map_err(|_| COMMAND_FAILED)?;
    Ok(digest)
}

/// Copy exactly the captured size. Explicit offsets keep the source
/// descriptor at byte zero if a partial kernel copy has to fall back.
#[cfg(all(target_os = "linux", not(feature = "study-public-inputs")))]
fn copy_source_via_kernel(
    source: &CloneSource,
    output: &mut File,
    max_bytes: usize,
    mut copy: impl FnMut(&File, &mut u64, &File, &mut u64, usize) -> rustix::io::Result<usize>,
) -> Result<Option<String>, String> {
    use std::io::Seek;

    let (mut start, mut end) = (0, 0);
    loop {
        let remaining = source.meta.size - start;
        let len = remaining.max(1) as usize;
        match copy(&source.file, &mut start, output, &mut end, len) {
            Ok(0) if remaining == 0 => return Ok(None),
            Ok(n) if n > 0 && remaining != 0 => continue,
            Ok(_) => {
                return Err(format!(
                    "leaf '{}' metadata drifted during read on original descriptor",
                    source.leaf_name
                ));
            }
            Err(rustix::io::Errno::INTR) => continue,
            Err(_) => {
                output.set_len(0).map_err(|_| COMMAND_FAILED)?;
                output
                    .seek(std::io::SeekFrom::Start(0))
                    .map_err(|_| COMMAND_FAILED)?;
                return copy_source_bytes(source, output, max_bytes);
            }
        }
    }
}

fn pinned_source_digest(source: &CloneSource, max_bytes: usize) -> Result<Option<String>, String> {
    #[cfg(feature = "study-public-inputs")]
    {
        let bytes = read_source_bytes(source, max_bytes)?;
        return Ok(Some(crate::sha256::hex(&bytes)));
    }
    #[cfg(not(feature = "study-public-inputs"))]
    {
        let _ = (source, max_bytes);
        Ok(None)
    }
}

#[cfg(target_os = "linux")]
fn reflink_clone_linux(source: &File, output: &File) -> Result<(), rustix::io::Errno> {
    // Linux FICLONE, `_IOW(0x94, 9, int)`: the integer argument is the
    // source descriptor. rustix does not expose a dedicated safe wrapper
    // in the locked 1.1.6 API, but its ioctl::IntegerSetter expresses the
    // integer-argument calling convention without adding libc or a child
    // process. Both descriptors remain alive for the duration of the call.
    const FICLONE: rustix::ioctl::Opcode = rustix::ioctl::opcode::write::<i32>(0x94, 9);
    let control =
        unsafe { rustix::ioctl::IntegerSetter::<FICLONE>::new_usize(source.as_raw_fd() as usize) };
    unsafe { rustix::ioctl::ioctl(output, control) }
}

#[cfg(target_os = "linux")]
fn copy_source_data(
    source: &CloneSource,
    target: &Path,
    mode: u32,
    max_bytes: usize,
) -> Result<(bool, Option<String>), String> {
    use std::io::Seek;
    use std::os::unix::fs::PermissionsExt;
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(target)
        .map_err(|_| COMMAND_FAILED)?;
    let cloned = reflink_clone_linux(&source.file, &output).is_ok()
        && output
            .metadata()
            .map(|meta| meta.len() == source.meta.size)
            .unwrap_or(false);
    // Every clone failure, expected or unexpected, falls back to the
    // regular byte copy for this file: clone support must never narrow
    // the set of trees that copy_check_tree can copy.
    let digest = if cloned {
        pinned_source_digest(source, max_bytes)?
    } else {
        output.set_len(0).map_err(|_| COMMAND_FAILED)?;
        output
            .seek(std::io::SeekFrom::Start(0))
            .map_err(|_| COMMAND_FAILED)?;
        #[cfg(feature = "study-public-inputs")]
        {
            copy_source_bytes(source, &mut output, max_bytes)?
        }
        #[cfg(not(feature = "study-public-inputs"))]
        {
            copy_source_via_kernel(
                source,
                &mut output,
                max_bytes,
                |input, start, dest, end, len| {
                    rustix::fs::copy_file_range(input, Some(start), dest, Some(end), len)
                },
            )?
        }
    };
    output
        .set_permissions(fs::Permissions::from_mode(mode))
        .map_err(|_| COMMAND_FAILED)?;
    Ok((cloned, digest))
}

#[cfg(target_os = "macos")]
fn copy_source_data(
    source: &CloneSource,
    target: &Path,
    mode: u32,
    max_bytes: usize,
) -> Result<(bool, Option<String>), String> {
    use std::os::unix::fs::PermissionsExt;
    let parent_path = target.parent().ok_or(COMMAND_FAILED)?;
    let leaf = target
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or(COMMAND_FAILED)?;
    let parent_flags =
        rustix::fs::OFlags::RDONLY | rustix::fs::OFlags::DIRECTORY | rustix::fs::OFlags::CLOEXEC;
    let parent = rustix::fs::open(parent_path, parent_flags, rustix::fs::Mode::empty())
        .map_err(|_| COMMAND_FAILED)?;
    let existed = fs::symlink_metadata(target).is_ok();
    let mut clone_created = false;
    let mut cloned_file = None;
    if !existed {
        if rustix::fs::fclonefileat(&source.file, &parent, leaf, rustix::fs::CloneFlags::empty())
            .is_ok()
        {
            clone_created = true;
            let open_flags = rustix::fs::OFlags::RDONLY
                | rustix::fs::OFlags::NOFOLLOW
                | rustix::fs::OFlags::CLOEXEC;
            if let Ok(fd) = rustix::fs::openat(&parent, leaf, open_flags, rustix::fs::Mode::empty())
            {
                let file = File::from(fd);
                if file
                    .metadata()
                    .map(|meta| meta.len() == source.meta.size)
                    .unwrap_or(false)
                {
                    cloned_file = Some(file);
                }
            }
        }
        if clone_created && cloned_file.is_none() && fs::symlink_metadata(target).is_ok() {
            fs::remove_file(target).map_err(|_| COMMAND_FAILED)?;
        }
    }
    if let Some(output) = cloned_file {
        let digest = pinned_source_digest(source, max_bytes)?;
        output
            .set_permissions(fs::Permissions::from_mode(mode))
            .map_err(|_| COMMAND_FAILED)?;
        return Ok((true, digest));
    }

    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(target)
        .map_err(|_| COMMAND_FAILED)?;
    let digest = copy_source_bytes(source, &mut output, max_bytes)?;
    output
        .set_permissions(fs::Permissions::from_mode(mode))
        .map_err(|_| COMMAND_FAILED)?;
    Ok((false, digest))
}

fn copy_check_file(
    root: &crate::native_fs::Root,
    relative: &str,
    target: &Path,
    bytes: &mut usize,
) -> Result<bool, String> {
    const MAX_FILE_BYTES: usize = 4 * 1024 * 1024;
    root.verify_visible_root()?;
    let source = open_clone_source(root, relative, MAX_FILE_BYTES)?.ok_or(COMMAND_FAILED)?;
    *bytes += source.meta.size as usize;
    if *bytes > 32 * 1024 * 1024 {
        return Err(COMMAND_FAILED.into());
    }
    let mode = if source.meta.permission_mode & 0o111 == 0 {
        0o600
    } else {
        0o700
    };
    let (cloned, digest) = copy_source_data(&source, target, mode, MAX_FILE_BYTES)?;
    verify_clone_source(root, &source)?;
    root.verify_visible_root()?;
    #[cfg(feature = "study-public-inputs")]
    crate::contract::verify_study_public_input(relative, &digest.ok_or(COMMAND_FAILED)?)?;
    #[cfg(not(feature = "study-public-inputs"))]
    let _ = digest;
    Ok(cloned)
}

pub(super) fn copy_check_tree(
    root: &crate::native_fs::Root,
    source: &Path,
    destination: &Path,
    bytes: &mut usize,
    entries: &mut usize,
    cancel: &std::sync::atomic::AtomicBool,
    deadline: crate::model_client::Deadline,
) -> Result<(), String> {
    use std::os::unix::fs::DirBuilderExt;
    for entry in fs::read_dir(root.path.join(source)).map_err(|_| COMMAND_FAILED)? {
        check_execution(cancel, deadline)?;
        let entry = entry.map_err(|_| COMMAND_FAILED)?;
        let kind = entry.file_type().map_err(|_| COMMAND_FAILED)?;
        let relative = source.join(entry.file_name());
        let target = destination.join(&relative);
        *entries += 1;
        if *entries > 8192 {
            return Err(COMMAND_FAILED.into());
        }
        if kind.is_dir() {
            let held = crate::native_fs::Root::open(&root.path.join(&relative))?;
            fs::DirBuilder::new()
                .mode(0o700)
                .create(target)
                .map_err(|_| COMMAND_FAILED)?;
            copy_check_tree(
                root,
                &relative,
                destination,
                bytes,
                entries,
                cancel,
                deadline,
            )?;
            held.verify_visible_root()?;
        } else if kind.is_file() {
            let name = relative.to_str().ok_or(COMMAND_FAILED)?;
            if copy_check_file(root, name, &target, bytes)? {
                record_cow_clone();
            }
        } else {
            return Err(COMMAND_FAILED.into());
        }
    }
    root.verify_visible_root()
}

#[cfg(test)]
mod copy_tests;
