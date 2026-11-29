// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

//! Linux ABI and descriptor-relative, no-symlink absolute path opening.
//! No Linux O_NOFOLLOW_ANY equivalent is assumed: every ancestor is opened
//! independently with O_DIRECTORY | O_NOFOLLOW, from a pinned `/` descriptor.
#[cfg(not(target_arch = "x86_64"))]
compile_error!("The v351 Linux ABI backend is qualified only for x86_64; other Linux architectures require explicit ABI validation.");

use std::ffi::{c_char, c_int, CStr, CString};
use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd};
use std::path::{Component, Path};

pub(crate) const O_RDONLY: c_int = 0;
pub(crate) const O_RDWR: c_int = 2;
pub(crate) const O_NONBLOCK: c_int = 0o4000;
pub(crate) const O_CREAT: c_int = 0o100;
pub(crate) const O_EXCL: c_int = 0o200;
pub(crate) const O_DIRECTORY: c_int = 0o200000;
pub(crate) const O_NOFOLLOW: c_int = 0o400000;
pub(crate) const O_CLOEXEC: c_int = 0o2000000;
pub(crate) const ENOENT: i32 = 2;
pub(crate) const RENAME_EXCL: c_int = 4;
pub(crate) const RENAME_EXCL4: c_int = 4;
pub(crate) const RENAME_SWAP2: c_int = 2;

const SYS_OPENAT2: isize = 437;
const RESOLVE_NO_SYMLINKS: u64 = 0x04;
const AT_FDCWD: i32 = -100;

#[repr(C)]
struct OpenHow {
    flags: u64,
    mode: u64,
    resolve: u64,
}

unsafe extern "C" {
    fn syscall(num: isize, ...) -> isize;
    #[link_name = "open"] fn c_open(path: *const c_char, flags: c_int, ...) -> c_int;
    pub(crate) fn openat(fd: c_int, path: *const c_char, flags: c_int, ...) -> c_int;
    pub(crate) fn unlinkat(fd: c_int, path: *const c_char, flags: c_int) -> c_int;
    pub(crate) fn fchmod(fd: c_int, mode: u32) -> c_int;
    fn renameat2(fromfd: c_int, from: *const c_char, tofd: c_int, to: *const c_char, flags: u32) -> c_int;
    fn __errno_location() -> *mut c_int;
}

