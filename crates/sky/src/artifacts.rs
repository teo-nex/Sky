// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use std::collections::BTreeMap;
use std::collections::BTreeSet;

use crate::artifact_capture::{self, Change};
use crate::checks::{self, CheckReceipt};
use crate::file_state::MAX_CAPTURE_PER_FILE;
use crate::json::{self, JsonValue};
use crate::native_fs::FileSnapshot;
use crate::private_tree;
use crate::sha256;
use crate::workspace::Prepared;

pub const NO_PROTECTED_CHECKS: &str = "NO_PROTECTED_CHECKS";
pub const CHECKS_FAILED: &str = "CHECKS_FAILED";
pub const NO_CHANGES: &str = "NO_CHANGES";

pub struct Package {
    revision: String,
    digest: String,
    manifest: JsonValue,
    manifest_snapshot: FileSnapshot,
    pub(crate) changes: Vec<Change>,
    pub(crate) captured: BTreeMap<String, Option<FileSnapshot>>,
    contract_digest: String,
    operator_sha256: String,
    artifact_root_dev: u64,
    artifact_root_ino: u64,
}

impl Package {
    pub fn revision(&self) -> &str {
        &self.revision
    }

    pub fn digest(&self) -> &str {
        &self.digest
    }

    pub fn manifest(&self) -> &JsonValue {
        &self.manifest
    }

    pub fn collect(prepared: &Prepared) -> Result<Self, String> {
        if !prepared.is_ready() {
            return Err("workspace is not ready".to_string());
        }
        let initial_capture = artifact_capture::capture(prepared)?;

        // artifact tree empty by strict private_tree membership gate
        let empty_files = BTreeSet::new();
        let empty_dirs = BTreeSet::new();
        private_tree::verify(&prepared.artifacts, &empty_files, &empty_dirs)?;

        let authority = prepared.authority();
        let selected_checks = &authority.draft.checks;
        if selected_checks.is_empty() {
            return Err(NO_PROTECTED_CHECKS.to_string());
        }

        let mut receipts: Vec<CheckReceipt> = Vec::new();
        for check_id in selected_checks {
            let receipt = checks::run_check(prepared, check_id)?;
            if !receipt.passed() {
                return Err(CHECKS_FAILED.to_string());
            }
            if receipt.revision() != initial_capture.revision {
                return Err(format!(
                    "check '{}' receipt revision '{}' != initial capture revision '{}'",
                    check_id,
                    receipt.revision(),
                    initial_capture.revision
                ));
            }
            receipts.push(receipt);
        }

        // Re-capture after all checks and require full capture equality
        let post_checks_capture = artifact_capture::capture(prepared)?;
        if post_checks_capture != initial_capture {
            return Err("capture drifted after executing checks".to_string());
        }

        // no changes => NO_CHANGES
        if post_checks_capture.changes.is_empty() {
            return Err(NO_CHANGES.to_string());
        }

        // Before publishing revalidate empty artifact tree
        private_tree::verify(&prepared.artifacts, &empty_files, &empty_dirs)?;

        let mut changes = post_checks_capture.changes;
        changes.sort_by(|a, b| a.path.cmp(&b.path));

        let mut next_change_idx: usize = 0;
        for ch in &mut changes {
            if let Some(ref after_snap) = ch.after {
                let leaf_name = format!("change-{:04}.bin", next_change_idx);
                next_change_idx += 1;
                let snap = prepared
                    .artifacts
                    .create(&leaf_name, &after_snap.bytes, 0o400)?;
                ch.artifact = Some(leaf_name);
                ch.artifact_snapshot = Some(snap);
            } else {
                ch.artifact = None;
                ch.artifact_snapshot = None;
            }
        }

        // Build canonical JsonValue manifest
        let mut manifest_changes: Vec<JsonValue> = Vec::new();
        for ch in &changes {
            let action = match (&ch.before, &ch.after) {
                (None, Some(_)) => "create",
                (Some(_), Some(_)) => "replace",
                (Some(_), None) => "delete",
                _ => return Err(format!("invalid change combination for path '{}'", ch.path)),
            };

            let before_sha = match &ch.before {
                Some(s) => JsonValue::String(s.sha256.clone()),
                None => JsonValue::Null,
            };

            let after_sha = match &ch.after {
                Some(s) => JsonValue::String(s.sha256.clone()),
                None => JsonValue::Null,
            };

            let mode_val = match &ch.after {
                Some(s) => JsonValue::Number((s.mode & 0o7777).to_string()),
                None => JsonValue::Null,
            };

            let artifact_val = match &ch.artifact {
                Some(name) => JsonValue::String(name.clone()),
                None => JsonValue::Null,
            };

            manifest_changes.push(JsonValue::Object(vec![
                ("path".to_string(), JsonValue::String(ch.path.clone())),
                ("action".to_string(), JsonValue::String(action.to_string())),
                ("before_sha256".to_string(), before_sha),
                ("after_sha256".to_string(), after_sha),
                ("mode".to_string(), mode_val),
                ("artifact".to_string(), artifact_val),
            ]));
        }

        let manifest_receipts: Vec<JsonValue> =
            receipts.iter().map(|r| r.to_json_value()).collect();

        let manifest_val = JsonValue::Object(vec![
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
                "contract_digest".to_string(),
                JsonValue::String(authority.digest.clone()),
            ),
            (
                "operator_sha256".to_string(),
                JsonValue::String(authority.operator_sha256.clone()),
            ),
            (
                "revision".to_string(),
                JsonValue::String(post_checks_capture.revision.clone()),
            ),
            ("changes".to_string(), JsonValue::Array(manifest_changes)),
            ("checks".to_string(), JsonValue::Array(manifest_receipts)),
        ]);

