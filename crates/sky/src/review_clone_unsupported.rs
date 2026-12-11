// SPDX-License-Identifier: MPL-2.0
use crate::artifacts::Package;
use crate::workspace::Prepared;
use std::path::Path;

pub(crate) fn prepare(
    _producer: &Prepared,
    _package: &Package,
    _run: &Path,
) -> Result<Prepared, String> {
    Err("UNSUPPORTED_PLATFORM".into())
}
