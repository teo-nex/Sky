// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::artifacts::Package;
use crate::checks;
use crate::command_spec::CommandPaths;
use crate::json::JsonValue;
use crate::model_client::Deadline;
use crate::sealed::PolicyRow;
use crate::session::Session;
use crate::tool_protocol::{error_response, ok_response};
use crate::workspace::Prepared;

pub const COMMAND_DENIED: &str = "COMMAND_DENIED";
pub const UNSUPPORTED_COMMAND_CAPABILITY: &str = "UNSUPPORTED_COMMAND_CAPABILITY";
pub const INVALID_ARGUMENTS: &str = "INVALID_ARGUMENTS";
pub const INTEGRITY_ERROR: &str = "INTEGRITY_ERROR";
pub const CANCELLED: &str = "CANCELLED";
pub const BUDGET_EXHAUSTED: &str = "BUDGET_EXHAUSTED";
pub const SESSION_TERMINAL: &str = "SESSION_TERMINAL";

const CLEANUP_MARGIN_SECS: u64 = 2;

pub(crate) struct VerifiedNativeSnapshot {
    capture: crate::artifact_capture::Capture,
    receipts: Vec<checks::CheckReceipt>,
    source: (std::path::PathBuf, u64, u64),
    workspace: (std::path::PathBuf, u64, u64),
    contract_digest: String,
    operator_sha256: String,
    execution_profile_digest: String,
}

#[cfg(all(test, unix))]
#[path = "verified_snapshot_tests.rs"]
mod verified_snapshot_tests;

impl VerifiedNativeSnapshot {
    fn seal(
        prepared: &Prepared,
        capture: crate::artifact_capture::Capture,
        receipts: Vec<checks::CheckReceipt>,
        execution_profile_digest: String,
    ) -> Result<Self, String> {
        let authority = prepared.authority();
        let proof = Self {
            capture, receipts,
            source: Self::identity(&prepared.state.source),
            workspace: Self::identity(&prepared.workspace),
            contract_digest: authority.digest.clone(),
            operator_sha256: authority.operator_sha256.clone(),
            execution_profile_digest,
        };
        proof.receipts_for(prepared)?;
        Ok(proof)
    }

    fn identity(root: &crate::native_fs::Root) -> (std::path::PathBuf, u64, u64) {
        (root.path.clone(), root.dev, root.inode)
    }

    pub(crate) fn receipts_for(&self, prepared: &Prepared) -> Result<Vec<checks::CheckReceipt>, String> {
        prepared.verify()?;
        let authority = prepared.authority();
        if !prepared.is_ready()
            || self.source != Self::identity(&prepared.state.source)
            || self.workspace != Self::identity(&prepared.workspace)
            || self.contract_digest != authority.digest
            || self.operator_sha256 != authority.operator_sha256
            || self.execution_profile_digest.len() != 64
            || crate::artifact_capture::capture(prepared)? != self.capture
            || self.receipts.is_empty() || self.receipts.len() != authority.draft.checks.len()
        {
            return Err("verified native snapshot no longer matches producer".to_string());
        }
        let mut seen = std::collections::BTreeSet::new();
        for (id, receipt) in authority.draft.checks.iter().zip(&self.receipts) {
            if receipt.id() != id || !seen.insert(receipt.id()) {
                return Err("verified native snapshot check selection mismatch".to_string());
            }
            receipt.verify_native_acceptance(prepared, &self.capture.revision)?;
        }
        Ok(self.receipts.clone())
    }

    pub(crate) fn execution_profile_digest(&self) -> &str { &self.execution_profile_digest }
}

pub struct Tools<'supervisor,'roots> {
    prepared: Prepared,
    session: Session,
    deadline: Deadline,
    request_deadline: Deadline,
    poisoned: bool,
    native: Option<NativeBackend<'supervisor,'roots>>,
    verified_native: Option<VerifiedNativeSnapshot>,
    ui: crate::ui_guard::UiTools,
}

impl<'supervisor,'roots> Tools<'supervisor,'roots> {
    pub fn open(prepared: Prepared, session_private: &Path) -> Result<Self, String> {
        if !prepared.is_ready() {
            return Err("workspace is not ready".to_string());
        }
        prepared.verify()?;

        let authority = prepared.authority();
        let seconds = authority.draft.budgets.seconds;
        let deadline = Deadline::after_secs(seconds).ok_or_else(|| "deadline overflow".to_string())?;

        let session = Session::open(
            prepared.workspace(),
            prepared.sealed(),
            prepared.policy(),
            session_private,
        )?;

        Ok(Tools {
            prepared,
            session,
            deadline,
            request_deadline: Deadline::Unlimited,
            poisoned: false,
            native: None,
            verified_native: None,
            ui: crate::ui_guard::UiTools::new(),
        })
    }

    pub fn attach_ui(
        &mut self,
        kind: crate::ui_guard::UiKind,
        grant: crate::ui_guard::OperatorGrant,
        adapter: Box<dyn crate::ui_guard::Adapter>,
    ) -> Result<(), String> {
        if self.used() != 0 || self.is_terminal() || std::time::Instant::now() >= self.deadline {
            return Err("cannot attach ui to active or terminal session".to_string());
        }
        self.prepared.verify()?;
        self.ui.attach(kind, grant, adapter).map_err(|e| e.to_string())
    }

    pub fn ui_enabled(&self, kind: crate::ui_guard::UiKind) -> bool {
        self.ui.enabled(kind)
    }

    pub(crate) fn has_fresh_read(&self, path: &str) -> bool {
        self.session.fresh_reads.get(path).is_some_and(|hash|
            self.session.state.hashes().get(path).is_some_and(|current| current.as_ref() == Some(hash)))
    }

    pub fn used(&self) -> u64 {
        self.session.gate.used()
    }

    pub(crate) fn candidate_receipt(&self, expected: &str) -> Result<JsonValue, String> {
        let (revision, snapshot, directories) = checks::workspace_revision_snapshot(&self.prepared)?;
        if revision != expected {
            return Err(INTEGRITY_ERROR.into());
        }
        let mut files = snapshot.baseline;
        for rule in snapshot.project_rules {
            files.insert(rule.source, Some(rule.sha256));
        }
        Ok(JsonValue::Object(vec![
            ("revision".into(), JsonValue::String(revision)),
            ("files".into(), JsonValue::Object(
                files.into_iter().filter_map(|(path, hash)| hash.map(|hash| (path, JsonValue::String(hash)))).collect()
            )),
            ("directories".into(), JsonValue::Array(directories.into_iter().map(JsonValue::String).collect())),
        ]))
    }

    pub fn is_terminal(&self) -> bool {
        self.poisoned || self.session.is_terminal() || self.native_quarantined()
    }

    pub fn deadline(&self) -> Deadline {
        self.deadline
    }

    // Each request can shorten execution, but cannot extend the sealed session budget.
    pub(crate) fn set_request_deadline(&mut self, deadline: Deadline) {
        self.request_deadline = deadline;
    }

    fn execution_deadline(&self) -> Deadline {
        self.deadline.min(self.request_deadline)
    }

    pub fn prepared(&self) -> &Prepared {
        &self.prepared
    }

    pub fn into_prepared(self) -> Result<Prepared, String> {
        if self.poisoned || self.session.state.is_poisoned() {
            return Err("session is poisoned by integrity error".to_string());
        }
        if self.is_terminal() {
            return Err("session is terminal".to_string());
        }
        self.prepared.verify()?;
        Ok(self.prepared)
    }

    pub(crate) fn into_native_delivery(mut self) -> Result<(Prepared, Option<VerifiedNativeSnapshot>), String> {
        let proof = self.verified_native.take().filter(|proof| proof.receipts_for(&self.prepared).is_ok());
        Ok((self.into_prepared()?, proof))
    }

    pub fn package(&mut self) -> Result<Package, String> {
        if self.is_terminal() || self.session.state.is_poisoned() {
            return Err("session is terminal or poisoned".to_string());
        }
        if Instant::now() >= self.execution_deadline() {
            self.session.gate.close();
            return Err("deadline expired".to_string());
        }
        let pkg = match Package::collect(&self.prepared) {
            Ok(p) => p,
            Err(e) => {
                self.poisoned = true;
                self.session.gate.close();
                return Err(e);
            }
        };
        self.session.gate.close();
        Ok(pkg)
    }