        let manifest_bytes = json::stringify(&manifest_val).into_bytes();
        if manifest_bytes.len() > 4_194_304 {
            return Err("manifest size exceeds 4MiB limit".to_string());
        }

        let manifest_digest = sha256::hex(&manifest_bytes);
        let manifest_snapshot =
            prepared
                .artifacts
                .create("manifest.json", &manifest_bytes, 0o400)?;

        let pkg = Package {
            revision: post_checks_capture.revision,
            digest: manifest_digest,
            manifest: manifest_val,
            manifest_snapshot,
            changes,
            captured: post_checks_capture.files,
            contract_digest: authority.digest.clone(),
            operator_sha256: authority.operator_sha256.clone(),
            artifact_root_dev: prepared.artifacts.dev,
            artifact_root_ino: prepared.artifacts.inode,
        };

        pkg.verify(prepared)?;

        Ok(pkg)
    }

    pub fn verify(&self, prepared: &Prepared) -> Result<(), String> {
        if !prepared.is_ready() {
            return Err("prepared workspace is not ready".to_string());
        }
        prepared.verify()?;

        let authority = prepared.authority();
        if authority.digest != self.contract_digest {
            return Err("authority contract digest mismatch".to_string());
        }
        if authority.operator_sha256 != self.operator_sha256 {
            return Err("authority operator sha256 mismatch".to_string());
        }
        if prepared.artifacts.dev != self.artifact_root_dev
            || prepared.artifacts.inode != self.artifact_root_ino
        {
            return Err("artifact root device/inode mismatch".to_string());
        }

        let curr_capture = artifact_capture::capture(prepared)?;
        if curr_capture.revision != self.revision {
            return Err("captured revision does not match held package revision".to_string());
        }
        if curr_capture.files != self.captured {
            return Err("captured files do not match held capture files".to_string());
        }

        if self.changes.len() != curr_capture.changes.len() {
            return Err(
                "package changes count does not match current capture changes count".to_string(),
            );
        }

        for (held_ch, curr_ch) in self.changes.iter().zip(curr_capture.changes.iter()) {
            if held_ch.path != curr_ch.path
                || held_ch.before != curr_ch.before
                || held_ch.after != curr_ch.after
            {
                return Err(format!(
                    "package change for '{}' does not match current capture change",
                    held_ch.path
                ));
            }
        }

        // Expected artifact tree
        let mut expected_files: BTreeSet<String> = BTreeSet::new();
        expected_files.insert("manifest.json".to_string());
        for ch in &self.changes {
            if let Some(ref art) = ch.artifact {
                if !expected_files.insert(art.clone()) {
                    return Err(format!("duplicate artifact file name '{}'", art));
                }
            }
        }
        let expected_dirs: BTreeSet<String> = BTreeSet::new();

        private_tree::verify(&prepared.artifacts, &expected_files, &expected_dirs)?;

        // Read manifest full snapshot Eq + bytes equal canonical held manifest + sha256==held digest
        let manifest_read = prepared
            .artifacts
            .read("manifest.json", MAX_CAPTURE_PER_FILE)?
            .ok_or_else(|| "manifest.json missing on read".to_string())?;

        if manifest_read != self.manifest_snapshot {
            return Err("manifest read snapshot does not equal held manifest snapshot".to_string());
        }
        let canonical_bytes = json::stringify(&self.manifest).into_bytes();
        if manifest_read.bytes != canonical_bytes {
            return Err(
                "manifest read bytes do not match canonical held manifest bytes".to_string(),
            );
        }
        if manifest_read.sha256 != self.digest {
            return Err("manifest read sha256 does not match held package digest".to_string());
        }
        if (manifest_read.mode & 0o777) != 0o400 {
            return Err("manifest.json mode is not 0400".to_string());
        }

        // Read every payload full snapshot Eq + mode400 + bytes/hash equal original captured after
        for ch in &self.changes {
            match (&ch.after, &ch.artifact, &ch.artifact_snapshot) {
                (Some(after_snap), Some(leaf_name), Some(held_art_snap)) => {
                    let art_read = prepared
                        .artifacts
                        .read(leaf_name, MAX_CAPTURE_PER_FILE)?
                        .ok_or_else(|| format!("artifact leaf '{}' missing on read", leaf_name))?;

                    if art_read != *held_art_snap {
                        return Err(format!(
                            "artifact leaf '{}' snapshot does not match held snapshot",
                            leaf_name
                        ));
                    }
                    if (art_read.mode & 0o777) != 0o400 {
                        return Err(format!("artifact leaf '{}' mode is not 0400", leaf_name));
                    }
                    if art_read.bytes != after_snap.bytes || art_read.sha256 != after_snap.sha256 {
                        return Err(format!(
                            "artifact leaf '{}' content/sha mismatch with captured after state",
                            leaf_name
                        ));
                    }
                }
                (None, None, None) => {}
                _ => {
                    return Err(format!(
                        "unexpected row combination for change '{}'",
                        ch.path
                    ));
                }
            }
        }

        // Recheck capture equality/tree/Prepared.verify before success
        let recheck_capture = artifact_capture::capture(prepared)?;
        if recheck_capture != curr_capture {
            return Err("capture drifted during verify".to_string());
        }
        private_tree::verify(&prepared.artifacts, &expected_files, &expected_dirs)?;
        prepared.verify()?;

        Ok(())
    }
}

