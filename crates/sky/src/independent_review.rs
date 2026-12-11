// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use std::collections::BTreeSet;
use std::path::Path;

use crate::artifact_capture::{self, Capture};
use crate::artifacts::Package;
use crate::checks::CheckReceipt;
use crate::file_state::MAX_CAPTURE_PER_FILE;
use crate::json::{self, JsonValue};
use crate::native_fs::FileSnapshot;
use crate::private_tree;
use crate::review_checks;
use crate::review_clone;
use crate::sha256;
use crate::workspace::Prepared;

pub struct Review {
    clone: Prepared,
    reviewer_capture: Capture,
    receipt_snapshot: FileSnapshot,
    receipt_value: JsonValue,
    receipt_digest: String,
    package_digest: String,
    contract_digest: String,
    operator_sha256: String,
    revision: String,
    native_receipts: Option<Vec<CheckReceipt>>,
}

#[cfg(all(test, unix))]
#[path = "native_snapshot_tests.rs"]
pub(crate) mod native_snapshot_tests;

impl Review {
    pub fn run(producer: &Prepared, package: &Package, run: &Path) -> Result<Self, String> {
        let clone = review_clone::prepare(producer, package, run)?;

        let reviewer_capture = artifact_capture::capture(&clone)?;
        if reviewer_capture.revision != package.revision() {
            return Err("reviewer capture revision mismatch with package revision".to_string());
        }

        let fresh_receipts = review_checks::repeat(&clone, package.revision())?;

        let post_checks_capture = artifact_capture::capture(&clone)?;
        if post_checks_capture != reviewer_capture {
            return Err("reviewer capture drifted after executing checks".to_string());
        }

        package.verify(producer)?;

        let empty_files = BTreeSet::new();
        let empty_dirs = BTreeSet::new();
        private_tree::verify(&clone.artifacts, &empty_files, &empty_dirs)?;

        let authority = producer.authority();
        let receipt_checks: Vec<JsonValue> =
            fresh_receipts.iter().map(|r| r.to_json_value()).collect();

        let receipt_value = JsonValue::Object(vec![
            (
                "schema_version".to_string(),
                JsonValue::Number("1".to_string()),
            ),
            (
                "status".to_string(),
                JsonValue::String("verified".to_string()),
            ),
            (
                "capability".to_string(),
                JsonValue::String(crate::checks::LOCAL_CHECK_CAPABILITY.to_string()),
            ),
            (
                "stage".to_string(),
                JsonValue::String("independent-review".to_string()),
            ),
            (
                "package_digest".to_string(),
                JsonValue::String(package.digest().to_string()),
            ),
            (
                "contract_digest".to_string(),
                JsonValue::String(authority.digest.clone()),
            ),
            (
                "operator_sha256".to_string(),
                JsonValue::String(authority.operator_sha256.clone()),
            ),
            (
                "revision".to_string(),
                JsonValue::String(package.revision().to_string()),
            ),
            ("checks".to_string(), JsonValue::Array(receipt_checks)),
        ]);

        let canonical_bytes = json::stringify(&receipt_value).into_bytes();
        if canonical_bytes.len() > 4_194_304 {
            return Err("review receipt size exceeds 4MiB limit".to_string());
        }

        let receipt_digest = sha256::hex(&canonical_bytes);
        let receipt_snapshot = clone
            .artifacts
            .create("review.json", &canonical_bytes, 0o400)?;

        let mut expected_files = BTreeSet::new();
        expected_files.insert("review.json".to_string());
        private_tree::verify(&clone.artifacts, &expected_files, &empty_dirs)?;

        let review = Review {
            clone,
            reviewer_capture,
            receipt_snapshot,
            receipt_value,
            receipt_digest,
            package_digest: package.digest().to_string(),
            contract_digest: authority.digest.clone(),
            operator_sha256: authority.operator_sha256.clone(),
            revision: package.revision().to_string(),
            native_receipts: None,
        };

        review.verify(producer, package)?;

        Ok(review)
    }