    fn check_deadline_and_cancel(&mut self, cancel: &AtomicBool) -> Option<&'static str> {
        if cancel.load(Ordering::Relaxed) {
            return Some(CANCELLED);
        }
        if Instant::now() >= self.execution_deadline() {
            self.session.gate.close();
            return Some(BUDGET_EXHAUSTED);
        }
        None
    }

    pub fn dispatch(&mut self, line: &str, cancel: &AtomicBool) -> JsonValue {
        self.dispatch_with_read_limit(line, cancel, crate::tool_text::MAX_CHAR_CAP)
    }

    pub(crate) fn dispatch_with_read_limit(
        &mut self, line: &str, cancel: &AtomicBool, read_limit: usize,
    ) -> JsonValue {
        if self.poisoned || self.session.state.is_poisoned() || self.native_quarantined() {
            self.poisoned = true;
            self.session.gate.close();
        }

        let is_cancel = cancel.load(Ordering::Relaxed);
        let is_expired = Instant::now() >= self.execution_deadline();
        let is_blocked = is_cancel || is_expired || self.is_terminal();

        let parsed_tool = crate::json::parse(line).ok().and_then(|v| v.get("tool").and_then(JsonValue::as_str).map(str::to_string));
        if !matches!(parsed_tool.as_deref(), Some("code_task" | "code_read" | "code_search" | "code_knowledge" | "code_tools" | "code_compute")) {
            self.verified_native = None;
        }
        let is_core = match crate::json::parse(line) {
            Ok(JsonValue::Object(map)) => map.iter().any(|(k, v)| {
                k == "tool"
                    && matches!(
                        v,
                        JsonValue::String(s)
                            if matches!(
                                s.as_str(),
                                "code_task" | "code_read" | "code_search" | "code_change" | "code_write" | "code_compute"
                            )
                    )
            }),
            _ => false,
        };

        if is_core && !is_blocked {
            let resp = self.session.dispatch_with_read_limit(line, read_limit);
            if self.session.state.is_poisoned() {
                self.poisoned = true;
            }
            return resp;
        }

        let req = match self.session.gate.enter(line) {
            Ok(r) => r,
            Err(resp) => return resp,
        };

        if is_cancel {
            self.session.gate.close();
            return error_response(Some(&req.id), CANCELLED);
        }
        if is_expired {
            self.session.gate.close();
            return error_response(Some(&req.id), BUDGET_EXHAUSTED);
        }
        if self.poisoned || self.session.state.is_poisoned() {
            self.session.gate.close();
            return error_response(Some(&req.id), INTEGRITY_ERROR);
        }
        if self.is_terminal() {
            return error_response(Some(&req.id), SESSION_TERMINAL);
        }

        if let Err(_) = self.session.state.refresh() {
            self.session.gate.close();
            self.poisoned = true;
            return error_response(Some(&req.id), INTEGRITY_ERROR);
        }

        self.session.fresh_reads.retain(|path, hash| {
            match self.session.state.hashes().get(path) {
                Some(Some(curr_hash)) => curr_hash == hash,
                _ => false,
            }
        });

        let resp = match req.tool.as_str() {
            "code_run" => self.dispatch_code_run(&req.id, &req.arguments, cancel),
            "code_verify" => self.dispatch_code_verify(&req.id, &req.arguments, cancel),
            "code_knowledge" => crate::session::guidance::dispatch(&req.id, &req.arguments),
            "code_tools" => {
                let draft = &self.prepared().authority().draft;
                let run = !draft.commands.is_empty() && !crate::model_interface::duplicate_run(draft, self.prepared().policy());
                let names = crate::model_economy::catalog_names(
                    self.ui_enabled(crate::ui_guard::UiKind::Browser),
                    self.ui_enabled(crate::ui_guard::UiKind::Computer), run);
                crate::model_economy::load(&req.id, &req.arguments, &names)
            },
            "code_browser" => self.dispatch_ui(&req.id, crate::ui_guard::UiKind::Browser, &req.arguments, cancel),
            "code_computer" => self.dispatch_ui(&req.id, crate::ui_guard::UiKind::Computer, &req.arguments, cancel),
            "code_ui" => error_response(Some(&req.id), crate::session::TOOL_UNAVAILABLE),
            _ => error_response(Some(&req.id), crate::session::TOOL_UNAVAILABLE),
        };
        if resp.get("ok").and_then(|v| v.as_bool()) == Some(false)
            && matches!(resp.get("code").and_then(|v| v.as_str()), Some(CANCELLED | BUDGET_EXHAUSTED))
        {
            self.session.gate.close();
        }
        resp
    }

    fn dispatch_code_run(
        &mut self,
        id: &str,
        args: &JsonValue,
        cancel: &AtomicBool,
    ) -> JsonValue {
        self.dispatch_code_run_with(id, args, cancel, crate::command::execute_until)
    }

    fn dispatch_code_run_with(
        &mut self,
        id: &str,
        args: &JsonValue,
        cancel: &AtomicBool,
        execute: impl FnOnce(&PolicyRow, &CommandPaths, &AtomicBool, Deadline)
            -> Result<crate::command::CommandReceipt, String>,
    ) -> JsonValue {
        let cmd_id = match self.parse_run_args(args) {
            Ok(cid) => cid,
            Err(code) => return error_response(Some(id), code),
        };

        let authority = self.prepared.authority();
        if !authority.draft.commands.iter().any(|c| c == &cmd_id) {
            return error_response(Some(id), COMMAND_DENIED);
        }

        let policy_row = match self.prepared.policy().commands.iter().find(|row| row.id == cmd_id) {
            Some(r) => r,
            None => return error_response(Some(id), COMMAND_DENIED),
        };

        if self
            .native
            .as_ref()
            .map_or(false, |b| is_native_argv(&policy_row.argv, b.profile.schema_version))
        {
            return self.dispatch_native_code_run(id, &cmd_id, cancel);
        }
        let effective_argv = match validate_and_normalize_argv(&policy_row.argv) {
            Ok(argv) => argv,
            Err(_) => return error_response(Some(id), UNSUPPORTED_COMMAND_CAPABILITY),
        };

        let work_deadline = match crate::execution_budget::before_cleanup(
            self.execution_deadline(), Duration::from_secs(CLEANUP_MARGIN_SECS),
        ) {
            Some(deadline) => deadline,
            None => {
                self.session.gate.close();
                return error_response(Some(id), BUDGET_EXHAUSTED);
            }
        };

        if cancel.load(Ordering::Relaxed) {
            return error_response(Some(id), CANCELLED);
        }

        // workspace_revision opens with the same prepared.verify internally;
        // a separate outer verify in the same window is a literal duplicate.
        let initial_rev = match checks::workspace_revision(&self.prepared) {
            Ok(r) => r,
            Err(_) => {
                self.session.gate.close();
                self.poisoned = true;
                return error_response(Some(id), INTEGRITY_ERROR);
            }
        };

        let execution_row = PolicyRow {
            id: policy_row.id.clone(),
            argv: effective_argv,
            cwd: policy_row.cwd.clone(),
            timeout: policy_row.timeout,
        };

        let command_paths = CommandPaths {
            workspace: std::path::PathBuf::from(self.prepared.workspace()),
            scratch: std::path::PathBuf::from(self.prepared.scratch()),
            extra_read: Vec::new(),
        };

        let exec_res = execute(&execution_row, &command_paths, cancel, work_deadline);

        // workspace_revision opens with the same prepared.verify internally;
        // a separate outer verify in the same window is a literal duplicate.
        let post_rev = checks::workspace_revision(&self.prepared);
        let integrity_ok = match &post_rev {
            Ok(r) => r == &initial_rev,
            Err(_) => false,
        };

        if !integrity_ok {
            self.session.gate.close();
            self.poisoned = true;
            return error_response(Some(id), INTEGRITY_ERROR);
        }

        if cancel.load(Ordering::Relaxed) {
            return error_response(Some(id), CANCELLED);
        }
        if Instant::now() >= self.execution_deadline() {
            self.session.gate.close();
            return error_response(Some(id), BUDGET_EXHAUSTED);
        }

        let receipt = match exec_res {
            Ok(rc) => rc,
            Err(error) if error == CANCELLED || error == BUDGET_EXHAUSTED => {
                self.session.gate.close();
                return error_response(Some(id), &error);
            }
            Err(_) => {
                return error_response(Some(id), crate::command::COMMAND_FAILED);
            }
        };

        let failed = receipt.exit_code != Some(0) || receipt.timed_out;

        let exit_code_val = match receipt.exit_code {
            Some(c) => JsonValue::Number(c.to_string()),
            None => JsonValue::Null,
        };

        let command_val = JsonValue::Object(vec![
            ("exit_code".to_string(), exit_code_val),
            ("timed_out".to_string(), JsonValue::Bool(receipt.timed_out)),
            ("wall_seconds".to_string(), JsonValue::Number(receipt.wall_seconds.to_string())),
            ("stdout".to_string(), JsonValue::String(receipt.stdout)),
            ("stderr".to_string(), JsonValue::String(receipt.stderr)),
            ("output_truncated".to_string(), JsonValue::Bool(receipt.output_truncated)),
        ]);

        let fields = vec![
            ("command".to_string(), command_val),
            ("revision".to_string(), JsonValue::String(initial_rev)),
            ("capability".to_string(), JsonValue::String(crate::checks::LOCAL_CHECK_CAPABILITY.to_string())),
        ];

        if failed {
            let mut resp = error_response(Some(id), crate::command::COMMAND_FAILED);
            if let JsonValue::Object(ref mut obj) = resp {
                obj.extend(fields);
            }
            resp
        } else {
            ok_response(id, fields)
        }
    }

    fn parse_run_args(&self, args: &JsonValue) -> Result<String, &'static str> {
        let map = match args.as_object() {
            Some(m) => m,
            None => return Err(INVALID_ARGUMENTS),
        };

        let mut id_val: Option<String> = None;
        for (k, v) in map {
            if k == "id" {
                match v.as_str() {
                    Some(s) => id_val = Some(s.to_string()),
                    None => return Err(INVALID_ARGUMENTS),
                }
            } else {
                return Err(INVALID_ARGUMENTS);
            }
        }

        id_val.ok_or(INVALID_ARGUMENTS)
    }

    fn dispatch_code_verify(
        &mut self,
        id: &str,
        args: &JsonValue,
        cancel: &AtomicBool,
    ) -> JsonValue {
        if crate::model_completion::verify_arguments(args).is_err() {
            return error_response(Some(id), INVALID_ARGUMENTS);
        }

        let authority = self.prepared.authority();
        let selected_checks = authority.draft.checks.clone();
        if selected_checks.is_empty() {
            return error_response(Some(id), COMMAND_DENIED);
        }

        for check_id in &selected_checks {
            if !self.prepared.policy().checks.iter().any(|r| r.id == *check_id) {
                return error_response(Some(id), COMMAND_DENIED);
            }
        }

        let native_checks = self.native.as_ref().is_some_and(|backend|
            selected_checks.iter().all(|check_id| self.prepared.policy().checks.iter()
                .find(|row| row.id == *check_id)
                .is_some_and(|row| is_native_argv(&row.argv, backend.profile.schema_version))));
        let work_deadline = match crate::execution_budget::before_cleanup(
            self.execution_deadline(), Duration::from_secs(CLEANUP_MARGIN_SECS),
        ) {
            Some(deadline) => deadline,
            None => {
                self.session.gate.close();
                return error_response(Some(id), BUDGET_EXHAUSTED);
            }
        };

        if cancel.load(Ordering::Relaxed) {
            return error_response(Some(id), CANCELLED);
        }

        // workspace_revision opens with the same prepared.verify internally;
        // a separate outer verify in the same window is a literal duplicate.
        let initial_rev = match checks::workspace_revision(&self.prepared) {
            Ok(r) => r,
            Err(_) => {
                self.session.gate.close();
                self.poisoned = true;
                return error_response(Some(id), INTEGRITY_ERROR);
            }
        };

        let native_capture = if self.native.is_some() && args.get("complete") == Some(&JsonValue::Bool(true)) {
            match crate::artifact_capture::capture_with_expected(&self.prepared, Some(&initial_rev)) {
                Ok(capture) => Some(capture),
                Err(_) => {
                    self.session.gate.close();
                    self.poisoned = true;
                    return error_response(Some(id), INTEGRITY_ERROR);
                }
            }
        } else { None };
        let mut receipts = Vec::new();
        let mut typed_receipts = Vec::new();
        for check_id in &selected_checks {
            if cancel.load(Ordering::Relaxed) {
                return error_response(Some(id), CANCELLED);
            }
            if Instant::now() >= self.execution_deadline() {
                self.session.gate.close();
                return error_response(Some(id), BUDGET_EXHAUSTED);
            }

            let result = if native_checks {
                crate::execution_budget::run(cancel, work_deadline,
                    |bounded_cancel| self.run_selected_check(check_id, bounded_cancel, work_deadline, Some(&initial_rev)))
            } else {
                self.run_selected_check(check_id, cancel, work_deadline, Some(&initial_rev))
            };
            if cancel.load(Ordering::Relaxed) {
                self.session.gate.close();
                return error_response(Some(id), CANCELLED);
            }
            if Instant::now() >= work_deadline {
                self.session.gate.close();
                return error_response(Some(id), BUDGET_EXHAUSTED);
            }
            match result {
                Ok(rc) => {
                    receipts.push(rc.to_json_value());
                    typed_receipts.push(rc);
                }
                Err(err) => {
                    if err == CANCELLED || err == BUDGET_EXHAUSTED {
                        self.session.gate.close();
                        return error_response(Some(id), &err);
                    } else if err == checks::CHECK_MUTATED_WORKSPACE {
                        self.session.gate.close();
                        self.poisoned = true;
                        return error_response(Some(id), INTEGRITY_ERROR);
                    } else if err == checks::CHECK_BACKEND_FAILED || err == checks::CHECK_EXECUTABLE_MISSING {
                        self.session.gate.close();
                        return error_response(Some(id), &err);
                    } else if err == checks::UNSUPPORTED_CHECK_CAPABILITY {
                        return error_response(Some(id), UNSUPPORTED_COMMAND_CAPABILITY);
                    } else if err == checks::CHECK_DENIED {
                        return error_response(Some(id), COMMAND_DENIED);
                    } else {
                        self.session.gate.close();
                        self.poisoned = true;
                        return error_response(Some(id), INTEGRITY_ERROR);
                    }
                }
            }
        }

        // workspace_revision opens with the same prepared.verify internally;
        // a separate outer verify in the same window is a literal duplicate.
        let post_rev = checks::workspace_revision(&self.prepared);
        let integrity_ok = match &post_rev {
            Ok(r) => r == &initial_rev,
            Err(_) => false,
        };

        if !integrity_ok {
            self.session.gate.close();
            self.poisoned = true;
            return error_response(Some(id), INTEGRITY_ERROR);
        }

        if cancel.load(Ordering::Relaxed) {
            return error_response(Some(id), CANCELLED);
        }
        if Instant::now() >= self.execution_deadline() {
            self.session.gate.close();
            return error_response(Some(id), BUDGET_EXHAUSTED);
        }

        if let Some(capture) = native_capture {
            if typed_receipts.iter().all(checks::CheckReceipt::passed) {
                let digest = self.native.as_ref().unwrap().profile.verification_digest();
                let proof = VerifiedNativeSnapshot::seal(&self.prepared, capture, typed_receipts, digest);
                match proof {
                    Ok(proof) => self.verified_native = Some(proof),
                    Err(_) => {
                        self.session.gate.close();
                        self.poisoned = true;
                        return error_response(Some(id), INTEGRITY_ERROR);
                    }
                }
            }
        }
        let fields = vec![
            ("checks".to_string(), JsonValue::Array(receipts)),
            ("revision".to_string(), JsonValue::String(initial_rev)),
            ("capability".to_string(), JsonValue::String(self.native_capability().to_string())),
        ];

        ok_response(id, fields)
    }
}

