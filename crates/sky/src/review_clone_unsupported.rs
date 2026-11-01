// SPDX-License-Identifier: MPL-2.0
use std::path::Path;
use crate::artifacts::Package;
use crate::workspace::Prepared;

pub(crate) fn prepare(_producer: &Prepared, _package: &Package, _run: &Path) -> Result<Prepared, String> {
    Err("UNSUPPORTED_PLATFORM".into())
}