    pub fn verify(&self, producer: &Prepared, package: &Package) -> Result<(), String> {
        package.verify(producer)?;

        if !self.clone.is_ready() {
            return Err("reviewer clone workspace is not ready".to_string());
        }
        self.clone.verify()?;

        let curr_capture = artifact_capture::capture(&self.clone)?;
        if curr_capture != self.reviewer_capture {
            return Err("reviewer capture drifted from held capture".to_string());
        }

        if self.revision != package.revision() {
            return Err("held revision does not match package revision".to_string());
        }
        if curr_capture.revision != self.revision {
            return Err("captured revision does not match held revision".to_string());
        }
        if self.package_digest != package.digest() {
            return Err("held package digest does not match current package digest".to_string());
        }

        let producer_auth = producer.authority();
        let clone_auth = self.clone.authority();
        if producer_auth.digest != self.contract_digest || clone_auth.digest != self.contract_digest
        {
            return Err("contract digest mismatch".to_string());
        }
        if producer_auth.operator_sha256 != self.operator_sha256
            || clone_auth.operator_sha256 != self.operator_sha256
        {
            return Err("operator sha256 mismatch".to_string());
        }
        if self.clone.sealed() != producer.sealed() {
            return Err("sealed contract mismatch between reviewer clone and producer".to_string());
        }
        if self.clone.policy() != producer.policy() {
            return Err("policy mismatch between reviewer clone and producer".to_string());
        }
        if self.clone.state.source.dev != producer.state.source.dev
            || self.clone.state.source.inode != producer.state.source.inode
            || self.clone.state.source.path != producer.state.source.path
        {
            return Err(
                "source root identity mismatch between reviewer clone and producer".to_string(),
            );
        }
        if self.clone.state.originals != producer.state.originals {
            return Err(
                "source originals mismatch between reviewer clone and producer".to_string(),
            );
        }
        if self.clone.rules != producer.rules {
            return Err("rules mismatch between reviewer clone and producer".to_string());
        }
        let clone_keys: BTreeSet<_> = self.clone.authority_files.keys().collect();
        let producer_keys: BTreeSet<_> = producer.authority_files.keys().collect();
        if clone_keys != producer_keys
            || self.clone.authority_files.iter().any(|(k, s)| {
                let ps = &producer.authority_files[k];
                s.bytes != ps.bytes || s.sha256 != ps.sha256 || s.mode != ps.mode
            })
        {
            return Err("authority files mismatch between reviewer clone and producer".to_string());
        }

        let receipt_read = self
            .clone
            .artifacts
            .read("review.json", MAX_CAPTURE_PER_FILE)?
            .ok_or_else(|| "review.json missing on read".to_string())?;

        if receipt_read != self.receipt_snapshot {
            return Err("review.json snapshot does not equal held receipt snapshot".to_string());
        }
        if (receipt_read.mode & 0o777) != 0o400 {
            return Err("review.json mode is not 0400".to_string());
        }
        let canonical_bytes = json::stringify(&self.receipt_value).into_bytes();
        if receipt_read.bytes != canonical_bytes {
            return Err(
                "review.json read bytes do not match canonical held receipt bytes".to_string(),
            );
        }
        if receipt_read.sha256 != self.receipt_digest {
            return Err("review.json read sha256 does not match held receipt digest".to_string());
        }

        let mut expected_files = BTreeSet::new();
        expected_files.insert("review.json".to_string());
        let expected_dirs = BTreeSet::new();
        private_tree::verify(&self.clone.artifacts, &expected_files, &expected_dirs)?;

        let recheck_capture = artifact_capture::capture(&self.clone)?;
        if recheck_capture != curr_capture {
            return Err("reviewer capture drifted during verify".to_string());
        }
        self.clone.verify()?;

        Ok(())
    }

    pub fn digest(&self) -> &str {
        &self.receipt_digest
    }

    pub fn package_digest(&self) -> &str {
        &self.package_digest
    }

    pub fn revision(&self) -> &str {
        &self.revision
    }

    pub fn receipt(&self) -> &JsonValue {
        &self.receipt_value
    }

    pub fn workspace(&self) -> &Path {
        self.clone.workspace()
    }

    pub(crate) fn accept_again(
        &self,
        producer: &Prepared,
        package: &Package,
    ) -> Result<Vec<CheckReceipt>, String> {
        self.verify(producer, package)?;
        let new_receipts = review_checks::repeat(&self.clone, self.revision())?;
        self.verify(producer, package)?;
        Ok(new_receipts)
    }
}