fn validate_and_normalize_argv(argv: &[String]) -> Result<Vec<String>, String> {
    if crate::command::uses_macos_sandbox() || std::env::var_os("SKY_STANDALONE_OCI").is_some() || crate::builtin_check::supported(argv) {
        return checks::validate_and_normalize_argv(argv).map_err(|_| UNSUPPORTED_COMMAND_CAPABILITY.to_string());
    }
    if argv.is_empty() {
        return Err(UNSUPPORTED_COMMAND_CAPABILITY.to_string());
    }

    if argv[0] != "python3" {
        return Err(UNSUPPORTED_COMMAND_CAPABILITY.to_string());
    }

    let mut has_b = false;
    let mut has_i = false;
    let mut idx = 1;

    while idx < argv.len() {
        let arg = &argv[idx];
        if arg == "-c" {
            break;
        } else if arg == "-B" {
            if has_b {
                return Err(UNSUPPORTED_COMMAND_CAPABILITY.to_string());
            }
            has_b = true;
            idx += 1;
        } else if arg == "-I" {
            if has_i {
                return Err(UNSUPPORTED_COMMAND_CAPABILITY.to_string());
            }
            has_i = true;
            idx += 1;
        } else {
            return Err(UNSUPPORTED_COMMAND_CAPABILITY.to_string());
        }
    }

    if idx >= argv.len() || argv[idx] != "-c" {
        return Err(UNSUPPORTED_COMMAND_CAPABILITY.to_string());
    }

    idx += 1;

    if idx != argv.len() - 1 {
        return Err(UNSUPPORTED_COMMAND_CAPABILITY.to_string());
    }

    let literal = &argv[idx];

    let mut normalized = vec!["python3".to_string(), "-I".to_string()];
    if has_b {
        normalized.push("-B".to_string());
    }
    normalized.push("-c".to_string());
    normalized.push(literal.clone());

    Ok(normalized)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_argv_validation() {
        let good1 = vec!["python3".to_string(), "-c".to_string(), "print(1)".to_string()];
        assert_eq!(
            validate_and_normalize_argv(&good1).unwrap(),
            vec!["python3", "-I", "-c", "print(1)"]
        );

        let good2 = vec!["python3".to_string(), "-I".to_string(), "-B".to_string(), "-c".to_string(), "print(1)".to_string()];
        assert_eq!(
            validate_and_normalize_argv(&good2).unwrap(),
            vec!["python3", "-I", "-B", "-c", "print(1)"]
        );

        let bad_cargo = vec!["cargo".to_string(), "test".to_string()];
        assert!(validate_and_normalize_argv(&bad_cargo).is_err());
    }
}

