// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use std::collections::BTreeSet;
use std::path::PathBuf;

use crate::command::{self, CommandReceipt};
use crate::command_spec::CommandPaths;
use crate::file_state;
use crate::json::JsonValue;
use crate::private_tree;
use crate::revision;
use crate::sealed::PolicyRow;
use crate::workspace::Prepared;

pub const WORKSPACE_NOT_READY: &str = "WORKSPACE_NOT_READY";
pub const CHECK_DENIED: &str = "CHECK_DENIED";
pub const UNSUPPORTED_CHECK_CAPABILITY: &str = "UNSUPPORTED_CHECK_CAPABILITY";
pub const CHECK_MUTATED_WORKSPACE: &str = "CHECK_MUTATED_WORKSPACE";

#[cfg(target_os = "windows")]
pub const LOCAL_CHECK_CAPABILITY: &str = "windows-native-agent-linux-oci";
#[cfg(not(target_os = "windows"))]
pub const LOCAL_CHECK_CAPABILITY: &str = "single-process";

#[derive(Debug, Clone, PartialEq)]
pub struct CheckReceipt {
    contract_digest: String,
    operator_sha256: String,
    id: String,
    effective_argv: Vec<String>,
    revision: String,
    capability: String,
    command: CommandReceipt,
    passed: bool,
}

impl CheckReceipt {
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn passed(&self) -> bool {
        self.passed
    }

    pub fn revision(&self) -> &str {
        &self.revision
    }

    pub(crate) fn verify_native_acceptance(
        &self,
        prepared: &Prepared,
        expected_revision: &str,
    ) -> Result<(), String> {
        let authority = prepared.authority();
        let rows: Vec<_> = prepared
            .policy()
            .checks
            .iter()
            .filter(|r| r.id == self.id)
            .collect();
        if !self.passed
            || self.command.exit_code != Some(0)
            || self.command.timed_out
            || self.command.output_truncated
            || self.capability != "native-rootless-oci"
            || self.revision != expected_revision
            || self.contract_digest != authority.digest
            || self.operator_sha256 != authority.operator_sha256
            || !authority.draft.checks.contains(&self.id)
            || rows.len() != 1
        {
            return Err("invalid held native acceptance receipt".to_string());
        }
        let row = rows[0];
        let mapped = match row.argv.first().map(String::as_str) {
            Some("cargo" | "/usr/local/cargo/bin/cargo") => "/usr/local/cargo/bin/cargo",
            Some("rustc" | "/usr/local/cargo/bin/rustc") => "/usr/local/cargo/bin/rustc",
            Some("python3" | "/usr/bin/python3" | "/usr/local/bin/python3") => {
                "/usr/local/bin/python3"
            }
            Some("node" | "/usr/bin/node" | "/usr/local/bin/node") => "/usr/local/bin/node",
            _ => return Err(UNSUPPORTED_CHECK_CAPABILITY.to_string()),
        };
        if self.effective_argv.first().map(String::as_str) != Some(mapped)
            || self.effective_argv[1..] != row.argv[1..]
            || row.cwd != "."
            || !(40..=120).contains(&row.timeout)
        {
            return Err("held native acceptance command mismatch".to_string());
        }
        Ok(())
    }

