// SPDX-License-Identifier: MPL-2.0
// No filesystem authority is granted on a platform without a rooted backend.
use crate::native_fs::{FileSnapshot, Root};

impl Root {
    pub fn create(&self, _path: &str, _bytes: &[u8], _mode: u32) -> Result<FileSnapshot, String> {
        Err("UNSUPPORTED_PLATFORM".into())
    }
}

pub(crate) fn copy_selected(
    _source: &Root,
    _destination: &Root,
    _path: &str,
    _expected: &FileSnapshot,
) -> Result<FileSnapshot, String> {
    Err("UNSUPPORTED_PLATFORM".into())
}