fn is_native_argv(argv: &[String], schema_version: u32) -> bool {
    if argv.is_empty() {
        return false;
    }
    let a0 = argv[0].as_str();
    match schema_version {
        1 => {
            a0 == "cargo"
                || a0 == "rustc"
                || a0 == "/usr/local/cargo/bin/cargo"
                || a0 == "/usr/local/cargo/bin/rustc"
        }
        2 => {
            a0 == "python3"
                || a0 == "/usr/bin/python3"
                || a0 == "/usr/local/bin/python3"
        }
        3 => {
            a0 == "node"
                || a0 == "/usr/bin/node"
                || a0 == "/usr/local/bin/node"
        }
        _ => false,
    }
}

pub(crate) struct NativeProfile {
    schema_version: u32,
    podman: String,
    machine: String,
    connection: String,
    image: String,
    platform_digest: String,
    home: std::path::PathBuf,
    host_stage: std::path::PathBuf,
    configured_stage: String,
    canonical_stage: String,
    share_tag: String,
    journal: std::path::PathBuf,
    host_uid: u32,
    host_gid: u32,
    guest_uid: u32,
    guest_gid: u32,
    container_gid: u32,
    seccomp_digest: String,
    nonce_seed: String,
    capacity: usize,
    guest_multiplex: bool,
}

impl NativeProfile {
    pub(crate) fn validate_checks(
        &self,
        draft: &crate::sealed::Draft,
        policy: &crate::sealed::Policy,
    ) -> Result<(), &'static str> {
        crate::native_preflight::selected(draft, policy, &self.image)
    }

    fn verification_digest(&self) -> String {
        let values = vec![self.schema_version.to_string(), self.podman.clone(), self.machine.clone(),
            self.connection.clone(), self.image.clone(), self.platform_digest.clone(),
            self.home.to_string_lossy().into_owned(), self.host_stage.to_string_lossy().into_owned(),
            self.configured_stage.clone(), self.canonical_stage.clone(), self.share_tag.clone(),
            self.host_uid.to_string(), self.host_gid.to_string(), self.guest_uid.to_string(),
            self.guest_gid.to_string(), self.container_gid.to_string(), self.seccomp_digest.clone(),
            self.capacity.to_string(), self.guest_multiplex.to_string()];
        crate::sha256::hex(crate::json::stringify(&JsonValue::Array(
            values.into_iter().map(JsonValue::String).collect())).as_bytes())
    }

    pub(crate) fn parse(text: &str) -> Result<Self, String> {
        let err_msg = "invalid native profile".to_string();

        if text.len() > 16384 {
            return Err(err_msg);
        }

        let val = match crate::json::parse(text) {
            Ok(v) => v,
            Err(_) => return Err(err_msg),
        };

        let map = match val {
            crate::json::JsonValue::Object(m) => m,
            _ => return Err(err_msg),
        };

        let expected_keys = [
            "schema_version",
            "podman",
            "machine",
            "connection",
            "image",
            "platform_digest",
            "home",
            "host_stage",
            "configured_stage",
            "canonical_stage",
            "share_tag",
            "journal",
            "host_uid",
            "host_gid",
            "guest_uid",
            "guest_gid",
            "container_gid",
            "seccomp_digest",
            "nonce_seed",
            "capacity",
        ];

        let guest_multiplex = match map.iter().find(|(key, _)| key == "guest_transport") {
            None => false,
            Some((_, value)) => match value.as_str() {
                Some("podman") => false,
                Some("openssh-multiplex") if cfg!(target_os = "macos") => true,
                _ => return Err(err_msg),
            },
        };
        let optional = usize::from(map.iter().any(|(key, _)| key == "guest_transport"));
        if map.len() != 20 + optional {
            return Err(err_msg);
        }

        let mut seen = Vec::new();
        for (k, _) in &map {
            let mut found = k == "guest_transport";
            for exp in &expected_keys {
                if k.as_str() == *exp {
                    found = true;
                    break;
                }
            }
            if !found {
                return Err(err_msg);
            }
            for s in &seen {
                if *s == k.as_str() {
                    return Err(err_msg);
                }
            }
            seen.push(k.as_str());
        }

        let get_val = |key: &str| -> Result<&crate::json::JsonValue, String> {
            for (k, v) in &map {
                if k.as_str() == key {
                    return Ok(v);
                }
            }
            Err(err_msg.clone())
        };

        let parse_u32 = |key: &str| -> Result<u32, String> {
            let jv = get_val(key)?;
            match jv {
                crate::json::JsonValue::Number(num_str) => {
                    if num_str.is_empty() {
                        return Err(err_msg.clone());
                    }
                    let bytes = num_str.as_bytes();
                    for b in bytes {
                        if !b.is_ascii_digit() {
                            return Err(err_msg.clone());
                        }
                    }
                    if bytes.len() > 1 && bytes[0] == b'0' {
                        return Err(err_msg.clone());
                    }
                    match num_str.parse::<u32>() {
                        Ok(n) => Ok(n),
                        Err(_) => Err(err_msg.clone()),
                    }
                }
                _ => Err(err_msg.clone()),
            }
        };

        let parse_bounded_str = |key: &str, max_bytes: usize| -> Result<String, String> {
            let jv = get_val(key)?;
            match jv {
                crate::json::JsonValue::String(s) => {
                    if s.len() > max_bytes {
                        return Err(err_msg.clone());
                    }
                    for c in s.chars() {
                        let cp = c as u32;
                        if cp <= 0x1f || cp == 0x7f || (cp >= 0x80 && cp <= 0x9f) {
                            return Err(err_msg.clone());
                        }
                    }
                    Ok(s.clone())
                }
                _ => Err(err_msg.clone()),
            }
        };

        let parse_clean_path = |key: &str, max_bytes: usize, allow_root: bool| -> Result<std::path::PathBuf, String> {
            let s = parse_bounded_str(key, max_bytes)?;
            if !s.starts_with('/') {
                return Err(err_msg.clone());
            }
            if s.contains('\\') {
                return Err(err_msg.clone());
            }
            if !allow_root && s == "/" {
                return Err(err_msg.clone());
            }
            if s.len() > 1 && s.ends_with('/') {
                return Err(err_msg.clone());
            }
            for part in s.split('/') {
                if part.is_empty() {
                    continue;
                }
                if part == "." || part == ".." {
                    return Err(err_msg.clone());
                }
                for c in part.chars() {
                    if c == '*' || c == '?' || c == '[' || c == ']' {
                        return Err(err_msg.clone());
                    }
                }
            }
            let bytes = s.as_bytes();
            let mut i = 0;
            while i + 1 < bytes.len() {
                if bytes[i] == b'/' && bytes[i + 1] == b'/' {
                    return Err(err_msg.clone());
                }
                i += 1;
            }
            Ok(std::path::PathBuf::from(s))
        };

        let schema_version = parse_u32("schema_version")?;
        if schema_version != 1 && schema_version != 2 && schema_version != 3 {
            return Err(err_msg.clone());
        }

        let capacity = if matches!(get_val("capacity")?, crate::json::JsonValue::Null) {
            0usize
        } else {
            let capacity_num = parse_u32("capacity")?;
            if capacity_num < 1 || capacity_num > 64 {
                return Err(err_msg.clone());
            }
            capacity_num as usize
        };

        let host_uid = parse_u32("host_uid")?;
        let host_gid = parse_u32("host_gid")?;
        let guest_uid = parse_u32("guest_uid")?;
        let guest_gid = parse_u32("guest_gid")?;
        let container_gid = parse_u32("container_gid")?;

        let home = parse_clean_path("home", 4096, false)?;
        let host_stage = parse_clean_path("host_stage", 4096, true)?;
        let journal = parse_clean_path("journal", 4096, false)?;

        let podman = parse_bounded_str("podman", 1024)?;
        let machine = parse_bounded_str("machine", 1024)?;
        let connection = parse_bounded_str("connection", 1024)?;
        let image = parse_bounded_str("image", 1024)?;
        let expected_image_prefix = match schema_version {
            1 => "docker.io/library/rust@sha256:",
            2 => "docker.io/library/python@sha256:",
            3 => "docker.io/library/node@sha256:",
            _ => return Err(err_msg.clone()),
        };
        let img_digest = match image.strip_prefix(expected_image_prefix) {
            Some(d) => d,
            None => return Err(err_msg.clone()),
        };
        if img_digest.len() != 64 || !img_digest.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            return Err(err_msg.clone());
        }
        let platform_digest = parse_bounded_str("platform_digest", 1024)?;
        let configured_stage = parse_bounded_str("configured_stage", 1024)?;
        let canonical_stage = parse_bounded_str("canonical_stage", 1024)?;
        let share_tag = parse_bounded_str("share_tag", 1024)?;

        let seccomp_digest = parse_bounded_str("seccomp_digest", 64)?;
        if seccomp_digest.len() != 64 {
            return Err(err_msg.clone());
        }
        for b in seccomp_digest.as_bytes() {
            let is_hex = (*b >= b'0' && *b <= b'9') || (*b >= b'a' && *b <= b'f');
            if !is_hex {
                return Err(err_msg.clone());
            }
        }

        let nonce_seed = parse_bounded_str("nonce_seed", 32)?;
        if nonce_seed.len() != 32 {
            return Err(err_msg.clone());
        }
        for b in nonce_seed.as_bytes() {
            let is_hex = (*b >= b'0' && *b <= b'9') || (*b >= b'a' && *b <= b'f');
            if !is_hex {
                return Err(err_msg.clone());
            }
        }

        let host_stage_str = match host_stage.to_str() {
            Some(s) => s,
            None => return Err(err_msg.clone()),
        };

        let dummy_hex = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let dummy_nonce = "0123456789abcdef0123456789abcdef";

        let dummy_ctx = crate::oci_roles::Context {
            podman: &podman,
            machine: &machine,
            connection: &connection,
            image: &image,
            platform_digest: &platform_digest,
            host_stage: host_stage_str,
            configured_stage: &configured_stage,
            canonical_stage: &canonical_stage,
            share_tag: &share_tag,
            host_uid,
            host_gid,
            guest_uid,
            guest_gid,
            container_gid,
            nonce: dummy_nonce,
            contract_digest: dummy_hex,
            revision: dummy_hex,
            check_id: "admission",
            timeout_seconds: 40,
        };

        if crate::oci_roles::plan_with_budget(&dummy_ctx, crate::oci_roles::Role::MachineState).is_err() {
            return Err(err_msg);
        }

        Ok(NativeProfile {
            schema_version,
            podman,
            machine,
            connection,
            image,
            platform_digest,
            home,
            host_stage,
            configured_stage,
            canonical_stage,
            share_tag,
            journal,
            host_uid,
            host_gid,
            guest_uid,
            guest_gid,
            container_gid,
            seccomp_digest,
            nonce_seed,
            capacity,
            guest_multiplex,
        })
    }

    pub(crate) fn home(&self) -> &Path {
        &self.home
    }

    pub(crate) fn host_stage(&self) -> &Path {
        &self.host_stage
    }

    pub(crate) fn journal(&self) -> &Path {
        &self.journal
    }

    pub(crate) fn capacity(&self) -> usize {
        self.capacity
    }

    pub(crate) fn seccomp_digest(&self) -> &str {
        &self.seccomp_digest
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn guest_scope(&self) -> Result<Option<crate::guest_transport::Scope>, &'static str> {
        if self.guest_multiplex {
            crate::guest_transport::Scope::activate(&self.home, self.host_uid, self.host_gid).map(Some)
        } else {
            Ok(None)
        }
    }
}

