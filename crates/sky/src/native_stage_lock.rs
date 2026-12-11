// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

#[cfg(unix)]
use std::os::fd::AsRawFd;
use std::sync::atomic::AtomicBool;
#[cfg(unix)]
use std::sync::atomic::Ordering;
#[cfg(unix)]
use std::thread::sleep;
#[cfg(unix)]
use std::time::Duration;

use crate::native_fs::Root;
#[cfg(unix)]
use crate::oci_probe::CANCELLED;

const INVALID_NATIVE_SCOPE: &str = "INVALID_NATIVE_SCOPE";

#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::ffi::c_int;

#[cfg(any(target_os = "macos", target_os = "linux"))]
const LOCK_EX: c_int = 2;
#[cfg(any(target_os = "macos", target_os = "linux"))]
const LOCK_NB: c_int = 4;
#[cfg(any(target_os = "macos", target_os = "linux"))]
const LOCK_UN: c_int = 8;

#[cfg(any(target_os = "macos", target_os = "linux"))]
const EINTR: i32 = 4;
#[cfg(any(target_os = "macos", target_os = "linux"))]
const EWOULDBLOCK: i32 = if cfg!(target_os = "linux") { 11 } else { 35 };
#[cfg(any(target_os = "macos", target_os = "linux"))]
const EAGAIN: i32 = if cfg!(target_os = "linux") { 11 } else { 35 };

#[cfg(any(target_os = "macos", target_os = "linux"))]
unsafe extern "C" {
    fn flock(fd: c_int, operation: c_int) -> c_int;
}

pub(crate) struct StageLock {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    root: Root,
}

impl Drop for StageLock {
    fn drop(&mut self) {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            unsafe {
                flock(self.root.fd.as_raw_fd(), LOCK_UN);
            }
        }
    }
}

pub(crate) fn acquire(shared: &Root, cancel: &AtomicBool) -> Result<StageLock, &'static str> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        if cancel.load(Ordering::Relaxed) {
            return Err(CANCELLED);
        }

        shared
            .verify_visible_root()
            .map_err(|_| INVALID_NATIVE_SCOPE)?;

        let independent_root = Root::open(&shared.path).map_err(|_| INVALID_NATIVE_SCOPE)?;
        independent_root
            .verify_visible_root()
            .map_err(|_| INVALID_NATIVE_SCOPE)?;

        if independent_root.dev != shared.dev || independent_root.inode != shared.inode {
            return Err(INVALID_NATIVE_SCOPE);
        }

        let fd = independent_root.fd.as_raw_fd();
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(CANCELLED);
            }

            let ret = unsafe { flock(fd, LOCK_EX | LOCK_NB) };
            if ret == 0 {
                break;
            }

            let err = std::io::Error::last_os_error();
            let raw_code = err.raw_os_error().unwrap_or(0);

            if raw_code == EINTR {
                continue;
            }

            if raw_code == EWOULDBLOCK || raw_code == EAGAIN {
                sleep(Duration::from_millis(25));
                continue;
            }

            return Err(INVALID_NATIVE_SCOPE);
        }

        if cancel.load(Ordering::Relaxed) {
            return Err(CANCELLED);
        }

        shared
            .verify_visible_root()
            .map_err(|_| INVALID_NATIVE_SCOPE)?;
        independent_root
            .verify_visible_root()
            .map_err(|_| INVALID_NATIVE_SCOPE)?;

        if independent_root.dev != shared.dev || independent_root.inode != shared.inode {
            return Err(INVALID_NATIVE_SCOPE);
        }

        Ok(StageLock {
            root: independent_root,
        })
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = shared;
        let _ = cancel;
        Err(INVALID_NATIVE_SCOPE)
    }
}
