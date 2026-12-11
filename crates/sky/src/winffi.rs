// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

//! Windows-only FFI helpers centralized in the library crate.
//!
//! The `sky-rs` binary forbids unsafe code crate-wide; the small amount of
//! Win32 FFI the port needs lives here instead, behind safe wrappers. Every
//! wrapper validates what it can and treats FFI failure as a plain error.

use std::path::Path;

/// Free bytes available to the current user on the volume containing `path`.
pub fn available_space(path: &Path) -> Result<u64, String> {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut free: u64 = 0;
    // SAFETY: `wide` is a valid NUL-terminated UTF-16 buffer that outlives the
    // call; `free` is a valid aligned u64 out-pointer; null pointers for the
    // total/total-free outputs are explicitly permitted by the API.
    unsafe {
        unsafe extern "system" {
            fn GetDiskFreeSpaceExW(
                dir: *const u16,
                free_available: *mut u64,
                total: *mut u64,
                total_free: *mut u64,
            ) -> i32;
        }
        if GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut free,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        ) == 0
        {
            return Err("cannot measure volume".into());
        }
    }
    Ok(free)
}

/// Best-effort nonblocking exclusive lock on the whole file, mirroring the
/// Unix flock semantics used for credential store serialization.
pub fn try_lock_exclusive(file: &std::fs::File) -> Result<(), ()> {
    use std::os::windows::io::AsRawHandle;
    const LOCKFILE_EXCLUSIVE_LOCK: u32 = 2;
    const LOCKFILE_FAIL_IMMEDIATELY: u32 = 1;
    #[repr(C)]
    struct Overlapped {
        internal: usize,
        internal_high: usize,
        offset: u32,
        offset_high: u32,
        event: usize,
    }
    let mut overlapped = Overlapped {
        internal: 0,
        internal_high: 0,
        offset: 0,
        offset_high: 0,
        event: 0,
    };
    // SAFETY: the raw handle comes from a live File that outlives the call;
    // `overlapped` is a valid initialized out-pointer for the duration of the
    // synchronous LOCKFILE_FAIL_IMMEDIATELY call.
    unsafe {
        unsafe extern "system" {
            fn LockFileEx(
                file: usize,
                flags: u32,
                reserved: u32,
                low: u32,
                high: u32,
                overlapped: *mut Overlapped,
            ) -> i32;
        }
        if LockFileEx(
            file.as_raw_handle() as usize,
            LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
            0,
            1,
            0,
            &mut overlapped,
        ) == 0
        {
            return Err(());
        }
    }
    Ok(())
}