impl Package {
    pub(crate) fn capture_native(
        prepared: &Prepared,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<Self, String> {
        if !prepared.is_ready() {
            return Err("workspace is not ready".to_string());
        }
        prepared.verify()?;

        let initial_capture = artifact_capture::capture(prepared)?;

        // artifact tree empty by strict private_tree membership gate
        let empty_files = BTreeSet::new();
        let empty_dirs = BTreeSet::new();
        private_tree::verify(&prepared.artifacts, &empty_files, &empty_dirs)?;

        let authority = prepared.authority();
        let selected_checks = &authority.draft.checks;
        if selected_checks.is_empty() {
            return Err(NO_PROTECTED_CHECKS.to_string());
        }

        if cancel.load(std::sync::atomic::Ordering::Acquire) {
            return Err("CANCELLED".to_string());
        }
        // Capture is not acceptance: the independent reviewer tests these exact bytes.
        let receipts: Vec<CheckReceipt> = Vec::new();

        // Re-capture after all checks and require full capture equality
        let post_checks_capture = artifact_capture::capture(prepared)?;
        if post_checks_capture != initial_capture {
            return Err("capture drifted after executing checks".to_string());
        }

        // no changes => NO_CHANGES
        if post_checks_capture.changes.is_empty() {
            return Err(NO_CHANGES.to_string());
        }

        // Before publishing revalidate empty artifact tree
        private_tree::verify(&prepared.artifacts, &empty_files, &empty_dirs)?;

        let mut changes = post_checks_capture.changes;
        changes.sort_by(|a, b| a.path.cmp(&b.path));

        let mut next_change_idx: usize = 0;
        for ch in &mut changes {
            if let Some(ref after_snap) = ch.after {
                let leaf_name = format!("change-{:04}.bin", next_change_idx);
                next_change_idx += 1;
                let snap = prepared
                    .artifacts
                    .create(&leaf_name, &after_snap.bytes, 0o400)?;
                ch.artifact = Some(leaf_name);
                ch.artifact_snapshot = Some(snap);
            } else {
                ch.artifact = None;
                ch.artifact_snapshot = None;
            }
        }

        // Build canonical JsonValue manifest
        let mut manifest_changes: Vec<JsonValue> = Vec::new();
        for ch in &changes {
            let action = match (&ch.before, &ch.after) {
                (None, Some(_)) => "create",
                (Some(_), Some(_)) => "replace",
                (Some(_), None) => "delete",
                _ => return Err(format!("invalid change combination for path '{}'", ch.path)),
            };

            let before_sha = match &ch.before {
                Some(s) => JsonValue::String(s.sha256.clone()),
                None => JsonValue::Null,
            };

            let after_sha = match &ch.after {
                Some(s) => JsonValue::String(s.sha256.clone()),
                None => JsonValue::Null,
            };

            let mode_val = match &ch.after {
                Some(s) => JsonValue::Number((s.mode & 0o7777).to_string()),
                None => JsonValue::Null,
            };

            let artifact_val = match &ch.artifact {
                Some(name) => JsonValue::String(name.clone()),
                None => JsonValue::Null,
            };

            manifest_changes.push(JsonValue::Object(vec![
                ("path".to_string(), JsonValue::String(ch.path.clone())),
                ("action".to_string(), JsonValue::String(action.to_string())),
                ("before_sha256".to_string(), before_sha),
                ("after_sha256".to_string(), after_sha),
                ("mode".to_string(), mode_val),
                ("artifact".to_string(), artifact_val),
            ]));
        }

        let manifest_receipts: Vec<JsonValue> =
            receipts.iter().map(|r| r.to_json_value()).collect();

        let manifest_val = JsonValue::Object(vec![
            (
                "schema_version".to_string(),
                JsonValue::Number("1".to_string()),
            ),
            (
                "status".to_string(),
                JsonValue::String("captured".to_string()),
            ),
            (
                "verification".to_string(),
                JsonValue::String("pending-independent-review".to_string()),
            ),
            (
                "capability".to_string(),
                JsonValue::String("native-rootless-oci".to_string()),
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
                JsonValue::String(post_checks_capture.revision.clone()),
            ),
            ("changes".to_string(), JsonValue::Array(manifest_changes)),
            ("checks".to_string(), JsonValue::Array(manifest_receipts)),
        ]);

        let manifest_bytes = json::stringify(&manifest_val).into_bytes();
        if manifest_bytes.len() > 4_194_304 {
            return Err("manifest size exceeds 4MiB limit".to_string());
        }

        let manifest_digest = sha256::hex(&manifest_bytes);
        let manifest_snapshot =
            prepared
                .artifacts
                .create("manifest.json", &manifest_bytes, 0o400)?;

        let pkg = Package {
            revision: post_checks_capture.revision,
            digest: manifest_digest,
            manifest: manifest_val,
            manifest_snapshot,
            changes,
            captured: post_checks_capture.files,
            contract_digest: authority.digest.clone(),
            operator_sha256: authority.operator_sha256.clone(),
            artifact_root_dev: prepared.artifacts.dev,
            artifact_root_ino: prepared.artifacts.inode,
        };

        pkg.verify(prepared)?;

        Ok(pkg)
    }
}
