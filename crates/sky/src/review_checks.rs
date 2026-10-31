// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use crate::artifact_capture;
use crate::checks::{self, CheckReceipt};
use crate::workspace::Prepared;

pub(crate) fn repeat(
    prepared: &Prepared,
    expected_revision: &str,
) -> Result<Vec<CheckReceipt>, String> {
    let initial_capture = artifact_capture::capture(prepared)?;
    if initial_capture.revision != expected_revision {
        return Err("REVISION_MISMATCH".to_string());
    }

    let authority = prepared.authority();
    let checks = &authority.draft.checks;
    if checks.is_empty() {
        return Err("NO_PROTECTED_CHECKS".to_string());
    }

    let mut receipts = Vec::new();
    for id in checks {
        let receipt = checks::run_check(prepared, id)?;
        if !receipt.passed() {
            return Err("CHECKS_FAILED".to_string());
        }
        if receipt.revision() != expected_revision {
            return Err("REVISION_MISMATCH".to_string());
        }
        receipts.push(receipt);
    }

    let post_capture = artifact_capture::capture(prepared)?;
    if post_capture != initial_capture || post_capture.revision != expected_revision {
        return Err("capture drifted after executing checks".to_string());
    }

    Ok(receipts)
}