struct NativeBackend<'supervisor, 'roots> {
    supervisor: &'supervisor mut crate::oci_probe::NativeCommandSupervisor<'roots>,
    profile: NativeProfile,
    counter: u64,
}

impl<'supervisor, 'roots> NativeBackend<'supervisor, 'roots> {
    fn reserve_native_nonce(&mut self, contract_digest: &str) -> Result<String, String> {
        let next_counter = match self.counter.checked_add(1) {
            Some(c) => c,
            None => return Err("counter overflow".to_string()),
        };
        self.counter = next_counter;
        let mut seed_input = String::new();
        seed_input.push_str(&self.profile.nonce_seed);
        seed_input.push(':');
        seed_input.push_str(contract_digest);
        seed_input.push(':');
        seed_input.push_str(&self.counter.to_string());
        let full_hash = crate::sha256::hex(seed_input.as_bytes());
        let mut nonce = String::new();
        for (i, c) in full_hash.chars().enumerate() {
            if i >= 32 {
                break;
            }
            nonce.push(c);
        }
        Ok(nonce)
    }
}

impl<'supervisor, 'roots> Tools<'supervisor, 'roots> {
    pub(crate) fn open_native(
        prepared: Prepared,
        session_private: &Path,
        supervisor: &'supervisor mut crate::oci_probe::NativeCommandSupervisor<'roots>,
        profile: NativeProfile,
    ) -> Result<Self, String> {
        if supervisor.is_quarantined() {
            return Err("supervisor is quarantined".to_string());
        }

        if !prepared.is_ready() {
            return Err("workspace is not ready".to_string());
        }
        prepared.verify()?;

        let authority = prepared.authority();
        let seconds = authority.draft.budgets.seconds;
        let deadline = Deadline::after_secs(seconds).ok_or_else(|| "deadline overflow".to_string())?;

        let session = Session::open(
            prepared.workspace(),
            prepared.sealed(),
            prepared.policy(),
            session_private,
        )?;

        let backend = NativeBackend {
            supervisor,
            profile,
            counter: 0,
        };

        Ok(Tools {
            prepared,
            session,
            deadline,
            request_deadline: Deadline::Unlimited,
            poisoned: false,
            native: Some(backend),
            verified_native: None,
            ui: crate::ui_guard::UiTools::new(),
        })
    }

    fn native_quarantined(&self) -> bool {
        match &self.native {
            Some(n) => n.supervisor.is_quarantined(),
            None => false,
        }
    }

