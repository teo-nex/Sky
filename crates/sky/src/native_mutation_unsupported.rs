// SPDX-License-Identifier: MPL-2.0
pub use crate::native_mutation_error::{MutationError, MutationProgress};

use crate::native_fs::{FileSnapshot, Root};

pub(crate) struct ApplyLock {
    _private: (),
}

impl Root {
    pub fn replace(
        &self,
        _path: &str,
        _expected: &str,
        _bytes: &[u8],
    ) -> Result<FileSnapshot, String> {
        Err("UNSUPPORTED_PLATFORM".into())
    }
    pub(crate) fn replace_captured(
        &self,
        _path: &str,
        _expected: &FileSnapshot,
        _bytes: &[u8],
    ) -> Result<FileSnapshot, String> {
        Err("UNSUPPORTED_PLATFORM".into())
    }
    pub fn remove(&self, _path: &str, _expected: &str) -> Result<(), String> {
        Err("UNSUPPORTED_PLATFORM".into())
    }
    pub(crate) fn remove_captured(
        &self,
        _path: &str,
        _expected: &FileSnapshot,
    ) -> Result<(), String> {
        Err("UNSUPPORTED_PLATFORM".into())
    }
    pub(crate) fn lock_apply(&self) -> Result<ApplyLock, String> {
        Err("UNSUPPORTED_PLATFORM".into())
    }
}
