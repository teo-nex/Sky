// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

//! Extended attributes captured from an already-open regular file.
use std::collections::BTreeMap;
use std::fs::File;

#[derive(Default, Debug, PartialEq, Eq)]
pub struct FileXattrs(pub BTreeMap<Vec<u8>, Vec<u8>>);

#[cfg(any(target_os = "linux", target_os = "macos"))]
impl FileXattrs {
    pub fn read(file: &File) -> Result<Self, String> {
        use rustix::fs::{fgetxattr, fgetxattr_query, flistxattr, flistxattr_query};
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        // A resource fork on macOS can be arbitrarily large. Fail before
        // publication if the original metadata cannot be backed up in bounds.
        const LIMIT: usize = 4 * 1024 * 1024;
        let err = |e| format!("Cannot read extended attributes: {e}");
        let mut size = match flistxattr_query(file) {
            Ok(size) => size,
            Err(rustix::io::Errno::NOTSUP) => return Ok(Self::default()),
            Err(e) => return Err(err(e)),
        };
        if size > LIMIT {
            return Err("Extended attributes exceed the backup size limit".into());
        }
        let mut names = vec![0; size.max(1)];
        let len = flistxattr(file, names.as_mut_slice()).map_err(err)?;
        let mut attrs = BTreeMap::new();
        for name in names[..len]
            .split(|byte| *byte == 0)
            .filter(|name| !name.is_empty())
        {
            let key = OsStr::from_bytes(name);
            let len = fgetxattr_query(file, key).map_err(err)?;
            size = size.saturating_add(len);
            if size > LIMIT {
                return Err("Extended attributes exceed the backup size limit".into());
            }
            let mut value = vec![0u8; len.max(1)];
            let count = fgetxattr(file, key, value.as_mut_slice()).map_err(err)?;
            if count != len {
                return Err("Extended attribute changed during capture".into());
            }
            value.truncate(count);
            attrs.insert(name.to_vec(), value);
        }
        Ok(Self(attrs))
    }

    pub fn matches_stage(&self, staged: &Self) -> bool {
        #[cfg(target_os = "macos")]
        {
            // macOS may assign provenance to the new inode even when the source
            // has none. Keep that label. Every original attribute must still match.
            self.0
                .iter()
                .all(|(name, value)| staged.0.get(name) == Some(value))
                && staged.0.keys().all(|name| {
                    self.0.contains_key(name) || name.as_slice() == b"com.apple.provenance"
                })
        }
        #[cfg(target_os = "linux")]
        {
            self == staged
        }
    }

    /// The destination is a newly staged regular file. Keep any equivalent
    /// filesystem-managed labels it inherited. Never grant a new inode Linux
    /// file capabilities or copy a signature to modified content.
    pub fn copy_to_stage(&self, file: &File) -> Result<(), String> {
        self.copy_attrs(file, false)
    }

    pub(crate) fn copy_with_source_acl(&self, file: &File) -> Result<(), String> {
        self.copy_attrs(file, true)
    }

    fn copy_attrs(&self, file: &File, _preserve_access_acl: bool) -> Result<(), String> {
        use rustix::fs::{XattrFlags, fsetxattr};
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let staged = Self::read(file)?;
        if self.matches_stage(&staged) {
            return Ok(());
        }
        for (name, value) in &self.0 {
            if staged.0.get(name) == Some(value) {
                continue;
            }
            let key = OsStr::from_bytes(name);
            #[cfg(target_os = "linux")]
            let protected = !name.starts_with(b"user.")
                && !(_preserve_access_acl && name.as_slice() == b"system.posix_acl_access");
            #[cfg(target_os = "macos")]
            let protected = name.starts_with(b"com.apple.")
                && !name.starts_with(b"com.apple.metadata:")
                && !matches!(
                    name.as_slice(),
                    b"com.apple.FinderInfo"
                        | b"com.apple.ResourceFork"
                        | b"com.apple.TextEncoding"
                        | b"com.apple.quarantine"
                        | b"com.apple.lastuseddate#PS"
                );
            if protected {
                return Err(format!(
                    "Cannot preserve system-managed extended attribute {key:?}"
                ));
            }
            fsetxattr(file, key, value, XattrFlags::empty())
                .map_err(|error| format!("Cannot preserve extended attribute {key:?}: {error}"))?;
        }
        #[cfg(target_os = "linux")]
        if _preserve_access_acl
            && staged.0.contains_key(b"system.posix_acl_access".as_slice())
            && !self.0.contains_key(b"system.posix_acl_access".as_slice())
        {
            rustix::fs::fremovexattr(file, "system.posix_acl_access")
                .map_err(|e| format!("Cannot remove inherited source-incompatible ACL: {e}"))?;
        }
        if !self.matches_stage(&Self::read(file)?) {
            return Err("Staged extended attributes differ from the original".into());
        }
        Ok(())
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
impl FileXattrs {
    pub fn matches_stage(&self, staged: &Self) -> bool {
        self == staged
    }
    pub fn read(_: &File) -> Result<Self, String> {
        Ok(Self::default())
    }
    pub fn copy_to_stage(&self, _: &File) -> Result<(), String> {
        Ok(())
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn only_a_new_provenance_label_is_permitted() {
        let attr =
            |name: &[u8], value: u8| FileXattrs(BTreeMap::from([(name.to_vec(), vec![value])]));
        let empty = FileXattrs::default();
        let provenance = attr(b"com.apple.provenance", 1);
        assert!(empty.matches_stage(&provenance));
        assert!(provenance.matches_stage(&provenance));
        assert!(!provenance.matches_stage(&empty));
        assert!(!provenance.matches_stage(&attr(b"com.apple.provenance", 2)));
        assert!(!empty.matches_stage(&attr(b"com.apple.quarantine", 1)));
        assert!(!attr(b"user.tag", 1).matches_stage(&provenance));
    }
}