    fn native_capability(&self) -> &'static str {
        match &self.native {
            Some(_) => "native-rootless-oci",
            None => crate::checks::LOCAL_CHECK_CAPABILITY,
        }
    }

    fn dispatch_ui(
        &mut self,
        id: &str,
        kind: crate::ui_guard::UiKind,
        args: &crate::json::JsonValue,
        cancel: &AtomicBool,
    ) -> JsonValue {
        let now = match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
            Ok(d) => d.as_secs(),
            Err(_) => return error_response(Some(id), "UI_PERMISSION_DENIED"),
        };
        let deadline = self.execution_deadline();
        self.ui.dispatch_until(id, kind, args, now, cancel, deadline)
    }

    fn dispatch_native_code_run(
        &mut self,
        id: &str,
        cmd_id: &str,
        cancel: &AtomicBool,
    ) -> JsonValue {
        let policy_row = match self.prepared.policy().commands.iter().find(|row| row.id == *cmd_id) {
            Some(r) => r,
            None => return error_response(Some(id), COMMAND_DENIED),
        };

        let work_deadline = match crate::execution_budget::before_cleanup(
            self.execution_deadline(), Duration::from_secs(CLEANUP_MARGIN_SECS),
        ) {
            Some(deadline) => deadline,
            None => {
                self.session.gate.close();
                return error_response(Some(id), BUDGET_EXHAUSTED);
            }
        };

        if cancel.load(Ordering::Relaxed) {
            return error_response(Some(id), CANCELLED);
        }

        // workspace_revision opens with the same prepared.verify internally;
        // a separate outer verify in the same window is a literal duplicate.
        let initial_rev = match checks::workspace_revision(&self.prepared) {
            Ok(r) => r,
            Err(_) => {
                self.session.gate.close();
                self.poisoned = true;
                return error_response(Some(id), INTEGRITY_ERROR);
            }
        };

        let backend = match &mut self.native {
            Some(b) => b,
            None => {
                self.session.gate.close();
                self.poisoned = true;
                return error_response(Some(id), INTEGRITY_ERROR);
            }
        };

        if backend.supervisor.is_quarantined() {
            self.session.gate.close();
            self.poisoned = true;
            return error_response(Some(id), INTEGRITY_ERROR);
        }

        let nonce = match backend.reserve_native_nonce(&self.prepared.authority().digest) {
            Ok(n) => n,
            Err(_) => {
                self.session.gate.close();
                self.poisoned = true;
                return error_response(Some(id), INTEGRITY_ERROR);
            }
        };

        let host_stage_str = match backend.profile.host_stage.to_str() {
            Some(s) => s,
            None => {
                self.session.gate.close();
                self.poisoned = true;
                return error_response(Some(id), INTEGRITY_ERROR);
            }
        };

        let context = crate::oci_roles::Context {
            podman: &backend.profile.podman,
            machine: &backend.profile.machine,
            connection: &backend.profile.connection,
            image: &backend.profile.image,
            platform_digest: &backend.profile.platform_digest,
            host_stage: host_stage_str,
            configured_stage: &backend.profile.configured_stage,
            canonical_stage: &backend.profile.canonical_stage,
            share_tag: &backend.profile.share_tag,
            host_uid: backend.profile.host_uid,
            host_gid: backend.profile.host_gid,
            guest_uid: backend.profile.guest_uid,
            guest_gid: backend.profile.guest_gid,
            container_gid: backend.profile.container_gid,
            nonce: &nonce,
            contract_digest: &self.prepared.authority().digest,
            revision: &initial_rev,
            check_id: cmd_id,
            timeout_seconds: policy_row.timeout,
        };

        let seccomp_digest = backend.profile.seccomp_digest.clone();
        let supervisor = &mut *backend.supervisor;

        let res = crate::execution_budget::run(cancel, work_deadline, |bounded_cancel|
            checks::run_command_native(
                &self.prepared, cmd_id, supervisor, &context, &seccomp_digest, bounded_cancel,
            ));
        if cancel.load(Ordering::Relaxed) {
            self.session.gate.close();
            return error_response(Some(id), CANCELLED);
        }
        if Instant::now() >= work_deadline {
            self.session.gate.close();
            return error_response(Some(id), BUDGET_EXHAUSTED);
        }

        if self.native_quarantined() {
            self.session.gate.close();
            self.poisoned = true;
            return error_response(Some(id), INTEGRITY_ERROR);
        }

        // workspace_revision opens with the same prepared.verify internally;
        // a separate outer verify in the same window is a literal duplicate.
        let post_rev = checks::workspace_revision(&self.prepared);
        let integrity_ok = match &post_rev {
            Ok(r) => r == &initial_rev,
            Err(_) => false,
        };

        if !integrity_ok {
            self.session.gate.close();
            self.poisoned = true;
            return error_response(Some(id), INTEGRITY_ERROR);
        }

        if cancel.load(Ordering::Relaxed) {
            return error_response(Some(id), CANCELLED);
        }
        if Instant::now() >= self.execution_deadline() {
            self.session.gate.close();
            return error_response(Some(id), BUDGET_EXHAUSTED);
        }

        let native_res = match res {
            Ok(nr) => nr,
            Err(err) => {
                if err == checks::CHECK_DENIED {
                    return error_response(Some(id), COMMAND_DENIED);
                } else if err == checks::UNSUPPORTED_CHECK_CAPABILITY {
                    return error_response(Some(id), UNSUPPORTED_COMMAND_CAPABILITY);
                } else {
                    self.session.gate.close();
                    self.poisoned = true;
                    return error_response(Some(id), INTEGRITY_ERROR);
                }
            }
        };

        let receipt = native_res.command();
        let failed = receipt.exit_code != Some(0) || receipt.timed_out || receipt.output_truncated;

        let exit_code_val = match receipt.exit_code {
            Some(c) => JsonValue::Number(c.to_string()),
            None => JsonValue::Null,
        };

        let mut cmd_obj = Vec::new();
        cmd_obj.push(("exit_code".to_string(), exit_code_val));
        cmd_obj.push(("timed_out".to_string(), JsonValue::Bool(receipt.timed_out)));
        cmd_obj.push(("wall_seconds".to_string(), JsonValue::Number(receipt.wall_seconds.to_string())));
        cmd_obj.push(("stdout".to_string(), JsonValue::String(receipt.stdout.clone())));
        cmd_obj.push(("stderr".to_string(), JsonValue::String(receipt.stderr.clone())));
        cmd_obj.push(("output_truncated".to_string(), JsonValue::Bool(receipt.output_truncated)));
        let command_val = JsonValue::Object(cmd_obj);

        let mut fields = Vec::new();
        fields.push(("command".to_string(), command_val));
        fields.push(("revision".to_string(), JsonValue::String(initial_rev)));
        fields.push(("capability".to_string(), JsonValue::String("native-rootless-oci".to_string())));

        if failed {
            let mut resp = error_response(Some(id), crate::command::COMMAND_FAILED);
            if let JsonValue::Object(ref mut obj) = resp {
                obj.extend(fields);
            }
            resp
        } else {
            ok_response(id, fields)
        }
    }

    fn run_selected_check(
        &mut self,
        check_id: &str,
        cancel: &AtomicBool,
        deadline: Deadline,
        known_revision: Option<&str>,
    ) -> Result<crate::checks::CheckReceipt, String> {
        let row = match self.prepared.policy().checks.iter().find(|r| r.id == *check_id) {
            Some(r) => r,
            None => return Err(checks::CHECK_DENIED.to_string()),
        };

        if self
            .native
            .as_ref()
            .map_or(false, |b| is_native_argv(&row.argv, b.profile.schema_version))
        {
            let backend = match &mut self.native {
                Some(b) => b,
                None => return Err("native missing".to_string()),
            };

            if backend.supervisor.is_quarantined() {
                return Err("quarantined".to_string());
            }

            let nonce = backend.reserve_native_nonce(&self.prepared.authority().digest)?;

            let host_stage_str = match backend.profile.host_stage.to_str() {
                Some(s) => s,
                None => return Err("invalid host stage".to_string()),
            };

            let rev = match known_revision {
                Some(revision) => revision.to_string(),
                None => match checks::workspace_revision(&self.prepared) {
                    Ok(r) => r,
                    Err(e) => return Err(e.to_string()),
                },
            };

            let context = crate::oci_roles::Context {
                podman: &backend.profile.podman,
                machine: &backend.profile.machine,
                connection: &backend.profile.connection,
                image: &backend.profile.image,
                platform_digest: &backend.profile.platform_digest,
                host_stage: host_stage_str,
                configured_stage: &backend.profile.configured_stage,
                canonical_stage: &backend.profile.canonical_stage,
                share_tag: &backend.profile.share_tag,
                host_uid: backend.profile.host_uid,
                host_gid: backend.profile.host_gid,
                guest_uid: backend.profile.guest_uid,
                guest_gid: backend.profile.guest_gid,
                container_gid: backend.profile.container_gid,
                nonce: &nonce,
                contract_digest: &self.prepared.authority().digest,
                revision: &rev,
                check_id,
                timeout_seconds: row.timeout,
            };

            let seccomp_digest = backend.profile.seccomp_digest.clone();
            let supervisor = &mut *backend.supervisor;

            checks::run_check_native(
                &self.prepared,
                check_id,
                supervisor,
                &context,
                &seccomp_digest,
                cancel,
            )
        } else {
            checks::run_check_until_with(&self.prepared, check_id, cancel, deadline, known_revision)
        }
    }
}


pub(crate) struct ProtectedNativeChecks {
    profile: NativeProfile,
    bound_source_path: std::path::PathBuf,
    bound_source_dev: u64,
    bound_source_inode: u64,
    contract_digest: String,
    operator_sha256: String,
    counter: u64,
    poisoned: bool,
}

impl ProtectedNativeChecks {
    pub(crate) fn open(prepared: &Prepared, profile_text: &str) -> Result<Self, String> {
        if !prepared.is_ready() {
            return Err("workspace is not ready".to_string());
        }
        prepared.verify()?;
        let profile = NativeProfile::parse(profile_text)?;
        let authority = prepared.authority();
        Ok(ProtectedNativeChecks {
            bound_source_path: prepared.state.source.path.clone(),
            bound_source_dev: prepared.state.source.dev,
            bound_source_inode: prepared.state.source.inode,
            contract_digest: authority.digest.clone(),
            operator_sha256: authority.operator_sha256.clone(),
            profile,
            counter: 0,
            poisoned: false,
        })
    }

    pub(crate) fn run(
        &mut self,
        prepared: &Prepared,
        check_id: &str,
        cancel: &AtomicBool,
    ) -> Result<crate::checks::CheckReceipt, String> {
        if self.poisoned {
            return Err("executor is poisoned".to_string());
        }
        if !prepared.is_ready() {
            self.poisoned = true;
            return Err("workspace is not ready".to_string());
        }
        if cancel.load(Ordering::Relaxed) {
            return Err(CANCELLED.to_string());
        }
        if prepared.state.source.path != self.bound_source_path
            || prepared.state.source.dev != self.bound_source_dev
            || prepared.state.source.inode != self.bound_source_inode
        {
            self.poisoned = true;
            return Err("source root drift".to_string());
        }
        let authority = prepared.authority();
        if authority.digest != self.contract_digest || authority.operator_sha256 != self.operator_sha256 {
            self.poisoned = true;
            return Err("contract or operator drift".to_string());
        }
        if let Err(e) = prepared.verify() {
            self.poisoned = true;
            return Err(e);
        }
        if !authority.draft.checks.iter().any(|c| c == check_id) {
            return Err(checks::CHECK_DENIED.to_string());
        }
        let matching_rows: Vec<&PolicyRow> =
            prepared.policy().checks.iter().filter(|r| r.id == check_id).collect();
        if matching_rows.len() != 1 {
            return Err(checks::CHECK_DENIED.to_string());
        }
        let row = matching_rows[0];
        if !is_native_argv(&row.argv, self.profile.schema_version) {
            return Err(checks::UNSUPPORTED_CHECK_CAPABILITY.to_string());
        }
        let current_rev = match checks::workspace_revision(prepared) {
            Ok(r) => r,
            Err(e) => {
                self.poisoned = true;
                return Err(e);
            }
        };
        if cancel.load(Ordering::Relaxed) {
            return Err(CANCELLED.to_string());
        }
        let next_counter = match self.counter.checked_add(1) {
            Some(c) => c,
            None => {
                self.poisoned = true;
                return Err("counter overflow".to_string());
            }
        };
        self.counter = next_counter;
        let mut seed_input = String::new();
        seed_input.push_str(&self.profile.nonce_seed);
        seed_input.push(':');
        seed_input.push_str(&self.contract_digest);
        seed_input.push(':');
        seed_input.push_str(&self.counter.to_string());
        let full_hash = crate::sha256::hex(seed_input.as_bytes());
        let mut nonce = String::new();
        for (i, c) in full_hash.chars().enumerate() {
            if i >= 32 {
                break;
            }
            nonce.push(c);
        }
        let host_stage_str = match self.profile.host_stage.to_str() {
            Some(s) => s,
            None => {
                self.poisoned = true;
                return Err("invalid host stage".to_string());
            }
        };
        let context = crate::oci_roles::Context {
            podman: &self.profile.podman,
            machine: &self.profile.machine,
            connection: &self.profile.connection,
            image: &self.profile.image,
            platform_digest: &self.profile.platform_digest,
            host_stage: host_stage_str,
            configured_stage: &self.profile.configured_stage,
            canonical_stage: &self.profile.canonical_stage,
            share_tag: &self.profile.share_tag,
            host_uid: self.profile.host_uid,
            host_gid: self.profile.host_gid,
            guest_uid: self.profile.guest_uid,
            guest_gid: self.profile.guest_gid,
            container_gid: self.profile.container_gid,
            nonce: &nonce,
            contract_digest: &self.contract_digest,
            revision: &current_rev,
            check_id,
            timeout_seconds: row.timeout,
        };
        self.poisoned = true;
        let receipt = crate::model_cli_runtime::run_protected_check_native(
            prepared,
            &context,
            self.profile.host_stage(),
            self.profile.journal(),
            self.profile.home(),
            self.profile.capacity(),
            self.profile.seccomp_digest(),
            cancel,
        )?;
        self.poisoned = false;
        Ok(receipt)
    }
}