impl Review {
    #[cfg(all(test, unix))]
    pub(crate) fn run_native(
        producer: &Prepared,
        package: &Package,
        run: &Path,
        executor: &mut crate::worker_tools::ProtectedNativeChecks,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<Self, String> {
        Self::run_native_with_snapshot(producer, package, run, executor, cancel, None)
    }

    pub(crate) fn run_native_with_snapshot(
        producer: &Prepared,
        package: &Package,
        run: &Path,
        executor: &mut crate::worker_tools::ProtectedNativeChecks,
        cancel: &std::sync::atomic::AtomicBool,
        verified: Option<crate::worker_tools::VerifiedNativeSnapshot>,
    ) -> Result<Self, String> {
        if cancel.load(std::sync::atomic::Ordering::Acquire) {
            return Err("CANCELLED".to_string());
        }
        let clone = review_clone::prepare(producer, package, run)?;

        let reviewer_capture = artifact_capture::capture(&clone)?;
        if reviewer_capture.revision != package.revision() {
            return Err("reviewer capture revision mismatch with package revision".to_string());
        }

        let fresh_receipts = match &verified {
            Some(proof) => proof.receipts_for(producer)?,
            None => Self::repeat_native(&clone, package.revision(), executor, cancel)?,
        };

        let post_checks_capture = artifact_capture::capture(&clone)?;
        if post_checks_capture != reviewer_capture {
            return Err("reviewer capture drifted after executing checks".to_string());
        }

        package.verify(producer)?;
        if let Some(proof) = &verified {
            proof.receipts_for(producer)?;
        }

        let empty_files = BTreeSet::new();
        let empty_dirs = BTreeSet::new();
        private_tree::verify(&clone.artifacts, &empty_files, &empty_dirs)?;

        let authority = producer.authority();
        let receipt_checks: Vec<JsonValue> =
            fresh_receipts.iter().map(|r| r.to_json_value()).collect();

        let receipt_value = JsonValue::Object(vec![
            (
                "schema_version".to_string(),
                JsonValue::Number("1".to_string()),
            ),
            (
                "status".to_string(),
                JsonValue::String("verified".to_string()),
            ),
            (
                "capability".to_string(),
                JsonValue::String("native-rootless-oci".to_string()),
            ),
            (
                "stage".to_string(),
                JsonValue::String(
                    if verified.is_some() {
                        "snapshot-review"
                    } else {
                        "independent-review"
                    }
                    .to_string(),
                ),
            ),
            (
                "verification_origin".to_string(),
                JsonValue::String(
                    if verified.is_some() {
                        "model-code-verify"
                    } else {
                        "independent-review"
                    }
                    .to_string(),
                ),
            ),
            (
                "execution_profile_sha256".to_string(),
                verified
                    .as_ref()
                    .map(|proof| JsonValue::String(proof.execution_profile_digest().to_string()))
                    .unwrap_or(JsonValue::Null),
            ),
            (
                "package_digest".to_string(),
                JsonValue::String(package.digest().to_string()),
            ),
            (
                "contract_digest".to_string(),
                JsonValue::String(authority.digest.clone()),
            ),
            (
                "operator_sha256".to_string(),
                JsonValue::String(authority.operator_sha256.clone()),
            ),
            (
                "revision".to_string(),
                JsonValue::String(package.revision().to_string()),
            ),
            ("checks".to_string(), JsonValue::Array(receipt_checks)),
        ]);

        let canonical_bytes = json::stringify(&receipt_value).into_bytes();
        if canonical_bytes.len() > 4_194_304 {
            return Err("review receipt size exceeds 4MiB limit".to_string());
        }

        let receipt_digest = sha256::hex(&canonical_bytes);
        let receipt_snapshot = clone
            .artifacts
            .create("review.json", &canonical_bytes, 0o400)?;

        let mut expected_files = BTreeSet::new();
        expected_files.insert("review.json".to_string());
        private_tree::verify(&clone.artifacts, &expected_files, &empty_dirs)?;

        let review = Review {
            clone,
            reviewer_capture,
            receipt_snapshot,
            receipt_value,
            receipt_digest,
            package_digest: package.digest().to_string(),
            contract_digest: authority.digest.clone(),
            operator_sha256: authority.operator_sha256.clone(),
            revision: package.revision().to_string(),
            native_receipts: Some(fresh_receipts),
        };

        review.verify(producer, package)?;

        Ok(review)
    }

    pub(crate) fn accept_verified_native(
        &self,
        producer: &Prepared,
        package: &Package,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<Vec<CheckReceipt>, String> {
        if cancel.load(std::sync::atomic::Ordering::Acquire) {
            return Err("CANCELLED".to_string());
        }
        self.verify(producer, package)?;
        // Only in-process receipts from the completed, cleaned-up native review qualify.
        // JSON, model verification, and single-process reviews cannot create this proof.
        let receipts = self
            .native_receipts
            .as_ref()
            .ok_or_else(|| "missing typed native review receipts".to_string())?;
        let selected = &producer.authority().draft.checks;
        if selected.is_empty() || receipts.len() != selected.len() {
            return Err("incomplete native review receipts".to_string());
        }
        let mut seen = BTreeSet::new();
        for (id, receipt) in selected.iter().zip(receipts) {
            if receipt.id() != id || !seen.insert(receipt.id()) {
                return Err("native review receipt selection mismatch".to_string());
            }
            receipt.verify_native_acceptance(&self.clone, self.revision())?;
        }
        let held = JsonValue::Array(receipts.iter().map(CheckReceipt::to_json_value).collect());
        if self.receipt_value.get("checks") != Some(&held) {
            return Err("native review receipt evidence mismatch".to_string());
        }
        if cancel.load(std::sync::atomic::Ordering::Acquire) {
            return Err("CANCELLED".to_string());
        }
        Ok(receipts.clone())
    }

    fn repeat_native(
        prepared: &Prepared,
        expected_revision: &str,
        executor: &mut crate::worker_tools::ProtectedNativeChecks,
        cancel: &std::sync::atomic::AtomicBool,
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
            let receipt = executor.run(prepared, id, cancel)?;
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
}
