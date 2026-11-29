// SPDX-License-Identifier: MPL-2.0
pub use crate::native_mutation_error::{MutationError, MutationProgress};

// Windows workspace mutation exists, but source Apply is a separate unsupported
// authority. All Approval.apply paths acquire this guard before touching source.
pub(crate) struct ApplyLock {
    _private: (),
}
impl crate::native_fs::Root {
    pub(crate) fn lock_apply(&self) -> Result<ApplyLock, String> {
        Err("WINDOWS_SOURCE_APPLY_UNSUPPORTED".into())
    }
}