    pub fn to_json_value(&self) -> JsonValue {
        let exit_code_val = match self.command.exit_code {
            Some(c) => JsonValue::Number(c.to_string()),
            None => JsonValue::Null,
        };

        let command_val = JsonValue::Object(vec![
            ("exit_code".to_string(), exit_code_val),
            (
                "timed_out".to_string(),
                JsonValue::Bool(self.command.timed_out),
            ),
            (
                "wall_seconds".to_string(),
                JsonValue::Number(self.command.wall_seconds.to_string()),
            ),
            (
                "stdout".to_string(),
                JsonValue::String(self.command.stdout.clone()),
            ),
            (
                "stderr".to_string(),
                JsonValue::String(self.command.stderr.clone()),
            ),
            (
                "output_truncated".to_string(),
                JsonValue::Bool(self.command.output_truncated),
            ),
        ]);

        JsonValue::Object(vec![
            (
                "contract_digest".to_string(),
                JsonValue::String(self.contract_digest.clone()),
            ),
            (
                "operator_sha256".to_string(),
                JsonValue::String(self.operator_sha256.clone()),
            ),
            ("id".to_string(), JsonValue::String(self.id.clone())),
            (
                "effective_argv".to_string(),
                JsonValue::Array(
                    self.effective_argv
                        .iter()
                        .map(|a| JsonValue::String(a.clone()))
                        .collect(),
                ),
            ),
            (
                "revision".to_string(),
                JsonValue::String(self.revision.clone()),
            ),
            (
                "capability".to_string(),
                JsonValue::String(self.capability.clone()),
            ),
            ("command".to_string(), command_val),
            ("passed".to_string(), JsonValue::Bool(self.passed)),
        ])
    }
}

fn compute_expected_tree(
    prepared: &Prepared,
    baseline: &std::collections::BTreeMap<String, Option<String>>,
    project_rules: &[crate::revision::ProjectRule],
) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut files: BTreeSet<String> = BTreeSet::new();
    for (path, hash_opt) in baseline {
        if hash_opt.is_some() {
            files.insert(path.clone());
        }
    }
    for rule in project_rules {
        files.insert(rule.source.clone());
    }

    let mut all_paths: BTreeSet<String> = BTreeSet::new();
    let authority = prepared.authority();
    for inp in &authority.draft.inputs {
        all_paths.insert(inp.clone());
    }
    for ws in &authority.draft.write_scope {
        all_paths.insert(ws.clone());
    }
    for rule in project_rules {
        all_paths.insert(rule.source.clone());
    }

    let mut dirs: BTreeSet<String> = BTreeSet::new();
    for path in &all_paths {
        let parts: Vec<&str> = path.split('/').collect();
        if parts.len() > 1 {
            let mut current = String::new();
            for &part in &parts[..parts.len() - 1] {
                if !current.is_empty() {
                    current.push('/');
                }
                current.push_str(part);
                dirs.insert(current.clone());
            }
        }
    }

    (files, dirs)
}

pub fn workspace_revision(prepared: &Prepared) -> Result<String, String> {
    workspace_revision_snapshot(prepared).map(|(revision, _, _)| revision)
}

pub(crate) fn workspace_revision_snapshot(
    prepared: &Prepared,
) -> Result<(String, revision::Snapshot, BTreeSet<String>), String> {
    if !prepared.is_ready() {
        return Err(WORKSPACE_NOT_READY.to_string());
    }

    prepared.verify()?;

    let authority = prepared.authority();

    let before_snapshot = current_snapshot(prepared)?;

    // Verify private-tree membership before snapshot
    let (expected_files_before, expected_dirs_before) = compute_expected_tree(
        prepared,
        &before_snapshot.baseline,
        &before_snapshot.project_rules,
    );
    private_tree::verify(
        &prepared.workspace,
        &expected_files_before,
        &expected_dirs_before,
    )?;

    // Snapshot workspace with draft
    let snap = current_snapshot(prepared)?;

    // Require baseline and full rules same across both snapshots
    if snap.baseline != before_snapshot.baseline
        || snap.project_rules != before_snapshot.project_rules
    {
        return Err("baseline or rules drifted during revision computation".to_string());
    }

    // Require full applicable rules equal initial authority.snapshot.project_rules
    if snap.project_rules != authority.snapshot.project_rules {
        return Err("applicable rules do not match initial snapshot".to_string());
    }

    // For each selected path outside write_scope require current baseline equal initial sealed baseline
    for (path, init_val) in &authority.snapshot.baseline {
        if !authority.draft.write_scope.iter().any(|ws| ws == path) {
            let current_val = snap.baseline.get(path);
            if current_val != Some(init_val) {
                return Err(format!(
                    "readonly data drift detected for path '{}': expected {:?}, got {:?}",
                    path, init_val, current_val
                ));
            }
        }
    }

    // Compute canonical revision using file_state::compute_revision
    let rev = file_state::compute_revision(
        &snap.baseline,
        &snap.project_rules,
        &authority.digest,
        &authority.operator_sha256,
    );

    // Verify private-tree membership after snapshot
    let (expected_files_after, expected_dirs_after) =
        compute_expected_tree(prepared, &snap.baseline, &snap.project_rules);
    private_tree::verify(
        &prepared.workspace,
        &expected_files_after,
        &expected_dirs_after,
    )?;

    // Revalidate prepared after snapshot
    prepared.verify()?;

    Ok((rev, snap, expected_dirs_after))
}