/// Read-only opening; all names traverse owned descriptors, with symlinks denied
/// for every ancestor and the leaf. Invalid lexical paths fail closed.
pub(crate) fn open_nofollow(path: &Path, flags: c_int) -> io::Result<File> {
    // CEILING-MEASUREMENT HACK (evidence only, never for publication):
    // SKY_CEILING_OPEN=1 replaces the nofollow component walk with one plain
    // open(2). Symlink protection is OFF in this mode; it exists only to
    // measure the wall-clock ceiling of eliminating redundant resolution.
    if std::env::var_os("SKY_CEILING_OPEN").is_some_and(|v| v == "1") {
        use std::os::unix::ffi::OsStrExt;
        let c_path = CString::new(path.as_os_str().as_bytes()).map_err(|_| io::Error::from_raw_os_error(22))?;
        let fd = unsafe { c_open(c_path.as_ptr(), flags | O_CLOEXEC) };
        if fd < 0 { return Err(io::Error::last_os_error()); }
        return Ok(unsafe { File::from_raw_fd(fd) });
    }
    // EVIDENCE PROTOTYPE (not proof-reviewed): SKY_OPENAT2=1 resolves the
    // entire path with one openat2(RESOLVE_NO_SYMLINKS) syscall. Security
    // delta for author review (roadmap Tier 2.1): kernel resolution requires
    // only search (execute) access on ancestors; the manual chain proves read
    // access on every ancestor. Symlink rejection semantics are equivalent
    // (ELOOP on any symlink component, incl. leaf).
    if std::env::var_os("SKY_OPENAT2").is_some_and(|v| v == "1") {
        use std::os::unix::ffi::OsStrExt;
        let c_path = CString::new(path.as_os_str().as_bytes()).map_err(|_| io::Error::from_raw_os_error(22))?;
        let how = OpenHow { flags: (flags | O_NOFOLLOW | O_CLOEXEC) as u64, mode: 0, resolve: RESOLVE_NO_SYMLINKS };
        let fd = unsafe { syscall(SYS_OPENAT2, AT_FDCWD, c_path.as_ptr(), &how, std::mem::size_of::<OpenHow>()) };
        if fd >= 0 { return Ok(unsafe { File::from_raw_fd(fd as c_int) }); }
        let err = io::Error::last_os_error();
        if err.raw_os_error() != Some(38) { return Err(err); } // ENOSYS falls through to the chain
    }
    let absolute = if path.is_absolute() { path.to_path_buf() } else { std::env::current_dir()?.join(path) };
    let mut names = Vec::new();
    for component in absolute.components() {
        match component {
            Component::RootDir => {},
            Component::Normal(name) => names.push(CString::new(name.as_encoded_bytes()).map_err(|_| io::Error::from_raw_os_error(22))?),
            _ => return Err(io::Error::from_raw_os_error(22)),
        }
    }
    // EVIDENCE PROTOTYPE (not proof-reviewed): SKY_DIRFD_CACHE=1 pins verified
    // parent-directory descriptors per thread and opens leaves directly from
    // them, collapsing the per-open walk from "/" to one openat. The semantic
    // delta for author review: a directory replaced after pinning is never
    // re-resolved, so opens keep landing in the pinned original inode (the
    // fail-safe direction), and symlink rejection still applies to the leaf on
    // every open exactly as before.
    let cache_enabled = std::env::var_os("SKY_DIRFD_CACHE").is_some_and(|v| v == "1");
    if cache_enabled && names.len() >= 2 {
        let leaf = names.last().unwrap();
        let dir_key: Vec<u8> = names[..names.len() - 1]
            .iter()
            .flat_map(|n| [b"/".as_ref(), n.as_bytes()].concat())
            .collect();
        let hit_fd = dirfd_cache()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&dir_key)
            .map(|f| f.as_raw_fd());
        if let Some(dirfd) = hit_fd {
            let fd = unsafe { openat(dirfd, leaf.as_ptr(), flags | O_NOFOLLOW | O_CLOEXEC) };
            if fd >= 0 { return Ok(unsafe { File::from_raw_fd(fd) }); }
            // Stale or invalidated entry: drop it and re-walk below.
            dirfd_cache()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&dir_key);
        }
    }
    let slash = c"/";
    let rootfd = unsafe { c_open(slash.as_ptr(), O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC) };
    if rootfd < 0 { return Err(io::Error::last_os_error()); }
    let mut current = unsafe { File::from_raw_fd(rootfd) };
    let dir_key: Option<Vec<u8>> = if cache_enabled && names.len() >= 2 {
        Some(names[..names.len() - 1]
            .iter()
            .flat_map(|n| [b"/".as_ref(), n.as_bytes()].concat())
            .collect())
    } else { None };
    for (index, name) in names.iter().enumerate() {
        let flags = if index + 1 == names.len() { flags | O_NOFOLLOW | O_CLOEXEC }
            else { O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC };
        let fd = unsafe { openat(current.as_raw_fd(), name.as_ptr(), flags) };
        if fd < 0 { return Err(io::Error::last_os_error()); }
        current = unsafe { File::from_raw_fd(fd) };
        if cache_enabled && index + 2 == names.len() {
            if let Some(key) = &dir_key {
                if let Ok(dup) = current.try_clone() {
                    dirfd_cache()
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .insert(key.clone(), dup);
                }
            }
        }
    }
    Ok(current)
}

fn dirfd_cache() -> &'static std::sync::Mutex<std::collections::HashMap<Vec<u8>, File>> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<Vec<u8>, File>>> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

pub(crate) unsafe fn open(path: *const c_char, flags: c_int) -> c_int {
    let path = unsafe { CStr::from_ptr(path) };
    use std::os::unix::ffi::OsStrExt;
    match open_nofollow(Path::new(std::ffi::OsStr::from_bytes(path.to_bytes())), flags) {
        Ok(file) => file.into_raw_fd(),
        Err(error) => { unsafe { *__errno_location() = error.raw_os_error().unwrap_or(22); } -1 },
    }
}

/// Translate Darwin's exact exclusive/exchange operations into Linux atomic
/// renameat2. Unsupported filesystems fail closed; no check-then-rename fallback.
pub(crate) unsafe fn renameatx_np(fromfd: c_int, from: *const c_char, tofd: c_int, to: *const c_char, flags: c_int) -> c_int {
    let linux_flags = match flags { RENAME_EXCL4 => 1, RENAME_SWAP2 => 2,
        _ => { unsafe { *__errno_location() = 22; } return -1; } };
    unsafe { renameat2(fromfd, from, tofd, to, linux_flags) }
}

