// SPDX-License-Identifier: MPL-2.0

//! Metadata required to replace or recreate a source inode.
use crate::file_xattrs::FileXattrs;
#[cfg(unix)]
use std::fs::File;

/// A source publication whose inverse is bound to the returned inode and access metadata.
#[derive(Debug)]
pub struct PublishedFile {
    pub snapshot: crate::native_fs::FileSnapshot,
    pub metadata: SourceMetadata,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct SourceMetadata {
    pub attrs: FileXattrs,
    pub uid: u32,
    pub gid: u32,
    #[cfg(target_os = "macos")]
    pub mac_acl: mac_acl::Acl,
}

impl SourceMetadata {
    pub fn matches_stage(&self, staged: &Self) -> bool {
        #[cfg(target_os = "macos")]
        if self.mac_acl != staged.mac_acl {
            return false;
        }
        self.uid == staged.uid && self.gid == staged.gid && self.attrs.matches_stage(&staged.attrs)
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub fn read(file: &File) -> Result<Self, String> {
        use std::os::unix::fs::MetadataExt;
        let stat = file.metadata().map_err(|e| e.to_string())?;
        Ok(Self {
            attrs: FileXattrs::read(file)?,
            uid: stat.uid(),
            gid: stat.gid(),
            #[cfg(target_os = "macos")]
            mac_acl: mac_acl::Acl::read(file)?,
        })
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(crate) fn copy_to_stage(&self, file: &File) -> Result<(), String> {
        use rustix::process::{Gid, Uid};
        use std::os::unix::fs::MetadataExt;
        let stat = file.metadata().map_err(|e| e.to_string())?;
        if self.uid != stat.uid() || self.gid != stat.gid() {
            if self.uid == u32::MAX || self.gid == u32::MAX {
                return Err("Cannot restore an unmapped file owner or group".into());
            }
            rustix::fs::fchown(
                file,
                (self.uid != stat.uid()).then(|| Uid::from_raw(self.uid)),
                (self.gid != stat.gid()).then(|| Gid::from_raw(self.gid)),
            )
            .map_err(|e| format!("Cannot preserve file owner/group: {e}"))?;
        }
        self.attrs.copy_with_source_acl(file)?;
        #[cfg(target_os = "macos")]
        self.mac_acl.copy_to_stage(file)?;
        if !self.matches_stage(&Self::read(file)?) {
            return Err(
                "Staged owner, group, ACL or extended attributes differ from source".into(),
            );
        }
        Ok(())
    }
}

#[cfg(target_os = "macos")]
mod mac_acl {
    use std::{ffi::c_void, fs::File, io, os::fd::AsRawFd, ptr::NonNull};
    const EXTENDED: i32 = 0x100;
    unsafe extern "C" {
        fn acl_get_fd_np(fd: i32, kind: i32) -> *mut c_void;
        fn acl_set_fd_np(fd: i32, acl: *mut c_void, kind: i32) -> i32;
        fn acl_size(acl: *mut c_void) -> isize;
        fn acl_copy_ext(bytes: *mut c_void, acl: *mut c_void, size: isize) -> isize;
        fn acl_copy_int(bytes: *const c_void) -> *mut c_void;
        fn acl_init(count: i32) -> *mut c_void;
        fn acl_free(acl: *mut c_void) -> i32;
    }

    struct NativeAcl(NonNull<c_void>);
    impl Drop for NativeAcl {
        fn drop(&mut self) {
            unsafe {
                acl_free(self.0.as_ptr());
            }
        }
    }

    /// The external binary representation retains ACE order, UUIDs and inheritance flags.
    #[derive(Debug, Default, PartialEq, Eq)]
    pub struct Acl(Vec<u8>);

    impl Acl {
        pub fn bytes(&self) -> &[u8] {
            &self.0
        }

        pub(super) fn read(file: &File) -> Result<Self, String> {
            let raw = unsafe { acl_get_fd_np(file.as_raw_fd(), EXTENDED) };
            let Some(raw) = NonNull::new(raw) else {
                let err = io::Error::last_os_error();
                // Darwin returns ENOENT on an open ordinary file with no extended ACL.
                if err.kind() == io::ErrorKind::NotFound {
                    return Ok(Self::default());
                }
                return Err(format!("Cannot read macOS file ACL: {err}"));
            };
            let acl = NativeAcl(raw);
            let size = unsafe { acl_size(acl.0.as_ptr()) };
            if !(1..=65536).contains(&size) {
                return Err("Invalid macOS file ACL size".into());
            }
            let mut bytes = vec![0u8; size as usize];
            if unsafe { acl_copy_ext(bytes.as_mut_ptr().cast(), acl.0.as_ptr(), size) } != size {
                return Err(format!(
                    "Cannot export macOS file ACL: {}",
                    io::Error::last_os_error()
                ));
            }
            Ok(Self(bytes))
        }

        pub(super) fn copy_to_stage(&self, file: &File) -> Result<(), String> {
            if &Self::read(file)? == self {
                return Ok(());
            }
            // Only buffers returned by acl_copy_ext can inhabit this private field.
            let raw = if self.0.is_empty() {
                unsafe { acl_init(0) }
            } else {
                unsafe { acl_copy_int(self.0.as_ptr().cast()) }
            };
            let acl = NativeAcl(NonNull::new(raw).ok_or_else(|| {
                format!("Cannot import macOS ACL: {}", io::Error::last_os_error())
            })?);
            if unsafe { acl_set_fd_np(file.as_raw_fd(), acl.0.as_ptr(), EXTENDED) } != 0 {
                return Err(format!(
                    "Cannot set macOS file ACL: {}",
                    io::Error::last_os_error()
                ));
            }
            Ok(())
        }
    }
}