impl NativeProfile {
    pub(crate) fn artifact_phase_text(text: &str, contract_digest: &str, state_identity: &str) -> Result<String, String> {
        let original_profile = NativeProfile::parse(text)?;
        if contract_digest.len() != 64 || state_identity.len() != 64 {
            return Err("invalid hex digest length".to_string());
        }
        for b in contract_digest.as_bytes() {
            let is_lower_hex = (*b >= b'0' && *b <= b'9') || (*b >= b'a' && *b <= b'f');
            if !is_lower_hex {
                return Err("invalid contract_digest: must be 64 ASCII lowercase hex".to_string());
            }
        }
        for b in state_identity.as_bytes() {
            let is_lower_hex = (*b >= b'0' && *b <= b'9') || (*b >= b'a' && *b <= b'f');
            if !is_lower_hex {
                return Err("invalid state_identity: must be 64 ASCII lowercase hex".to_string());
            }
        }
        let mut seed_input = String::new();
        seed_input.push_str(&original_profile.nonce_seed);
        seed_input.push_str(":sky-native-artifact-v1:");
        seed_input.push_str(contract_digest);
        seed_input.push(':');
        seed_input.push_str(state_identity);
        let full_hash = crate::sha256::hex(seed_input.as_bytes());
        let derived_seed = &full_hash[..32];

        let val = match crate::json::parse(text) {
            Ok(v) => v,
            Err(_) => return Err("invalid profile json".to_string()),
        };
        let map = match val {
            crate::json::JsonValue::Object(m) => m,
            _ => return Err("expected json object".to_string()),
        };
        let mut new_map = Vec::new();
        for (k, v) in map {
            if k == "nonce_seed" {
                new_map.push((k, crate::json::JsonValue::String(derived_seed.to_string())));
            } else {
                new_map.push((k, v));
            }
        }
        let stringified = crate::json::stringify(&crate::json::JsonValue::Object(new_map));
        let _ = NativeProfile::parse(&stringified)?;
        Ok(stringified)
    }
}

#[cfg(test)]
mod native_profile_transport_tests {
    use super::NativeProfile;

    fn profile() -> String {
        format!(r#"{{"schema_version":3,"podman":"/opt/homebrew/bin/podman",
            "machine":"sky-m3b","connection":"sky-m3b",
            "image":"docker.io/library/node@sha256:{}","platform_digest":"sha256:{}",
            "home":"/synthetic/home","host_stage":"/synthetic/stage",
            "configured_stage":"/home/core/sky-stage","canonical_stage":"/var/home/core/sky-stage",
            "share_tag":"{}","journal":"/synthetic/journal","host_uid":501,"host_gid":20,
            "guest_uid":501,"guest_gid":501,"container_gid":501,"seccomp_digest":"{}",
            "nonce_seed":"{}","capacity":null}}"#, "a".repeat(64), "b".repeat(64),
            "c".repeat(36), "d".repeat(64), "e".repeat(32))
    }

    fn with_value(value: &str) -> String {
        let mut text = profile();
        text.pop();
        format!("{text},\"guest_transport\":{value}}}")
    }

    #[test]
    fn transport_is_opt_in_and_unknown_values_do_not_change_defaults() {
        assert!(!NativeProfile::parse(&profile()).unwrap().guest_multiplex);
        assert!(!NativeProfile::parse(&with_value("\"podman\"")).unwrap().guest_multiplex);
        assert_eq!(NativeProfile::parse(&with_value("\"openssh-multiplex\"")).is_ok(), cfg!(target_os = "macos"));
        for value in ["null", "true", "1", "\"ssh\"", "\"openssh-multiplex \"", "[]"] {
            assert!(NativeProfile::parse(&with_value(value)).is_err());
        }
        let duplicate = with_value("\"podman\"").replace("\"capacity\":null", "\"guest_transport\":\"openssh-multiplex\"");
        assert!(NativeProfile::parse(&duplicate).is_err());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn artifact_phases_preserve_the_explicit_transport_selection() {
        let text = with_value("\"openssh-multiplex\"");
        let derived = NativeProfile::artifact_phase_text(&text, &"1".repeat(64), &"2".repeat(64)).unwrap();
        let profile = NativeProfile::parse(&derived).unwrap();
        assert!(profile.guest_multiplex);
        assert_ne!(profile.nonce_seed, "e".repeat(32));
        profile.guest_scope().unwrap().unwrap().finish().unwrap();
    }
}


#[cfg(all(test, unix))]
mod request_deadline_tests {
    use super::*;
    use crate::{envelope, json, sealed};
    use std::{fs, path::PathBuf};
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::AtomicU64;

