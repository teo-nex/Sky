// SPDX-License-Identifier: MPL-2.0
use crate::native_fs::Root;
use std::collections::BTreeSet;

pub(crate) fn verify(
    _root: &Root,
    _files: &BTreeSet<String>,
    _dirs: &BTreeSet<String>,
) -> Result<(), String> {
    Err("UNSUPPORTED_PLATFORM".into())
}