fn current_snapshot(prepared: &Prepared) -> Result<revision::Snapshot, String> {
    prepared.workspace.verify_visible_root()?;
    let authority = prepared.authority();

    let readonly_paths =
        file_state::derive_readonly_inputs(&authority.draft.inputs, &authority.draft.write_scope);

    let mut internal_inputs_set = BTreeSet::new();
    for p in readonly_paths {
        internal_inputs_set.insert(p);
    }

    for ws in &authority.draft.write_scope {
        let snap_opt = prepared
            .workspace
            .read(ws, file_state::MAX_CAPTURE_PER_FILE)?;
        if snap_opt.is_some() {
            internal_inputs_set.insert(ws.clone());
        }
    }

    let internal_inputs: Vec<String> = internal_inputs_set.into_iter().collect();

    let mut internal_draft = authority.draft.clone();
    internal_draft.inputs = internal_inputs;

    let snap = revision::snapshot(prepared.workspace(), &internal_draft)?;
    prepared.workspace.verify_visible_root()?;

    Ok(snap)
}

pub(crate) fn validate_and_normalize_argv(argv: &[String]) -> Result<Vec<String>, String> {
    if crate::builtin_check::supported(argv) {
        return Ok(argv.to_vec());
    }
    if argv.is_empty() {
        return Err(UNSUPPORTED_CHECK_CAPABILITY.to_string());
    }

    if command::uses_macos_sandbox() || std::env::var_os("SKY_STANDALONE_OCI").is_some() {
        if argv.len() > 64 {
            return Err(UNSUPPORTED_CHECK_CAPABILITY.to_string());
        }
        let bin = &argv[0];
        if bin.is_empty()
            || bin.contains('/')
            || bin.contains('\\')
            || bin == "."
            || bin == ".."
            || bin.contains('\0')
        {
            return Err(UNSUPPORTED_CHECK_CAPABILITY.to_string());
        }
        for arg in argv {
            if arg.is_empty() || arg.chars().count() > 4000 || arg.contains('\0') {
                return Err(UNSUPPORTED_CHECK_CAPABILITY.to_string());
            }
        }
        return Ok(argv.to_vec());
    }

    if argv[0] != "python3" {
        return Err(UNSUPPORTED_CHECK_CAPABILITY.to_string());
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
                return Err(UNSUPPORTED_CHECK_CAPABILITY.to_string());
            }
            has_b = true;
            idx += 1;
        } else if arg == "-I" {
            if has_i {
                return Err(UNSUPPORTED_CHECK_CAPABILITY.to_string());
            }
            has_i = true;
            idx += 1;
        } else {
            return Err(UNSUPPORTED_CHECK_CAPABILITY.to_string());
        }
    }

    if idx >= argv.len() || argv[idx] != "-c" {
        return Err(UNSUPPORTED_CHECK_CAPABILITY.to_string());
    }

    idx += 1; // skip -c
    if idx != argv.len() - 1 {
        // Must have exactly one last literal argument after -c
        return Err(UNSUPPORTED_CHECK_CAPABILITY.to_string());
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

pub const CHECK_BACKEND_FAILED: &str = "CHECK_BACKEND_FAILED";
pub const CHECK_EXECUTABLE_MISSING: &str = "CHECK_EXECUTABLE_MISSING";

pub fn run_check(prepared: &Prepared, id: &str) -> Result<CheckReceipt, String> {
    run_check_until(
        prepared,
        id,
        &std::sync::atomic::AtomicBool::new(false),
        crate::model_client::Deadline::Unlimited,
    )
}

pub fn run_check_until(
    prepared: &Prepared,
    id: &str,
    cancel: &std::sync::atomic::AtomicBool,
    deadline: crate::model_client::Deadline,
) -> Result<CheckReceipt, String> {
    run_check_until_with(prepared, id, cancel, deadline, None)
}

/// Same as run_check_until, but a caller that already holds a revision proof
/// for the current workspace can skip the initial full revision scan. The
/// post-check revision is still computed and must equal this value.
pub fn run_check_until_with(
    prepared: &Prepared,
    id: &str,
    cancel: &std::sync::atomic::AtomicBool,
    deadline: crate::model_client::Deadline,
    known_revision: Option<&str>,
) -> Result<CheckReceipt, String> {
    if !prepared.is_ready() {
        return Err(WORKSPACE_NOT_READY.to_string());
    }

    let authority = prepared.authority();

    // Check ID must be selected by original draft.checks AND exact held policy.checks row
    if !authority.draft.checks.iter().any(|c| c == id) {
        return Err(CHECK_DENIED.to_string());
    }

    let (ordinal, policy_row) = prepared
        .policy()
        .checks
        .iter()
        .enumerate()
        .find(|(_, row)| row.id == id)
        .ok_or_else(|| CHECK_DENIED.to_string())?;

    let effective_argv = validate_and_normalize_argv(&policy_row.argv)?;

    let initial_rev = match known_revision {
        Some(revision) => revision.to_string(),
        None => workspace_revision(prepared)?,
    };

    let execution_row = PolicyRow {
        id: policy_row.id.clone(),
        argv: effective_argv.clone(),
        cwd: policy_row.cwd.clone(),
        timeout: policy_row.timeout,
    };

    let command_paths = CommandPaths {
        workspace: PathBuf::from(prepared.workspace()),
        scratch: PathBuf::from(prepared.scratch()),
        extra_read: Vec::new(),
    };

    let backend = if crate::builtin_check::supported(&execution_row.argv) {
        "single-process"
    } else if command::uses_macos_sandbox() {
        "native_macos_sandbox"
    } else if std::env::var_os("SKY_HOST_CHECKS").as_deref() == Some(std::ffi::OsStr::new("1")) {
        "host"
    } else {
        "oci"
    };
    let check_started = std::time::Instant::now();
    let check = crate::telemetry::number(ordinal + 1);
    crate::telemetry::emit("check_start", &[("check", check.clone())]);
    crate::live_log::emit(vec![
        ("event".into(), JsonValue::String("check_start".into())),
        ("id".into(), JsonValue::String(id.to_string())),
        ("backend".into(), JsonValue::String(backend.into())),
        (
            "timeout_s".into(),
            JsonValue::Number(policy_row.timeout.to_string()),
        ),
    ]);
    crate::live_log::update_status(vec![
        ("phase".into(), JsonValue::String("check_running".into())),
        ("active_check".into(), JsonValue::String(id.to_string())),
        ("backend".into(), JsonValue::String(backend.into())),
    ]);
    let exec_res = command::execute_until(&execution_row, &command_paths, cancel, deadline);

    match &exec_res {
        Ok(receipt) => {
            let exit_val = match receipt.exit_code {
                Some(c) => JsonValue::Number(c.to_string()),
                None => JsonValue::Null,
            };
            crate::live_log::emit(vec![
                ("event".into(), JsonValue::String("check_done".into())),
                ("id".into(), JsonValue::String(id.to_string())),
                ("backend".into(), JsonValue::String(backend.into())),
                ("exit_code".into(), exit_val),
                ("timed_out".into(), JsonValue::Bool(receipt.timed_out)),
                (
                    "wall_ms".into(),
                    JsonValue::Number(((receipt.wall_seconds * 1000.0) as u64).to_string()),
                ),
            ]);
        }
        Err(err) => {
            crate::live_log::emit(vec![
                ("event".into(), JsonValue::String("check_error".into())),
                ("id".into(), JsonValue::String(id.to_string())),
                ("backend".into(), JsonValue::String(backend.into())),
                ("error".into(), JsonValue::String(err.clone())),
            ]);
        }
    }

    // workspace_revision on success AND backend error; it opens with the same
    // prepared.verify internally, so a separate outer verify in the same window
    // is a literal duplicate.
    let rev_after_res = workspace_revision(prepared);

    let integrity_ok = match &rev_after_res {
        Ok(rev) => rev == &initial_rev,
        Err(_) => false,
    };
    let command = exec_res.as_ref().ok();
    crate::telemetry::emit(
        "check_done",
        &[
            ("check", check),
            (
                "elapsed_ms",
                crate::telemetry::elapsed(check_started.elapsed()),
            ),
            (
                "exit_code",
                command
                    .and_then(|receipt| receipt.exit_code)
                    .map(crate::telemetry::number)
                    .unwrap_or(JsonValue::Null),
            ),
            (
                "timed_out",
                command
                    .map(|receipt| JsonValue::Bool(receipt.timed_out))
                    .unwrap_or(JsonValue::Null),
            ),
            (
                "output_truncated",
                command
                    .map(|receipt| JsonValue::Bool(receipt.output_truncated))
                    .unwrap_or(JsonValue::Null),
            ),
            ("integrity_ok", JsonValue::Bool(integrity_ok)),
            ("backend_ok", JsonValue::Bool(exec_res.is_ok())),
        ],
    );

    if !integrity_ok {
        return Err(CHECK_MUTATED_WORKSPACE.to_string());
    }

    let cmd_receipt = exec_res.map_err(|err| match err.as_str() {
        "CANCELLED" | "BUDGET_EXHAUSTED" | "DEADLINE_EXCEEDED" => err,
        _ => CHECK_BACKEND_FAILED.to_string(),
    })?;

    // A shell, script or application can itself return 127. Only a separate
    // lookup of this mandatory command in the pinned image proves its absence.
    if cmd_receipt.exit_code == Some(127)
        && !cmd_receipt.timed_out
        && let Some(profile) = std::env::var_os("SKY_STANDALONE_OCI")
        && let Ok(Some(row)) = crate::container_engine::missing_check_executable(
            std::slice::from_ref(&execution_row),
            &command_paths,
            cancel,
            deadline,
            std::path::Path::new(&profile),
        )
    {
        crate::live_log::emit(vec![
            (
                "event".into(),
                JsonValue::String("check_executable_missing".into()),
            ),
            ("check_id".into(), JsonValue::String(row.id.clone())),
            ("executable".into(), JsonValue::String(row.argv[0].clone())),
        ]);
        return Err(CHECK_EXECUTABLE_MISSING.into());
    }

    let passed =
        cmd_receipt.exit_code == Some(0) && !cmd_receipt.timed_out && !cmd_receipt.output_truncated;

    Ok(CheckReceipt {
        contract_digest: authority.digest.clone(),
        operator_sha256: authority.operator_sha256.clone(),
        id: id.to_string(),
        effective_argv,
        revision: initial_rev,
        capability: LOCAL_CHECK_CAPABILITY.to_string(),
        command: cmd_receipt,
        passed,
    })
}

// Sky by NEXCORE · Created by Teo / Copyright (c) 2026 Teo / SPDX-License-Identifier: MPL-2.0

pub(crate) struct NativeCommandResult {
    command: crate::command::CommandReceipt,
    effective_argv: Vec<String>,
    revision: String,
    contract_digest: String,
    operator_sha256: String,
    id: String,
}

impl NativeCommandResult {
    pub(crate) fn command(&self) -> &crate::command::CommandReceipt {
        &self.command
    }
}

enum TargetSelector {
    Command,
    Check,
}

fn run_native_common(
    prepared: &crate::workspace::Prepared,
    id: &str,
    supervisor: &mut crate::oci_probe::NativeCommandSupervisor<'_>,
    context: &crate::oci_roles::Context<'_>,
    seccomp_digest: &str,
    cancel: &std::sync::atomic::AtomicBool,
    selector: TargetSelector,
) -> Result<NativeCommandResult, String> {
    if !prepared.is_ready() {
        return Err(WORKSPACE_NOT_READY.to_string());
    }

    let initial_rev = workspace_revision(prepared)?;

    if cancel.load(std::sync::atomic::Ordering::Relaxed) {
        return Err("CANCELLED".to_string());
    }

    if supervisor.is_quarantined() {
        return Err("NATIVE_SESSION_QUARANTINED".to_string());
    }

    let authority = prepared.authority();

    let (draft_match, policy_rows) = match selector {
        TargetSelector::Command => (
            authority.draft.commands.iter().any(|c| c == id),
            &prepared.policy().commands,
        ),
        TargetSelector::Check => (
            authority.draft.checks.iter().any(|c| c == id),
            &prepared.policy().checks,
        ),
    };

    if !draft_match {
        return Err(CHECK_DENIED.to_string());
    }

    let matching_rows: Vec<&crate::sealed::PolicyRow> =
        policy_rows.iter().filter(|r| r.id == id).collect();
    if matching_rows.len() != 1 {
        return Err(CHECK_DENIED.to_string());
    }
    let selected_row = matching_rows[0];

    if context.check_id != selected_row.id {
        return Err(UNSUPPORTED_CHECK_CAPABILITY.to_string());
    }
    if context.contract_digest != authority.digest {
        return Err(UNSUPPORTED_CHECK_CAPABILITY.to_string());
    }
    if context.revision != initial_rev {
        return Err(UNSUPPORTED_CHECK_CAPABILITY.to_string());
    }
    if context.timeout_seconds != selected_row.timeout {
        return Err(UNSUPPORTED_CHECK_CAPABILITY.to_string());
    }

    let mapped_exec = crate::native_preflight::executable(selected_row, context.image)
        .map_err(|_| UNSUPPORTED_CHECK_CAPABILITY.to_string())?;

    let mut effective_argv = Vec::with_capacity(selected_row.argv.len());
    effective_argv.push(mapped_exec.to_string());
    for arg in &selected_row.argv[1..] {
        effective_argv.push(arg.clone());
    }

    let supervisor_row = crate::sealed::PolicyRow {
        id: selected_row.id.clone(),
        argv: effective_argv.clone(),
        cwd: selected_row.cwd.clone(),
        timeout: selected_row.timeout,
    };

    let snap = current_snapshot(prepared)?;
    let (expected_files, _expected_dirs) =
        compute_expected_tree(prepared, &snap.baseline, &snap.project_rules);

    if expected_files.is_empty() || expected_files.len() > 1023 {
        return Err(UNSUPPORTED_CHECK_CAPABILITY.to_string());
    }

    let mut retained_snapshots: Vec<crate::native_fs::FileSnapshot> =
        Vec::with_capacity(expected_files.len());
    let mut total_bytes: usize = 0;

    for path in &expected_files {
        let file_snap = match prepared
            .workspace
            .read(path, crate::file_state::MAX_CAPTURE_PER_FILE)?
        {
            Some(s) => s,
            None => return Err(CHECK_MUTATED_WORKSPACE.to_string()),
        };

        if file_snap.bytes.len() > crate::file_state::MAX_CAPTURE_PER_FILE {
            return Err(UNSUPPORTED_CHECK_CAPABILITY.to_string());
        }

        total_bytes = match total_bytes.checked_add(file_snap.bytes.len()) {
            Some(sum) => sum,
            None => return Err(UNSUPPORTED_CHECK_CAPABILITY.to_string()),
        };

        if total_bytes > crate::file_state::MAX_CAPTURE_TOTAL {
            return Err(UNSUPPORTED_CHECK_CAPABILITY.to_string());
        }

        retained_snapshots.push(file_snap);
    }

    let mut stage_files: Vec<crate::oci_probe::NativeStageFile<'_>> =
        Vec::with_capacity(expected_files.len());
    for (path, file_snap) in expected_files.iter().zip(retained_snapshots.iter()) {
        stage_files.push(crate::oci_probe::NativeStageFile {
            path: path.as_str(),
            snapshot: file_snap,
        });
    }

    let pre_rev = workspace_revision(prepared);
    let pre_ok = match &pre_rev {
        Ok(r) => r == &initial_rev,
        Err(_) => false,
    };
    if !pre_ok {
        return Err(CHECK_MUTATED_WORKSPACE.to_string());
    }

    let attempt_result = supervisor.run_selected(
        &supervisor_row,
        context,
        &stage_files,
        seccomp_digest,
        cancel,
    );

    let post_rev = workspace_revision(prepared);
    let post_ok = match &post_rev {
        Ok(r) => r == &initial_rev,
        Err(_) => false,
    };
    if !post_ok {
        return Err(CHECK_MUTATED_WORKSPACE.to_string());
    }

    let index = match attempt_result {
        Ok(idx) => idx,
        Err(e) => return Err(e.to_string()),
    };

    if supervisor.is_quarantined() {
        return Err("NATIVE_SESSION_QUARANTINED".to_string());
    }

    let entry = match supervisor.entries().get(index) {
        Some(e) => e,
        None => return Err("NATIVE_SESSION_QUARANTINED".to_string()),
    };

    if entry.error().is_some() {
        return Err("NATIVE_SESSION_QUARANTINED".to_string());
    }

    let managed_cmd = match entry.command() {
        Some(c) => c,
        None => return Err("NATIVE_SESSION_QUARANTINED".to_string()),
    };

    if managed_cmd.is_quarantined() || managed_cmd.error().is_some() {
        return Err("NATIVE_SESSION_QUARANTINED".to_string());
    }

    let receipt = match managed_cmd.receipt() {
        Some(r) => r,
        None => return Err("NATIVE_SESSION_QUARANTINED".to_string()),
    };

    let command_clone = crate::command::CommandReceipt {
        exit_code: receipt.exit_code,
        timed_out: receipt.timed_out,
        wall_seconds: receipt.wall_seconds,
        stdout: receipt.stdout.clone(),
        stderr: receipt.stderr.clone(),
        output_truncated: receipt.output_truncated,
    };

    Ok(NativeCommandResult {
        command: command_clone,
        effective_argv,
        revision: initial_rev,
        contract_digest: authority.digest.clone(),
        operator_sha256: authority.operator_sha256.clone(),
        id: selected_row.id.clone(),
    })
}

pub(crate) fn run_command_native(
    prepared: &crate::workspace::Prepared,
    id: &str,
    supervisor: &mut crate::oci_probe::NativeCommandSupervisor<'_>,
    context: &crate::oci_roles::Context<'_>,
    seccomp_digest: &str,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<NativeCommandResult, String> {
    run_native_common(
        prepared,
        id,
        supervisor,
        context,
        seccomp_digest,
        cancel,
        TargetSelector::Command,
    )
}

pub(crate) fn run_check_native(
    prepared: &crate::workspace::Prepared,
    id: &str,
    supervisor: &mut crate::oci_probe::NativeCommandSupervisor<'_>,
    context: &crate::oci_roles::Context<'_>,
    seccomp_digest: &str,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<CheckReceipt, String> {
    let result = run_native_common(
        prepared,
        id,
        supervisor,
        context,
        seccomp_digest,
        cancel,
        TargetSelector::Check,
    )?;

    let passed = result.command.exit_code == Some(0)
        && !result.command.timed_out
        && !result.command.output_truncated;

    Ok(CheckReceipt {
        contract_digest: result.contract_digest,
        operator_sha256: result.operator_sha256,
        id: result.id,
        effective_argv: result.effective_argv,
        revision: result.revision,
        capability: "native-rootless-oci".to_string(),
        command: result.command,
        passed,
    })
}