    static NEXT: AtomicU64 = AtomicU64::new(0);
    struct Fixture(PathBuf);
    impl Drop for Fixture {
        fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
    }
    impl Fixture {
        fn open() -> (Self, Tools<'static, 'static>) {
            Self::open_in(&std::env::temp_dir().canonicalize().unwrap())
        }
        fn open_in(parent: &std::path::Path) -> (Self, Tools<'static, 'static>) {
            Self::with_source(parent, b"value = 0\n")
        }
        fn with_source(parent: &std::path::Path, value: &[u8]) -> (Self, Tools<'static, 'static>) {
            Self::with_named_source(parent, "value.py", value)
        }
        fn with_named_source(parent: &std::path::Path, name: &str, value: &[u8]) -> (Self, Tools<'static, 'static>) {
            let root = parent.join(format!(
                "sky-request-deadline-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
            fs::create_dir(&root).unwrap();
            fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
            let fixture = Self(root);
            let project = fixture.0.join("project");
            fs::create_dir(&project).unwrap();
            fs::write(project.join(name), value).unwrap();
            let draft = sealed::parse_draft(&r#"{
                "schema_version":2,"task_id":"request-deadline","goal":"Set value to 7.",
                "inputs":["value.py"],"scope":{"write":["value.py"]},"commands":["run_qa"],"checks":["qa"],
                "context":{"summary":"Offline deadline regression."},
                "requirements":[{"source":"user","text":"Set value to 7.","checks":["qa"]}],
                "budgets":{"model_calls":8,"tool_calls":40,"seconds":120,"context_chars":128000}
            }"#.replace("value.py", name)).unwrap();
            let policy = sealed::parse_policy(&r#"{
                "read":["value.py"],"write":["value.py"],
                "commands":[{"id":"run_qa","argv":["python3","-I","-B","-c","pass"],"cwd":".","timeout":40}],
                "checks":[{"id":"qa","argv":["python3","-I","-B","-c","pass"],"cwd":".","timeout":40}],
                "budgets":{"model_calls":8,"tool_calls":40,"seconds":120,"context_chars":128000}
            }"#.replace("value.py", name)).unwrap();
            let contract = json::stringify(&envelope::seal(&project, &draft, &policy).unwrap());
            let prepared = Prepared::open(&project, &contract, &policy, &fixture.0.join("run")).unwrap();
            let tools = Tools::open(prepared, &fixture.0.join("session")).unwrap();
            (fixture, tools)
        }
    }

    #[test]
    fn resume_loop_allows_correction_after_denied_read() {
        use std::{io::{Read as _,Write as _},net::TcpListener,time::Instant};
        use crate::{model_client::{Client,Config},model_loop::{Limits,run_resume},model_resume_checkpoint::Session as Resume};
        let (_f,mut tools)=Fixture::open();
        let listener=TcpListener::bind(("127.0.0.1",0)).unwrap();
        let port=listener.local_addr().unwrap().port();
        let gateway=std::thread::spawn(move || {
            for frame in [
                r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"type":"function","id":"r","function":{"name":"read","arguments":"{\"path\":\"missing.py\"}"}}]},"finish_reason":"tool_calls"}]}"#,
                r#"{"choices":[{"index":0,"delta":{"content":"done"},"finish_reason":"stop"}]}"#,
            ] {
            let (mut sock, _) = listener.accept().unwrap();
            let response = format!("data: {frame}\n\ndata: [DONE]\n\n");
            let mut request=Vec::new();
            let mut one=[0u8;1];
            while !request.ends_with(b"\r\n\r\n"){sock.read_exact(&mut one).unwrap();request.push(one[0]);}
            let headers=std::str::from_utf8(&request).unwrap();
            let len:usize=headers.lines().find_map(|s|s.strip_prefix("Content-Length: ")).unwrap().trim().parse().unwrap();
            sock.read_exact(&mut vec![0;len]).unwrap();
            write!(sock,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n{}",response.len(),response).unwrap();
            }
        });
        let config=Config::parse(&format!(r#"{{"base_url":"http://127.0.0.1:{port}/v1","model":"fixture","api_key_env":"FIXTURE","max_output_tokens":400}}"#)).unwrap();
        let client=Client::with_credential(config,"only-fixture-secret-no-network".into()).unwrap();
        let cancel=AtomicBool::new(false);
        let deadline=Instant::now()+std::time::Duration::from_secs(8);
        let nonce=[1;32];
        let mut session=Resume::open(&mut tools,Limits{max_turns:5,max_tool_calls:15,max_context_bytes:128000},nonce,deadline,&cancel).unwrap();
        let mut msgs=JsonValue::Array(vec![]);
        if let JsonValue::Array(xs)=&mut msgs{xs.push(json::parse(r#"{"role":"user","content":"read the selected file"}"#).unwrap());}
        let result=run_resume(&client,msgs,&mut session,nonce,deadline,&cancel);
        assert_eq!(result.turns.len(), 2, "{:?}", result.error);
        assert_eq!(result.turns[0].tool_results[0].get("code").and_then(JsonValue::as_str), Some("DENIED"));
        assert_eq!(result.turns[1].finish_reason.as_deref(), Some("stop"));
        gateway.join().unwrap();
    }

    #[test]
    fn code_compute_uses_only_admitted_bytes_and_consumes_one_call() {
        let bytes = b"part,stock\r\nframe,901\r\nwheel,17\r\n";
        let parent = std::env::temp_dir().canonicalize().unwrap();
        let (_fixture, mut tools) = Fixture::with_named_source(&parent, "inventory.csv", bytes);
        let cancel = AtomicBool::new(false);
        let ask = |id: &str, args: &str| format!(r#"{{"id":"{id}","tool":"code_compute","arguments":{args}}}"#);
        let denied = tools.dispatch(&ask("deny", r#"{"expr":"len(data)","path":"ungranted.csv"}"#), &cancel);
        assert_eq!(denied.get("code").and_then(JsonValue::as_str), Some("DENIED"));
        assert!(denied.get("value").is_none());
        let reply = tools.dispatch(&ask("sum", r#"{"expr":"sum(map(data,x.stock))","path":"inventory.csv"}"#), &cancel);
        assert_eq!(reply.get("value").and_then(JsonValue::as_u64), Some(918));
        assert_eq!(reply.get("sha256").and_then(JsonValue::as_str), Some(crate::sha256::hex(bytes).as_str()));
        assert!(!tools.has_fresh_read("inventory.csv"));
        let err = tools.dispatch(&ask("bad", r#"{"expr":"1/0"}"#), &cancel);
        assert_eq!(err.get("code").and_then(JsonValue::as_str), Some("INVALID_ARGUMENTS"));
        let repaired = tools.dispatch(&ask("good", r#"{"expr":"1+1"}"#), &cancel);
        assert_eq!(repaired.get("value").and_then(JsonValue::as_u64), Some(2));
        assert_eq!(tools.used(), 4);
        assert!(!tools.is_terminal());
    }

    #[test]
    fn expired_request_blocks_core_mutation_and_packaging() {
        let (_fixture, mut tools) = Fixture::open();
        let cancel = AtomicBool::new(false);
        let read = r#"{"id":"read","tool":"code_read","arguments":{"path":"value.py"}}"#;
        assert_eq!(tools.dispatch(read, &cancel).get("ok"), Some(&JsonValue::Bool(true)));
        tools.set_request_deadline(Deadline::At(Instant::now()));
        let result = tools.dispatch(r#"{"id":"write","tool":"code_write","arguments":{"path":"value.py","content":"value = 7\n"}}"#, &cancel);
        assert_eq!(result.get("code").and_then(JsonValue::as_str), Some(BUDGET_EXHAUSTED));
        assert_eq!(fs::read_to_string(tools.prepared().workspace().join("value.py")).unwrap(), "value = 0\n");
        assert!(tools.package().is_err());
    }

    #[test]
    fn packaging_source_drift_preserves_error_and_poisons_session() {
        let (_fixture, mut tools) = Fixture::open();
        fs::write(tools.prepared().source_project().join("value.py"), b"value = 1\n").unwrap();
        let expected = tools.prepared().verify().unwrap_err();

        assert_eq!(tools.package().err().as_deref(), Some(expected.as_str()));
        assert!(tools.poisoned);
        assert!(tools.session.gate.is_terminal());
    }

    #[test]
    fn a_later_request_can_replace_its_bound_without_extending_the_session() {
        let (_fixture, mut tools) = Fixture::open();
        let session = tools.deadline();
        tools.set_request_deadline(Deadline::At(Instant::now()));
        tools.set_request_deadline(Deadline::Unlimited);
        assert_eq!(tools.execution_deadline(), session);
        tools.set_request_deadline(Deadline::At(Instant::now() + Duration::from_secs(300)));
        assert_eq!(tools.execution_deadline(), session);
        tools.set_request_deadline(Deadline::At(Instant::now() + Duration::from_secs(10)));
        assert!(tools.execution_deadline() < session);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn quick_python_check_runs_with_less_than_the_policy_timeout_remaining() {
        let runtime = crate::beta_runtime::testing::Fixture::new();
        let (_fixture, mut tools) = Fixture::open_in(&runtime.runs());
        let cancel = AtomicBool::new(false);
        tools.set_request_deadline(Deadline::At(Instant::now() + Duration::from_secs(26)));
        let result = tools.dispatch(r#"{"id":"verify","tool":"code_verify","arguments":{}}"#, &cancel);
        assert_eq!(result.get("ok"), Some(&JsonValue::Bool(true)), "{}", json::stringify(&result));
    }

    #[test]
    fn exact_read_and_search_report_non_utf8_while_directory_search_counts_it() {
        let (_fixture, mut tools) = Fixture::with_source(&std::env::temp_dir().canonicalize().unwrap(), b"marker\ncaf\xe9\n");
        let cancel = AtomicBool::new(false);
        for request in [
            r#"{"id":"read","tool":"code_read","arguments":{"path":"value.py"}}"#,
            r#"{"id":"search","tool":"code_search","arguments":{"query":"marker","path":"./value.py"}}"#,
        ] {
            let result = tools.dispatch(request, &cancel);
            assert_eq!(result.get("code").and_then(JsonValue::as_str), Some("INVALID_UTF8"));
            assert!(result.get("text").is_none());
        }
        let result = tools.dispatch(r#"{"id":"dir","tool":"code_search","arguments":{"query":"marker","path":"."}}"#, &cancel);
        assert_eq!(result.get("ok").and_then(JsonValue::as_bool), Some(true));
        assert_eq!(result.get("skipped_non_utf8").and_then(JsonValue::as_u64), Some(1));
    }

    #[test]
    fn read_past_eof_reports_line_count_and_invalidates_read_receipt() {
        let (_fixture, mut tools) = Fixture::open();
        let cancel = AtomicBool::new(false);
        let read = tools.dispatch(
            r#"{"id":"before","tool":"code_read","arguments":{"path":"value.py"}}"#,
            &cancel,
        );
        assert_eq!(read.get("ok").and_then(JsonValue::as_bool), Some(true));

        let bad_read = tools.dispatch(
            r#"{"id":"range","tool":"code_read","arguments":{"path":"value.py","start":200}}"#,
            &cancel,
        );
        assert_eq!(bad_read.get("code").and_then(JsonValue::as_str), Some("INVALID_ARGUMENTS"));
        assert_eq!(
            bad_read.get("message").and_then(JsonValue::as_str),
            Some(crate::tool_text::eof_message(1).as_str()),
        );
        assert!(bad_read.get("text").is_none());

        let edit = tools.dispatch(
            r#"{"id":"edit","tool":"code_change","arguments":{"path":"value.py","action":"replace","old":"value = 0","new":"value = 7"}}"#,
            &cancel,
        );
        assert_eq!(edit.get("code").and_then(JsonValue::as_str), Some("STALE_READ"));
    }

    #[test]
    fn code_run_rejects_workspace_drift_even_when_the_command_fails() {
        let args = json::parse(r#"{"id":"run_qa"}"#).unwrap();
        for command_succeeded in [true, false] {
            let (_fixture, mut tools) = Fixture::open();
            let cancel = AtomicBool::new(false);
            let response = tools.dispatch_code_run_with("run", &args, &cancel, |_, paths, _, _| {
                fs::write(paths.workspace.join("value.py"), b"value = 1\n").unwrap();
                if command_succeeded {
                    Ok(crate::command::CommandReceipt {
                        exit_code: Some(0),
                        timed_out: false,
                        wall_seconds: 0.0,
                        stdout: String::new(),
                        stderr: String::new(),
                        output_truncated: false,
                    })
                } else {
                    Err(crate::command::COMMAND_FAILED.into())
                }
            });
            assert_eq!(response.get("code").and_then(JsonValue::as_str), Some(INTEGRITY_ERROR));
            assert!(tools.poisoned);
            assert!(tools.session.gate.is_terminal());
        }
    }
}
