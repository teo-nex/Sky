// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use std::io::{self, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use crate::{
    envelope,
    json::JsonValue,
    model_cli_input::Inputs,
    model_client::Client,
    model_loop,
    model_request,
    native_fs::Root,
    private_state,
    sealed::Policy,
    worker_tools::Tools,
    workspace::Prepared,
};

pub const INVALID_INPUT: &str = "INVALID_INPUT";
pub const CANCELLED: &str = "CANCELLED";

fn rooted_open_os_error(error: &str) -> Option<u32> {
    // The Windows rooted filesystem propagates this Win32 error as a String.
    let (_, code) = error
        .strip_prefix("NT rooted open failed: ")?
        .rsplit_once(" (os error ")?;
    code.strip_suffix(')')?.parse().ok()
}

/// Report a startup failure to the local diagnostic log while keeping the
/// public result code unchanged. Never write the underlying error text: it
/// can contain paths or other task and environment data.
pub fn report_startup_failure(stage: &'static str, error: &str) -> &'static str {
    let mut stderr = io::stderr().lock();
    if let Some(code) = rooted_open_os_error(error) {
        let _ = writeln!(
            stderr,
            r#"{{"event":"worker_startup_failed","stage":"{stage}","cause":"NT_ROOTED_OPEN","os_error":{code}}}"#
        );
    } else {
        match error {
            crate::model_client::ERR_MISSING_CREDENTIAL
            | crate::model_client::ERR_INVALID_CREDENTIAL => {
                let _ = writeln!(
                    stderr,
                    r#"{{"event":"worker_startup_failed","stage":"{stage}","cause":"{error}"}}"#
                );
            }
            _ => {
                let _ = writeln!(
                    stderr,
                    r#"{{"event":"worker_startup_failed","stage":"{stage}"}}"#
                );
            }
        }
    }
    INVALID_INPUT
}

pub struct Outcome {
    pub outcome: model_loop::Outcome,
    pub tools_used: u64,
    pub terminal: bool,
}

struct CancelObserverGuard {
    done: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl Drop for CancelObserverGuard {
    fn drop(&mut self) {
        self.done.store(true, Ordering::Release);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

pub fn run(
    project: &Path,
    sealed: &str,
    policy: &Policy,
    inputs: Inputs,
    state: &Path,
) -> Result<Outcome, &'static str> {
    // 1. Validate envelope and request before credential/state/network
    let validated = envelope::validate(project, sealed, policy)
        .map_err(|e| report_startup_failure("validate_envelope", &e))?;

    let request = model_request::validate(&inputs.request, &validated.draft.budgets, &policy.budgets)
        .map_err(|e| {
            if e == model_loop::CONTEXT_LIMIT {
                model_loop::CONTEXT_LIMIT
            } else {
                report_startup_failure("validate_request", e)
            }
        })?;

    // Pre-cancel returns runtime Outcome.error CANCELLED, used 0, terminal true, no HTTP
    if request.cancelled {
        return Ok(Outcome {
            outcome: model_loop::Outcome {
                messages: JsonValue::Null,
                turns: Vec::new(),
                error: Some(CANCELLED.to_string()),
            },
            tools_used: 0,
            terminal: true,
        });
    }

    // 2. Open client (ONLY secret reader)

    let ui_adapters = ui_runtime_load_and_attach().inspect_err(|error| {
        report_startup_failure("load_ui_adapters", error);
    })?;

    let client = Client::open(inputs.config)
        .map_err(|e| report_startup_failure("open_model_client", &e))?;

    // 3. Open root and create private states
    let root = Root::open(project).map_err(|e| report_startup_failure("open_project_root", &e))?;
    let session_private = private_state::create(&root, state)
        .map_err(|e| report_startup_failure("create_private_state", &e))?;

    let prepared_path = state.join("prepared");
    let session_path = state.join("session");

    let prepared = Prepared::open(project, sealed, policy, &prepared_path)
        .map_err(|e| report_startup_failure("prepare_workspace", &e))?;
    let mut tools = Tools::open(prepared, &session_path)
        .map_err(|e| report_startup_failure("open_worker_tools", &e))?;

    // 4. Cancel file setup via Root::create
    let cancel_initial = session_private
        .create("cancel", &[b'0'], 0o600)
        .map_err(|e| report_startup_failure("create_cancel_file", &e))?;

    let pinned_dev = cancel_initial.dev;
    let pinned_inode = cancel_initial.inode;

    let cancelled_flag = Arc::new(AtomicBool::new(false));
    let done_flag = Arc::new(AtomicBool::new(false));

    let watcher_cancel = Arc::clone(&cancelled_flag);
    let watcher_done = Arc::clone(&done_flag);
    let watcher_root = session_private;

    let join_handle = thread::Builder::new()
        .spawn(move || {
            while !watcher_done.load(Ordering::Acquire) {
                thread::sleep(Duration::from_millis(15));
                if watcher_done.load(Ordering::Acquire) {
                    break;
                }
                match watcher_root.read("cancel", 2) {
                    Ok(Some(snap)) => {
                        if snap.dev != pinned_dev
                            || snap.inode != pinned_inode
                            || snap.mode & 0o777 != 0o600
                            || snap.bytes.len() != 1
                        {
                            watcher_cancel.store(true, Ordering::Release);
                            break;
                        }
                        if snap.bytes[0] == b'1' {
                            watcher_cancel.store(true, Ordering::Release);
                            break;
                        } else if snap.bytes[0] != b'0' {
                            watcher_cancel.store(true, Ordering::Release);
                            break;
                        }
                    }
                    _ => {
                        watcher_cancel.store(true, Ordering::Release);
                        break;
                    }
                }
            }
        })
        .map_err(|_| report_startup_failure("start_cancel_observer", ""))?;

    let _guard = CancelObserverGuard {
        done: done_flag,
        handle: Some(join_handle),
    };

    // 5. Calculate deadline: min(now + timeout, tools.deadline())
    let requested_deadline = crate::model_client::Deadline::after_millis(request.timeout_ms)
        .ok_or_else(|| report_startup_failure("create_request_deadline", ""))?;
    let deadline = requested_deadline.min(tools.deadline());

    // 6. Run model_loop once
    ui_runtime_install_adapters(&mut tools, ui_adapters).inspect_err(|error| {
        report_startup_failure("install_ui_adapters", error);
    })?;


    let mut outcome = model_loop::run_with_feedback(
        &client,
        request.messages,
        &mut tools,
        request.limits,
        deadline,
        &cancelled_flag,
                request.parent_feedback.then_some(state),
    );

    if outcome.error.is_none() {
        if let Some(turn) = outcome.turns.last().filter(|turn|
            crate::model_completion::verified(turn, &validated.draft.checks)
        ) {
            let proof = turn.tool_results.last().and_then(|verification| {
                verification.get("revision").and_then(JsonValue::as_str)
            }).ok_or_else(|| "Missing verification revision".to_string()).and_then(|revision| {
                let receipt = tools.candidate_receipt(revision)?;
                Root::open(state)?.create(
                    "VERIFIED-CANDIDATE.json", crate::json::stringify(&receipt).as_bytes(), 0o600,
                )
            });
            if proof.is_err() {
                outcome.error = Some("INTEGRITY_ERROR".to_string());
            }
        }
    }

    let tools_used = tools.used();
    let terminal = tools.is_terminal();

    Ok(Outcome {
        outcome,
        tools_used,
        terminal,
    })
}



struct NativeRuntimeOwner<'borrow, 'root> {
    supervisor: &'borrow mut crate::oci_probe::NativeCommandSupervisor<'root>,
    journal: &'borrow crate::native_fs::Root,
    digest: String,
    state_identity: String,
    journal_failed: bool,
    drain_uncertain_or_error: bool,
    locally_settled: bool,
    quarantine_persisted: bool,
    observation_records_written: usize,
}

impl<'borrow, 'root> NativeRuntimeOwner<'borrow, 'root> {
    fn validate_hex_64(s: &str) -> bool {
        if s.len() != 64 {
            return false;
        }
        for &b in s.as_bytes() {
            if !(b >= b'0' && b <= b'9' || b >= b'a' && b <= b'f') {
                return false;
            }
        }
        true
    }

    fn new(
        supervisor: &'borrow mut crate::oci_probe::NativeCommandSupervisor<'root>,
        journal: &'borrow crate::native_fs::Root,
        digest: &str,
        state_identity: &str,
    ) -> Result<Self, &'static str> {
        if !Self::validate_hex_64(digest) || !Self::validate_hex_64(state_identity) {
            return Err("INVALID_INPUT");
        }

        Ok(NativeRuntimeOwner {
            supervisor,
            journal,
            digest: digest.to_string(),
            state_identity: state_identity.to_string(),
            journal_failed: false,
            drain_uncertain_or_error: false,
            locally_settled: false,
            quarantine_persisted: false,
            observation_records_written: 0,
        })
    }

    fn has_child(cap: Option<&crate::oci_probe::Capture>) -> usize {
        if let Some(c) = cap {
            if c.unreaped_child.is_some() {
                return 1;
            }
        }
        0
    }

    fn count_retained_children_in_entry(entry: &crate::oci_probe::NativeCommandEntry<'root>) -> usize {
        let cmd = match entry.command() {
            Some(c) => c,
            None => return 0,
        };
        let run_cap = cmd.capture();
        let mut count = 0;

        count += Self::has_child(run_cap.boot());

        if let Some(task_cap) = run_cap.task() {
            let creation = &task_cap.creation;
            count += Self::has_child(creation.boot_capture.as_ref());
            count += Self::has_child(creation.create_capture.as_ref());

            if let Some(safety_cleanup) = &task_cap.safety_cleanup {
                count += Self::has_child(safety_cleanup.boot_before.as_ref());
                count += Self::has_child(safety_cleanup.remove.as_ref());
                count += Self::has_child(safety_cleanup.exists.as_ref());
                count += Self::has_child(safety_cleanup.cgroup_absent.as_ref());
                count += Self::has_child(safety_cleanup.boot_after.as_ref());
            }

            if let Some(created_task) = &task_cap.task {
                if let Some(init) = &created_task.initialization {
                    count += Self::has_child(init.init_capture.as_ref());
                    count += Self::has_child(init.image_capture.as_ref());
                    count += Self::has_child(init.initialized_capture.as_ref());
                    count += Self::has_child(init.spec_capture.as_ref());
                    count += Self::has_child(init.boot_capture.as_ref());
                }

                if let Some(owned_attach) = &created_task.attach {
                    let attach = &owned_attach.attach;
                    if attach.gate.capture.unreaped_child.is_some() {
                        count += 1;
                    }
                    count += Self::has_child(attach.inspections[0].as_ref());
                    count += Self::has_child(attach.inspections[1].as_ref());
                    count += Self::has_child(attach.spec_capture.as_ref());
                    count += Self::has_child(attach.boot_capture.as_ref());
                }

                if let Some(cleanup) = &created_task.cleanup {
                    count += Self::has_child(cleanup.boot_before.as_ref());
                    count += Self::has_child(cleanup.remove.as_ref());
                    count += Self::has_child(cleanup.exists.as_ref());
                    count += Self::has_child(cleanup.cgroup_absent.as_ref());
                    count += Self::has_child(cleanup.boot_after.as_ref());
                }
            }
        }

        count
    }

    fn count_total_retained_children(&self) -> usize {
        let mut total = 0;
        for entry in self.supervisor.entries() {
            total += Self::count_retained_children_in_entry(entry);
        }
        total
    }

    fn sanitize_failure_code(code: Option<&'static str>) -> JsonValue {
        match code {
            None => JsonValue::Null,
            Some(s) => {
                if s.is_empty() || s.len() > 64 {
                    JsonValue::String("NATIVE_FAILURE_UNKNOWN".to_string())
                } else if s
                    .bytes()
                    .all(|b| (b >= b'A' && b <= b'Z') || (b >= b'0' && b <= b'9') || b == b'_')
                {
                    JsonValue::String(s.to_string())
                } else {
                    JsonValue::String("NATIVE_FAILURE_UNKNOWN".to_string())
                }
            }
        }
    }

    fn record_diagnostics_if_quarantined(&mut self) {
        let entries = self.supervisor.entries();
        let truncated = entries.len() > 64;
        let mut entry_records = Vec::new();

        for (idx, entry) in entries.iter().take(64).enumerate() {
            let mut record = Vec::new();
            record.push(("index".to_string(), JsonValue::Number(idx.to_string())));
            record.push(("nonce".to_string(), JsonValue::String(entry.nonce().to_string())));
            record.push(("entry_error".to_string(), Self::sanitize_failure_code(entry.error())));

            if let Some(cmd) = entry.command() {
                record.push(("managed_error".to_string(), Self::sanitize_failure_code(cmd.error())));

                let capture = cmd.capture();
                record.push(("capture_error".to_string(), Self::sanitize_failure_code(capture.error())));

                if let Some(task_cap) = capture.task() {
                    record.push((
                        "creation_error".to_string(),
                        Self::sanitize_failure_code(task_cap.creation.error),
                    ));
                    record.push((
                        "scope_error".to_string(),
                        Self::sanitize_failure_code(task_cap.scope_error),
                    ));
                    record.push((
                        "task_error".to_string(),
                        Self::sanitize_failure_code(task_cap.task_error),
                    ));
                    record.push((
                        "safety_cleanup_error".to_string(),
                        Self::sanitize_failure_code(task_cap.safety_cleanup_error),
                    ));

                    if let Some(created) = &task_cap.task {
                        record.push((
                            "initialization_error".to_string(),
                            Self::sanitize_failure_code(created.initialization_error),
                        ));
                        record.push((
                            "attach_error".to_string(),
                            Self::sanitize_failure_code(created.attach_error),
                        ));
                        record.push((
                            "cleanup_error".to_string(),
                            Self::sanitize_failure_code(created.cleanup_error),
                        ));
                    }
                }
            }

            entry_records.push(JsonValue::Object(record));
        }

        let mut root_obj = Vec::new();
        root_obj.push(("schema_version".to_string(), JsonValue::Number("1".to_string())));
        root_obj.push(("execution_authority".to_string(), JsonValue::Bool(false)));
        root_obj.push(("vm_quiescence_proved".to_string(), JsonValue::Bool(false)));
        root_obj.push(("truncated".to_string(), JsonValue::Bool(truncated)));
        root_obj.push(("entries".to_string(), JsonValue::Array(entry_records)));

        let diag_val = JsonValue::Object(root_obj);
        let diag_str = crate::json::stringify(&diag_val);
        let expected_bytes = diag_str.as_bytes();
        let expected_sha256 = crate::sha256::hex(expected_bytes);

        let diag_seed = format!("native-failure-{}:{}", self.digest, self.state_identity);
        let diag_leaf_hash = crate::sha256::hex(diag_seed.as_bytes());
        let diag_leaf = format!("native-failure-{}.json", diag_leaf_hash);

        if self.journal.verify_visible_root().is_err() {
            self.journal_failed = true;
            return;
        }

        match self.journal.create(&diag_leaf, expected_bytes, 0o400) {
            Ok(snap) => {
                if snap.bytes != expected_bytes
                    || snap.sha256 != expected_sha256
                    || snap.mode & 0o7777 != 0o400
                {
                    self.journal_failed = true;
                    return;
                }
                if self.journal.verify_visible_root().is_err() {
                    self.journal_failed = true;
                    return;
                }
                match self.journal.read(&diag_leaf, expected_bytes.len() + 1) {
                    Ok(Some(read_snap)) => {
                        if read_snap.dev != snap.dev
                            || read_snap.inode != snap.inode
                            || read_snap.mode & 0o7777 != 0o400
                            || read_snap.bytes != expected_bytes
                            || read_snap.sha256 != expected_sha256
                        {
                            self.journal_failed = true;
                            return;
                        }
                    }
                    _ => {
                        self.journal_failed = true;
                        return;
                    }
                }
            }
            Err(_) => {
                let first_read = match self.journal.read(&diag_leaf, expected_bytes.len() + 1) {
                    Ok(Some(s)) => s,
                    _ => {
                        self.journal_failed = true;
                        return;
                    }
                };

                let second_read = match self.journal.read(&diag_leaf, expected_bytes.len() + 1) {
                    Ok(Some(s)) => s,
                    _ => {
                        self.journal_failed = true;
                        return;
                    }
                };

                if first_read.dev != second_read.dev
                    || first_read.inode != second_read.inode
                    || first_read.mode & 0o7777 != 0o400
                    || second_read.mode & 0o7777 != 0o400
                    || first_read.bytes != expected_bytes
                    || second_read.bytes != expected_bytes
                    || first_read.sha256 != expected_sha256
                    || second_read.sha256 != expected_sha256
                {
                    self.journal_failed = true;
                    return;
                }

                if self.journal.verify_visible_root().is_err() {
                    self.journal_failed = true;
                    return;
                }
            }
        }
    }

    fn persist_quarantine_if_needed(&mut self, retained_count: usize) {
        if self.quarantine_persisted {
            return;
        }

        let needs_quarantine = self.supervisor.is_quarantined()
            || retained_count > 0
            || self.drain_uncertain_or_error
            || self.journal_failed;

        if !needs_quarantine {
            return;
        }

        self.record_diagnostics_if_quarantined();

        let expected_json = format!(
            "{{\"schema_version\":1,\"quarantined\":true,\"execution_authority\":false,\"vm_quiescence_proved\":false,\"contract_digest\":\"{}\"}}",
            self.digest
        );
        let expected_bytes = expected_json.as_bytes();
        let expected_sha256 = crate::sha256::hex(expected_bytes);

        if self.journal.verify_visible_root().is_err() {
            self.journal_failed = true;
            return;
        }

        match self.journal.create("native-quarantine.json", expected_bytes, 0o400) {
            Ok(snap) => {
                if snap.bytes != expected_bytes
                    || snap.sha256 != expected_sha256
                    || snap.mode & 0o7777 != 0o400
                {
                    self.journal_failed = true;
                    return;
                }
                if self.journal.verify_visible_root().is_err() {
                    self.journal_failed = true;
                    return;
                }
                match self.journal.read("native-quarantine.json", expected_bytes.len() + 1) {
                    Ok(Some(read_snap)) => {
                        if read_snap.dev != snap.dev
                            || read_snap.inode != snap.inode
                            || read_snap.mode & 0o7777 != 0o400
                            || read_snap.bytes != expected_bytes
                            || read_snap.sha256 != expected_sha256
                        {
                            self.journal_failed = true;
                            return;
                        }
                    }
                    _ => {
                        self.journal_failed = true;
                        return;
                    }
                }
                self.quarantine_persisted = true;
            }
            Err(_) => {
                let first_read = match self.journal.read("native-quarantine.json", expected_bytes.len() + 1) {
                    Ok(Some(s)) => s,
                    _ => {
                        self.journal_failed = true;
                        return;
                    }
                };

                let second_read = match self.journal.read("native-quarantine.json", expected_bytes.len() + 1) {
                    Ok(Some(s)) => s,
                    _ => {
                        self.journal_failed = true;
                        return;
                    }
                };

                if first_read.dev != second_read.dev
                    || first_read.inode != second_read.inode
                    || first_read.mode & 0o7777 != 0o400
                    || second_read.mode & 0o7777 != 0o400
                    || first_read.bytes != expected_bytes
                    || second_read.bytes != expected_bytes
                    || first_read.sha256 != expected_sha256
                    || second_read.sha256 != expected_sha256
                {
                    self.journal_failed = true;
                    return;
                }

                if self.journal.verify_visible_root().is_err() {
                    self.journal_failed = true;
                    return;
                }

                self.quarantine_persisted = true;
            }
        }
    }

    fn check_report_completeness(
        supervisor_entries: &[crate::oci_probe::NativeCommandEntry<'root>],
        obs: &crate::oci_probe::NativeSupervisorObservation,
        retained_count: usize,
    ) -> bool {
        let obs_entries = obs.entries();
        if obs_entries.len() != supervisor_entries.len() {
            return false;
        }

        let mut total_reaped_settlements = 0;

        for (idx, sup_entry) in supervisor_entries.iter().enumerate() {
            let obs_entry = match obs_entries.get(idx) {
                Some(e) => e,
                None => return false,
            };

            if obs_entry.index() != idx {
                return false;
            }
            if obs_entry.nonce() != sup_entry.nonce() {
                return false;
            }
            if obs_entry.deferred() {
                return false;
            }
            if obs_entry.error().is_some() {
                return false;
            }

            let cmd_obs = match obs_entry.command() {
                Some(c) => c,
                None => return false,
            };

            for &d in cmd_obs.deferred().iter() {
                if d {
                    return false;
                }
            }

            for err in cmd_obs.errors().iter() {
                if err.is_some() {
                    return false;
                }
            }

            for slot in cmd_obs.slots().iter() {
                if let Some(settlement) = slot {
                    if !settlement.child_reaped() {
                        return false;
                    }
                    if settlement.error().is_some() {
                        return false;
                    }
                    if settlement.signals_before_reap() != 0 {
                        return false;
                    }
                    if settlement.signals_after_reap() != 0 {
                        return false;
                    }
                    total_reaped_settlements += 1;
                }
            }
        }

        total_reaped_settlements == retained_count
    }

    fn record_observation(&mut self, obs: &crate::oci_probe::NativeSupervisorObservation) {
        if self.observation_records_written >= 64 {
            let _ = std::io::Write::write_all(
                &mut std::io::stderr(),
                b"observation record limit reached\n",
            );
            return;
        }

        let counter = self.observation_records_written;
        self.observation_records_written += 1;

        let seed = format!(
            "{}{}{}{}",
            self.digest,
            "observation",
            self.state_identity,
            counter
        );
        let hash = crate::sha256::hex(seed.as_bytes());
        let leaf = format!("native-observation-{}.json", &hash[..32]);

        match crate::oci_probe::native_observation_record(obs, self.journal, &leaf) {
            Ok(_) => {}
            Err(_) => {
                self.journal_failed = true;
                self.drain_uncertain_or_error = true;
            }
        }
    }

    fn finish(&mut self) {
        if self.locally_settled {
            return;
        }

        loop {
            let retained_count = self.count_total_retained_children();

            let settle_res = self.supervisor.settle_local_children(Duration::from_secs(10));
            if settle_res.is_err() {
                self.drain_uncertain_or_error = true;
            }

            let observe_res = self.supervisor.observe_local_children(Duration::from_secs(10));

            let mut fresh_report_complete = false;

            match observe_res {
                Ok(ref obs) => {
                    let admission_res = crate::oci_probe::native_observation_json(obs);
                    match admission_res {
                        Ok(_) => {
                            let complete = Self::check_report_completeness(
                                self.supervisor.entries(),
                                obs,
                                retained_count,
                            );

                            if !complete {
                                self.drain_uncertain_or_error = true;
                            } else {
                                fresh_report_complete = true;
                            }

                            self.record_observation(obs);
                        }
                        Err(_) => {
                            self.drain_uncertain_or_error = true;
                        }
                    }
                }
                Err(_) => {
                    self.drain_uncertain_or_error = true;
                }
            }

            self.persist_quarantine_if_needed(retained_count);

            if retained_count == 0 {
                self.locally_settled = true;
                return;
            }

            if fresh_report_complete {
                self.locally_settled = true;
                return;
            }

            thread::sleep(Duration::from_millis(100));
        }
    }
}

impl<'borrow, 'root> Drop for NativeRuntimeOwner<'borrow, 'root> {
    fn drop(&mut self) {
        self.finish();
    }
}

pub fn run_native(
    project: &std::path::Path,
    sealed: &str,
    policy: &crate::sealed::Policy,
    inputs: crate::model_cli_input::Inputs,
    state: &std::path::Path,
    native_profile_text: &str,
) -> Result<Outcome, &'static str> {
    #[cfg(target_os = "macos")]
    let scope = crate::worker_tools::NativeProfile::parse(native_profile_text)
        .map_err(|_| INVALID_INPUT)?.guest_scope()?;
    let result = run_native_inner(project, sealed, policy, inputs, state, native_profile_text);
    #[cfg(target_os = "macos")]
    if scope.map(|scope| scope.finish()).transpose().is_err() {
        return match result {
            Ok(mut outcome) => {
                outcome.outcome.error = Some(crate::guest_transport::CLEANUP_FAILED.to_string());
                Ok(outcome)
            }
            Err(_) => Err(crate::guest_transport::CLEANUP_FAILED),
        };
    }
    result
}

fn run_native_inner(
    project: &std::path::Path,
    sealed: &str,
    policy: &crate::sealed::Policy,
    inputs: crate::model_cli_input::Inputs,
    state: &std::path::Path,
    native_profile_text: &str,
) -> Result<Outcome, &'static str> {
    const NATIVE_JOURNAL_FAILED: &str = "NATIVE_JOURNAL_FAILED";
    const NATIVE_SESSION_QUARANTINED: &str = "NATIVE_SESSION_QUARANTINED";

    // 1. Pure admissions before credentials/state/network:
    // envelope::validate
    let validated = crate::envelope::validate(project, sealed, policy).map_err(|_| INVALID_INPUT)?;

    // model_request::validate preserving CONTEXT_LIMIT
    let request = crate::model_request::validate(&inputs.request, &validated.draft.budgets, &policy.budgets)
        .map_err(|e| {
            if e == crate::model_loop::CONTEXT_LIMIT {
                crate::model_loop::CONTEXT_LIMIT
            } else {
                INVALID_INPUT
            }
        })?;

    // NativeProfile::parse. Invalid profile fails even on a precancel request.
    let profile = crate::worker_tools::NativeProfile::parse(native_profile_text).map_err(|_| INVALID_INPUT)?;

    // Then precancel returns original CANCELLED outcome/tools0/terminaltrue with NO Root/state/credential/network/process effects.
    if request.cancelled {
        return Ok(Outcome {
            outcome: crate::model_loop::Outcome {
                messages: crate::json::JsonValue::Null,
                turns: Vec::new(),
                error: Some(CANCELLED.to_string()),
            },
            tools_used: 0,
            terminal: true,
        });
    }

    profile.validate_checks(&validated.draft, &validated.policy)?;

    // Pin and verify profile host_stage and journal roots;
    let shared_root = Root::open(profile.host_stage()).map_err(|_| INVALID_INPUT)?;
    shared_root.verify_visible_root().map_err(|_| INVALID_INPUT)?;

    let journal_root = Root::open(profile.journal()).map_err(|_| INVALID_INPUT)?;
    journal_root.verify_visible_root().map_err(|_| INVALID_INPUT)?;

    // refuse any native-quarantine.json or failed marker read before Client::open/private state.
    // Exact marker read admission: only Ok(None) admits. Ok(Some(_)) OR Err(_) must immediately return INVALID_INPUT before Client::open and state creation.
    // A nonempty oversized/unreadable/linked marker is NEVER absence. Check native-quarantine.json in the journal, no invented filename named failed. No partial pattern that ignores read errors.
    match journal_root.read("native-quarantine.json", 64 * 1024) {
        Ok(None) => {}
        _ => return Err(INVALID_INPUT),
    }

    // Client::open remains the sole credential reader.

        let ui_adapters = ui_runtime_load_and_attach()?;

    let client = Client::open(inputs.config).map_err(|_| INVALID_INPUT)?;

    // Original project Root and private_state::create, Prepared::open.
    let project_root = Root::open(project).map_err(|_| INVALID_INPUT)?;
    let session_private = private_state::create(&project_root, state).map_err(|_| INVALID_INPUT)?;

    let prepared_path = state.join("prepared");
    let session_path = state.join("session");

    let startup_phase = Instant::now();
    let prepared = Prepared::open(project, sealed, policy, &prepared_path).map_err(|_| INVALID_INPUT)?;
    prepared.verify().map_err(|_| INVALID_INPUT)?;
    eprintln!("sky prepare_total_ms {}", startup_phase.elapsed().as_millis());

    // Pin native source Root from actual Prepared.workspace(), never input project.
    let source_root = Root::open(prepared.workspace()).map_err(|_| INVALID_INPUT)?;
    source_root.verify_visible_root().map_err(|_| INVALID_INPUT)?;

    // All roots distinct. Check dev & inode pairs across source, shared, journal.
    if (source_root.dev == shared_root.dev && source_root.inode == shared_root.inode)
        || (source_root.dev == journal_root.dev && source_root.inode == journal_root.inode)
        || (shared_root.dev == journal_root.dev && shared_root.inode == journal_root.inode)
    {
        return Err(INVALID_INPUT);
    }

    // Store all source/shared/journal Root values in outer stack frame for entire command lifetime,
    // original supervisor outside the owner; capacity/home from validated profile.
    let mut supervisor = crate::oci_probe::NativeCommandSupervisor::open(
        &source_root,
        &shared_root,
        &journal_root,
        profile.home(),
        profile.capacity(),
    ).map_err(|_| INVALID_INPUT)?;

    // NativeRuntimeOwner::new stores borrowed original supervisor + journal + actual validated digest + 64lowerhex state identity hash derived from pinned state/root identity, no key.
    let state_seed = format!(
        "{}:{}:{}:{}:{}:{}",
        session_private.dev,
        session_private.inode,
        source_root.dev,
        source_root.inode,
        journal_root.dev,
        journal_root.inode
    );
    let state_identity = crate::sha256::hex(state_seed.as_bytes());

    let (inner_res, journal_failed, drain_uncertain) = {
        let mut owner = NativeRuntimeOwner::new(
            &mut supervisor,
            &journal_root,
            &validated.digest,
            &state_identity,
        ).map_err(|_| INVALID_INPUT)?;

        // MANDATORY nesting: construct the accepted NativeRuntimeOwner BEFORE entering inner Tools/model closure/scope.
        // Tools::open_native borrows owner.supervisor, it does not own/move/rebuild it.
        // The inner scope MUST be an actual immediately invoked closure returning Result.
        let inner = (|| -> Result<(model_loop::Outcome, u64, bool), &'static str> {
            let tools_phase = Instant::now();
            let mut tools = Tools::open_native(
                prepared,
                &session_path,
                owner.supervisor,
                profile,
            ).map_err(|_| INVALID_INPUT)?;
            eprintln!("sky tools_open_ms {}", tools_phase.elapsed().as_millis());

            // Cancel file matches default: exclusive0600 initial0, exact pinned dev/inode, same15ms watcher, invalid/replaced file sets AtomicBool, CancelObserverGuard stops/joins.
            let cancel_initial = session_private
                .create("cancel", &[b'0'], 0o600)
                .map_err(|_| INVALID_INPUT)?;

            let pinned_dev = cancel_initial.dev;
            let pinned_inode = cancel_initial.inode;

            let cancelled_flag = Arc::new(AtomicBool::new(false));
            let done_flag = Arc::new(AtomicBool::new(false));

            let watcher_cancel = Arc::clone(&cancelled_flag);
            let watcher_done = Arc::clone(&done_flag);
            let watcher_root = session_private;

            let join_handle = thread::Builder::new()
                .spawn(move || {
                    while !watcher_done.load(Ordering::Acquire) {
                        thread::sleep(Duration::from_millis(15));
                        if watcher_done.load(Ordering::Acquire) {
                            break;
                        }
                        match watcher_root.read("cancel", 2) {
                            Ok(Some(snap)) => {
                                if snap.dev != pinned_dev
                                    || snap.inode != pinned_inode
                                    || snap.mode & 0o777 != 0o600
                                    || snap.bytes.len() != 1
                                {
                                    watcher_cancel.store(true, Ordering::Release);
                                    break;
                                }
                                if snap.bytes[0] == b'1' {
                                    watcher_cancel.store(true, Ordering::Release);
                                    break;
                                } else if snap.bytes[0] != b'0' {
                                    watcher_cancel.store(true, Ordering::Release);
                                    break;
                                }
                            }
                            _ => {
                                watcher_cancel.store(true, Ordering::Release);
                                break;
                            }
                        }
                    }
                })
                .map_err(|_| INVALID_INPUT)?;

            let _guard = CancelObserverGuard {
                done: done_flag,
                handle: Some(join_handle),
            };

            let requested_deadline = crate::model_client::Deadline::after_millis(request.timeout_ms)
                .ok_or(INVALID_INPUT)?;
            let deadline = requested_deadline.min(tools.deadline());

            // model_loop::run exactly once
        ui_runtime_install_adapters(&mut tools, ui_adapters)?;


            let outcome = model_loop::run_with_feedback(
                &client,
                request.messages,
                &mut tools,
                request.limits,
                deadline,
                &cancelled_flag,
                request.parent_feedback.then_some(state),
            );

            let tools_used = tools.used();
            let terminal = tools.is_terminal();

            Ok((outcome, tools_used, terminal))
        })();

        // After inner scope ends always finish accepted owner.
        owner.finish();

        (inner, owner.journal_failed, owner.drain_uncertain_or_error)
    };

    // Snapshot supervisor.is_quarantined after owner borrow ends.
    let quarantined = supervisor.is_quarantined();

    let has_failure = journal_failed || drain_uncertain || quarantined;

    match inner_res {
        Ok((mut outcome, tools_used, terminal)) => {
            if has_failure {
                let outcome_terminal = true;
                if outcome.error.is_none() {
                    if journal_failed {
                        outcome.error = Some(NATIVE_JOURNAL_FAILED.to_string());
                    } else {
                        outcome.error = Some(NATIVE_SESSION_QUARANTINED.to_string());
                    }
                }
                Ok(Outcome {
                    outcome,
                    tools_used,
                    terminal: outcome_terminal,
                })
            } else {
                Ok(Outcome {
                    outcome,
                    tools_used,
                    terminal,
                })
            }
        }
        Err(err) => {
            if journal_failed {
                Err(NATIVE_JOURNAL_FAILED)
            } else if drain_uncertain || quarantined {
                Err(NATIVE_SESSION_QUARANTINED)
            } else {
                Err(err)
            }
        }
    }
}

pub(crate) fn run_protected_check_native(
    prepared: &Prepared,
    context: &crate::oci_roles::Context<'_>,
    shared_path: &Path,
    journal_path: &Path,
    home: &Path,
    capacity: usize,
    seccomp_digest: &str,
    cancel: &AtomicBool,
) -> Result<crate::checks::CheckReceipt, String> {
    const NATIVE_JOURNAL_FAILED: &str = "NATIVE_JOURNAL_FAILED";
    const NATIVE_SESSION_QUARANTINED: &str = "NATIVE_SESSION_QUARANTINED";

    if !prepared.is_ready() {
        return Err("workspace is not ready".to_string());
    }
    prepared.verify()?;

    let authority = prepared.authority();
    if !authority.draft.checks.iter().any(|c| c == context.check_id) {
        return Err(crate::checks::CHECK_DENIED.to_string());
    }
    let matching_rows: Vec<&crate::sealed::PolicyRow> =
        prepared.policy().checks.iter().filter(|r| r.id == context.check_id).collect();
    if matching_rows.len() != 1 {
        return Err(crate::checks::CHECK_DENIED.to_string());
    }
    let row = matching_rows[0];
    if context.contract_digest != authority.digest {
        return Err(crate::checks::UNSUPPORTED_CHECK_CAPABILITY.to_string());
    }
    let current_rev = crate::checks::workspace_revision(prepared)?;
    if context.revision != current_rev {
        return Err(crate::checks::UNSUPPORTED_CHECK_CAPABILITY.to_string());
    }
    if context.timeout_seconds != row.timeout {
        return Err(crate::checks::UNSUPPORTED_CHECK_CAPABILITY.to_string());
    }

    if cancel.load(Ordering::Relaxed) {
        return Err(CANCELLED.to_string());
    }

    let shared_root = Root::open(shared_path).map_err(|e| e.to_string())?;
    shared_root.verify_visible_root().map_err(|e| e.to_string())?;

    let journal_root = Root::open(journal_path).map_err(|e| e.to_string())?;
    journal_root.verify_visible_root().map_err(|e| e.to_string())?;

    match journal_root.read("native-quarantine.json", 65536) {
        Ok(None) => {}
        _ => return Err("journal quarantine marker check failed".to_string()),
    }

    let source_root = Root::open(prepared.workspace()).map_err(|e| e.to_string())?;
    source_root.verify_visible_root().map_err(|e| e.to_string())?;

    let mut supervisor = crate::oci_probe::NativeCommandSupervisor::open(
        &source_root,
        &shared_root,
        &journal_root,
        home,
        capacity,
    ).map_err(|e| e.to_string())?;

    let state_seed = format!(
        "{}:{}:{}:{}:{}",
        source_root.dev,
        source_root.inode,
        journal_root.dev,
        journal_root.inode,
        context.nonce
    );
    let state_identity = crate::sha256::hex(state_seed.as_bytes());

    let (inner_res, journal_failed, drain_uncertain) = {
        let mut owner = NativeRuntimeOwner::new(
            &mut supervisor,
            &journal_root,
            &authority.digest,
            &state_identity,
        ).map_err(|e| e.to_string())?;

        let inner = (|| -> Result<crate::checks::CheckReceipt, String> {
            crate::checks::run_check_native(
                prepared,
                context.check_id,
                &mut *owner.supervisor,
                context,
                seccomp_digest,
                cancel,
            )
        })();

        owner.finish();

        (inner, owner.journal_failed, owner.drain_uncertain_or_error)
    };

    let quarantined = supervisor.is_quarantined();

    match inner_res {
        Ok(receipt) => {
            if journal_failed {
                Err(NATIVE_JOURNAL_FAILED.to_string())
            } else if drain_uncertain || quarantined {
                Err(NATIVE_SESSION_QUARANTINED.to_string())
            } else {
                Ok(receipt)
            }
        }
        Err(err) => {
            Err(err)
        }
    }
}


pub(crate) struct NativePreparedOutcome {
    pub(crate) runtime: Outcome,
    pub(crate) prepared: Option<Prepared>,
    pub(crate) delivery_profile: Option<String>,
}

pub(crate) fn run_native_prepared(
    project: &std::path::Path,
    sealed: &str,
    policy: &crate::sealed::Policy,
    inputs: crate::model_cli_input::Inputs,
    state: &std::path::Path,
    native_profile_text: &str,
) -> Result<NativePreparedOutcome, &'static str> {
    const NATIVE_JOURNAL_FAILED: &str = "NATIVE_JOURNAL_FAILED";
    const NATIVE_SESSION_QUARANTINED: &str = "NATIVE_SESSION_QUARANTINED";

    let validated = crate::envelope::validate(project, sealed, policy).map_err(|_| INVALID_INPUT)?;

    let request = crate::model_request::validate(&inputs.request, &validated.draft.budgets, &policy.budgets)
        .map_err(|e| {
            if e == crate::model_loop::CONTEXT_LIMIT {
                crate::model_loop::CONTEXT_LIMIT
            } else {
                INVALID_INPUT
            }
        })?;

    let profile = crate::worker_tools::NativeProfile::parse(native_profile_text).map_err(|_| INVALID_INPUT)?;

    if request.cancelled {
        return Ok(NativePreparedOutcome {
            runtime: Outcome {
                outcome: crate::model_loop::Outcome {
                    messages: crate::json::JsonValue::Null,
                    turns: Vec::new(),
                    error: Some(CANCELLED.to_string()),
                },
                tools_used: 0,
                terminal: true,
            },
            prepared: None,
            delivery_profile: None,
        });
    }

    profile.validate_checks(&validated.draft, &validated.policy)?;

    let shared_root = Root::open(profile.host_stage()).map_err(|_| INVALID_INPUT)?;
    shared_root.verify_visible_root().map_err(|_| INVALID_INPUT)?;

    let journal_root = Root::open(profile.journal()).map_err(|_| INVALID_INPUT)?;
    journal_root.verify_visible_root().map_err(|_| INVALID_INPUT)?;

    match journal_root.read("native-quarantine.json", 64 * 1024) {
        Ok(None) => {}
        _ => return Err(INVALID_INPUT),
    }


        let ui_adapters = ui_runtime_load_and_attach()?;

    let client = Client::open(inputs.config).map_err(|_| INVALID_INPUT)?;

    let project_root = Root::open(project).map_err(|_| INVALID_INPUT)?;
    let session_private = private_state::create(&project_root, state).map_err(|_| INVALID_INPUT)?;

    let prepared_path = state.join("prepared");
    let session_path = state.join("session");

    let prepared = Prepared::open(project, sealed, policy, &prepared_path).map_err(|_| INVALID_INPUT)?;
    prepared.verify().map_err(|_| INVALID_INPUT)?;

    let source_root = Root::open(prepared.workspace()).map_err(|_| INVALID_INPUT)?;
    source_root.verify_visible_root().map_err(|_| INVALID_INPUT)?;

    if (source_root.dev == shared_root.dev && source_root.inode == shared_root.inode)
        || (source_root.dev == journal_root.dev && source_root.inode == journal_root.inode)
        || (shared_root.dev == journal_root.dev && shared_root.inode == journal_root.inode)
    {
        return Err(INVALID_INPUT);
    }

    let mut supervisor = crate::oci_probe::NativeCommandSupervisor::open(
        &source_root,
        &shared_root,
        &journal_root,
        profile.home(),
        profile.capacity(),
    ).map_err(|_| INVALID_INPUT)?;

    let state_seed = format!(
        "{}:{}:{}:{}:{}:{}",
        session_private.dev,
        session_private.inode,
        source_root.dev,
        source_root.inode,
        journal_root.dev,
        journal_root.inode
    );
    let state_identity = crate::sha256::hex(state_seed.as_bytes());

    let (inner_res, journal_failed, drain_uncertain) = {
        let mut owner = NativeRuntimeOwner::new(
            &mut supervisor,
            &journal_root,
            &validated.digest,
            &state_identity,
        ).map_err(|_| INVALID_INPUT)?;

        let inner = (|| -> Result<(model_loop::Outcome, u64, bool, Option<Prepared>), &'static str> {
            let mut tools = Tools::open_native(
                prepared,
                &session_path,
                owner.supervisor,
                profile,
            ).map_err(|_| INVALID_INPUT)?;

            let cancel_initial = session_private
                .create("cancel", &[b'0'], 0o600)
                .map_err(|_| INVALID_INPUT)?;

            let pinned_dev = cancel_initial.dev;
            let pinned_inode = cancel_initial.inode;

            let cancelled_flag = Arc::new(AtomicBool::new(false));
            let done_flag = Arc::new(AtomicBool::new(false));

            let watcher_cancel = Arc::clone(&cancelled_flag);
            let watcher_done = Arc::clone(&done_flag);
            let watcher_root = session_private;

            let join_handle = thread::Builder::new()
                .spawn(move || {
                    while !watcher_done.load(Ordering::Acquire) {
                        thread::sleep(Duration::from_millis(15));
                        if watcher_done.load(Ordering::Acquire) {
                            break;
                        }
                        match watcher_root.read("cancel", 2) {
                            Ok(Some(snap)) => {
                                if snap.dev != pinned_dev
                                    || snap.inode != pinned_inode
                                    || snap.mode & 0o777 != 0o600
                                    || snap.bytes.len() != 1
                                {
                                    watcher_cancel.store(true, Ordering::Release);
                                    break;
                                }
                                if snap.bytes[0] == b'1' {
                                    watcher_cancel.store(true, Ordering::Release);
                                    break;
                                }
                                if snap.bytes[0] != b'0' {
                                    watcher_cancel.store(true, Ordering::Release);
                                    break;
                                }
                            }
                            _ => {
                                watcher_cancel.store(true, Ordering::Release);
                                break;
                            }
                        }
                    }
                })
                .map_err(|_| INVALID_INPUT)?;

            let _guard = CancelObserverGuard {
                done: done_flag,
                handle: Some(join_handle),
            };

            let requested_deadline = crate::model_client::Deadline::after_millis(request.timeout_ms)
                .ok_or(INVALID_INPUT)?;
            let deadline = requested_deadline.min(tools.deadline());

        ui_runtime_install_adapters(&mut tools, ui_adapters)?;


            let outcome = model_loop::run_with_feedback(
                &client,
                request.messages,
                &mut tools,
                request.limits,
                deadline,
                &cancelled_flag,
                request.parent_feedback.then_some(state),
            );

            let tools_used = tools.used();
            let terminal = tools.is_terminal();

            let maybe_prepared = if outcome.error.is_none()
                && !terminal
                && !cancelled_flag.load(Ordering::Relaxed)
                && Instant::now() < deadline
            {
                Some(tools.into_prepared().map_err(|_| INVALID_INPUT)?)
            } else {
                None
            };

            Ok((outcome, tools_used, terminal, maybe_prepared))
        })();

        owner.finish();

        (inner, owner.journal_failed, owner.drain_uncertain_or_error)
    };

    let quarantined = supervisor.is_quarantined();
    let has_failure = journal_failed || drain_uncertain || quarantined;

    match inner_res {
        Ok((mut outcome, tools_used, terminal, maybe_prepared)) => {
            if has_failure {
                let outcome_terminal = true;
                if outcome.error.is_none() {
                    if journal_failed {
                        outcome.error = Some(NATIVE_JOURNAL_FAILED.to_string());
                    } else {
                        outcome.error = Some(NATIVE_SESSION_QUARANTINED.to_string());
                    }
                }
                Ok(NativePreparedOutcome {
                    runtime: Outcome {
                        outcome,
                        tools_used,
                        terminal: outcome_terminal,
                    },
                    prepared: None,
                    delivery_profile: None,
                })
            } else {
                match maybe_prepared {
                    Some(prep) => {
                        prep.verify().map_err(|_| INVALID_INPUT)?;
                        let delivery_profile = crate::worker_tools::NativeProfile::artifact_phase_text(
                            native_profile_text,
                            &validated.digest,
                            &state_identity,
                        ).map_err(|_| INVALID_INPUT)?;
                        Ok(NativePreparedOutcome {
                            runtime: Outcome {
                                outcome,
                                tools_used,
                                terminal,
                            },
                            prepared: Some(prep),
                            delivery_profile: Some(delivery_profile),
                        })
                    }
                    None => {
                        Ok(NativePreparedOutcome {
                            runtime: Outcome {
                                outcome,
                                tools_used,
                                terminal,
                            },
                            prepared: None,
                            delivery_profile: None,
                        })
                    }
                }
            }
        }
        Err(err) => {
            if journal_failed {
                Err(NATIVE_JOURNAL_FAILED)
            } else if drain_uncertain || quarantined {
                Err(NATIVE_SESSION_QUARANTINED)
            } else {
                Err(err)
            }
        }
    }
}

pub struct NativeDeliveryOutcome {
    pub runtime: Outcome,
    pub delivery: Option<crate::json::JsonValue>,
    pub delivery_error: Option<String>,
}

pub fn run_native_delivery(
    project: &std::path::Path,
    sealed: &str,
    policy: &crate::sealed::Policy,
    inputs: crate::model_cli_input::Inputs,
    state: &std::path::Path,
    native_profile_text: &str,
) -> Result<NativeDeliveryOutcome, &'static str> {
    #[cfg(target_os = "macos")]
    let scope = crate::worker_tools::NativeProfile::parse(native_profile_text)
        .map_err(|_| INVALID_INPUT)?.guest_scope()?;
    let result = run_native_delivery_inner(project, sealed, policy, inputs, state, native_profile_text);
    #[cfg(target_os = "macos")]
    if scope.map(|scope| scope.finish()).transpose().is_err() {
        return match result {
            Ok(mut outcome) => {
                // An applied patch remains recorded even when transport cleanup is uncertain.
                outcome.delivery_error = Some(crate::guest_transport::CLEANUP_FAILED.to_string());
                Ok(outcome)
            }
            Err(_) => Err(crate::guest_transport::CLEANUP_FAILED),
        };
    }
    result
}

fn run_native_delivery_inner(
    project: &std::path::Path,
    sealed: &str,
    policy: &crate::sealed::Policy,
    inputs: crate::model_cli_input::Inputs,
    state: &std::path::Path,
    native_profile_text: &str,
) -> Result<NativeDeliveryOutcome, &'static str> {
    const NATIVE_JOURNAL_FAILED: &str = "NATIVE_JOURNAL_FAILED";
    const NATIVE_SESSION_QUARANTINED: &str = "NATIVE_SESSION_QUARANTINED";
    const NATIVE_DELIVERY_NOT_ELIGIBLE: &str = "NATIVE_DELIVERY_NOT_ELIGIBLE";
    const NATIVE_DELIVERY_CANCELLED: &str = "NATIVE_DELIVERY_CANCELLED";
    const NATIVE_DELIVERY_DEADLINE_EXCEEDED: &str = "NATIVE_DELIVERY_DEADLINE_EXCEEDED";
    const NATIVE_DELIVERY_PROFILE_FAILED: &str = "NATIVE_DELIVERY_PROFILE_FAILED";
    const NATIVE_DELIVERY_EXECUTOR_FAILED: &str = "NATIVE_DELIVERY_EXECUTOR_FAILED";
    const NATIVE_DELIVERY_PACKAGE_FAILED: &str = "NATIVE_DELIVERY_PACKAGE_FAILED";
    const NATIVE_DELIVERY_REVIEW_FAILED: &str = "NATIVE_DELIVERY_REVIEW_FAILED";
    const NATIVE_DELIVERY_APPROVAL_FAILED: &str = "NATIVE_DELIVERY_APPROVAL_FAILED";
    const NATIVE_DELIVERY_APPLY_FAILED: &str = "NATIVE_DELIVERY_APPLY_FAILED";

    let validated = crate::envelope::validate(project, sealed, policy).map_err(|_| INVALID_INPUT)?;

    let request = crate::model_request::validate(&inputs.request, &validated.draft.budgets, &policy.budgets)
        .map_err(|e| {
            if e == crate::model_loop::CONTEXT_LIMIT {
                crate::model_loop::CONTEXT_LIMIT
            } else {
                INVALID_INPUT
            }
        })?;

    let profile = crate::worker_tools::NativeProfile::parse(native_profile_text).map_err(|_| INVALID_INPUT)?;

    if request.cancelled {
        return Ok(NativeDeliveryOutcome {
            runtime: Outcome {
                outcome: crate::model_loop::Outcome {
                    messages: crate::json::JsonValue::Null,
                    turns: Vec::new(),
                    error: Some(CANCELLED.to_string()),
                },
                tools_used: 0,
                terminal: true,
            },
            delivery: None,
            delivery_error: Some(NATIVE_DELIVERY_NOT_ELIGIBLE.to_string()),
        });
    }

    profile.validate_checks(&validated.draft, &validated.policy)?;

    let shared_root = Root::open(profile.host_stage()).map_err(|_| INVALID_INPUT)?;
    shared_root.verify_visible_root().map_err(|_| INVALID_INPUT)?;

    let journal_root = Root::open(profile.journal()).map_err(|_| INVALID_INPUT)?;
    journal_root.verify_visible_root().map_err(|_| INVALID_INPUT)?;

    match journal_root.read("native-quarantine.json", 64 * 1024) {
        Ok(None) => {}
        _ => return Err(INVALID_INPUT),
    }


        let ui_adapters = ui_runtime_load_and_attach()?;

    let client = Client::open(inputs.config).map_err(|_| INVALID_INPUT)?;

    let project_root = Root::open(project).map_err(|_| INVALID_INPUT)?;
    let session_private = private_state::create(&project_root, state).map_err(|_| INVALID_INPUT)?;

    let prepared_path = state.join("prepared");
    let session_path = state.join("session");

    let prepared = Prepared::open(project, sealed, policy, &prepared_path).map_err(|_| INVALID_INPUT)?;
    prepared.verify().map_err(|_| INVALID_INPUT)?;

    let source_root = Root::open(prepared.workspace()).map_err(|_| INVALID_INPUT)?;
    source_root.verify_visible_root().map_err(|_| INVALID_INPUT)?;

    if (source_root.dev == shared_root.dev && source_root.inode == shared_root.inode)
        || (source_root.dev == journal_root.dev && source_root.inode == journal_root.inode)
        || (shared_root.dev == journal_root.dev && shared_root.inode == journal_root.inode)
    {
        return Err(INVALID_INPUT);
    }

    let mut supervisor = crate::oci_probe::NativeCommandSupervisor::open(
        &source_root,
        &shared_root,
        &journal_root,
        profile.home(),
        profile.capacity(),
    ).map_err(|_| INVALID_INPUT)?;

    let state_seed = format!(
        "{}:{}:{}:{}:{}:{}",
        session_private.dev,
        session_private.inode,
        source_root.dev,
        source_root.inode,
        journal_root.dev,
        journal_root.inode
    );
    let state_identity = crate::sha256::hex(state_seed.as_bytes());

    let (inner_res, journal_failed, drain_uncertain) = {
        let mut owner = NativeRuntimeOwner::new(
            &mut supervisor,
            &journal_root,
            &validated.digest,
            &state_identity,
        ).map_err(|_| INVALID_INPUT)?;

        let inner = (|| -> Result<
            (
                model_loop::Outcome,
                u64,
                bool,
                Option<(Prepared, CancelObserverGuard, Arc<AtomicBool>, crate::model_client::Deadline,
                    Option<crate::worker_tools::VerifiedNativeSnapshot>)>,
            ),
            &'static str,
        > {
            let mut tools = Tools::open_native(
                prepared,
                &session_path,
                owner.supervisor,
                profile,
            ).map_err(|_| INVALID_INPUT)?;

            let cancel_initial = session_private
                .create("cancel", &[b'0'], 0o600)
                .map_err(|_| INVALID_INPUT)?;

            let pinned_dev = cancel_initial.dev;
            let pinned_inode = cancel_initial.inode;

            let cancelled_flag = Arc::new(AtomicBool::new(false));
            let done_flag = Arc::new(AtomicBool::new(false));

            let requested_deadline = crate::model_client::Deadline::after_millis(request.timeout_ms)
                .ok_or(INVALID_INPUT)?;
            let deadline = requested_deadline.min(tools.deadline());

            let watcher_cancel = Arc::clone(&cancelled_flag);
            let watcher_done = Arc::clone(&done_flag);
            let watcher_root = session_private;

            let join_handle = thread::Builder::new()
                .spawn(move || {
                    while !watcher_done.load(Ordering::Acquire) {
                        thread::sleep(Duration::from_millis(15));
                        if watcher_done.load(Ordering::Acquire) {
                            break;
                        }
                                if Instant::now() >= deadline {
                            watcher_cancel.store(true, Ordering::Release);
                            break;
                        }
                match watcher_root.read("cancel", 2) {
                            Ok(Some(snap)) => {
                                if snap.dev != pinned_dev
                                    || snap.inode != pinned_inode
                                    || snap.mode & 0o777 != 0o600
                                    || snap.bytes.len() != 1
                                {
                                    watcher_cancel.store(true, Ordering::Release);
                                    break;
                                }
                                if snap.bytes[0] == b'1' {
                                    watcher_cancel.store(true, Ordering::Release);
                                    break;
                                }
                                if snap.bytes[0] != b'0' {
                                    watcher_cancel.store(true, Ordering::Release);
                                    break;
                                }
                            }
                            _ => {
                                watcher_cancel.store(true, Ordering::Release);
                                break;
                            }
                        }
                    }
                })
                .map_err(|_| INVALID_INPUT)?;

            let guard = CancelObserverGuard {
                done: done_flag,
                handle: Some(join_handle),
            };


        ui_runtime_install_adapters(&mut tools, ui_adapters)?;


            let outcome = model_loop::run_with_feedback(
                &client,
                request.messages,
                &mut tools,
                request.limits,
                deadline,
                &cancelled_flag,
                request.parent_feedback.then_some(state),
            );

            let tools_used = tools.used();
            let terminal = tools.is_terminal();

            let delivery_bundle = if outcome.error.is_none()
                && !terminal
                && !cancelled_flag.load(Ordering::Relaxed)
                && Instant::now() < deadline
            {
                let (prep, verified) = tools.into_native_delivery().map_err(|_| INVALID_INPUT)?;
                Some((prep, guard, cancelled_flag, deadline, verified))
            } else {
                None
            };

            Ok((outcome, tools_used, terminal, delivery_bundle))
        })();

        owner.finish();

        (inner, owner.journal_failed, owner.drain_uncertain_or_error)
    };

    let quarantined = supervisor.is_quarantined();
    let has_failure = journal_failed || drain_uncertain || quarantined;

    match inner_res {
        Ok((mut outcome, tools_used, terminal, delivery_bundle)) => {
            if has_failure {
                let outcome_terminal = true;
                if outcome.error.is_none() {
                    if journal_failed {
                        outcome.error = Some(NATIVE_JOURNAL_FAILED.to_string());
                    } else {
                        outcome.error = Some(NATIVE_SESSION_QUARANTINED.to_string());
                    }
                }
                Ok(NativeDeliveryOutcome {
                    runtime: Outcome {
                        outcome,
                        tools_used,
                        terminal: outcome_terminal,
                    },
                    delivery: None,
                    delivery_error: Some(NATIVE_DELIVERY_NOT_ELIGIBLE.to_string()),
                })
            } else {
                match delivery_bundle {
                    Some((mut prep, _guard, cancel_flag, deadline, verified)) => {
                        prep.verify().map_err(|_| INVALID_INPUT)?;

                        if cancel_flag.load(Ordering::Acquire) {
                            return Ok(NativeDeliveryOutcome {
                                runtime: Outcome {
                                    outcome,
                                    tools_used,
                                    terminal,
                                },
                                delivery: None,
                                delivery_error: Some(NATIVE_DELIVERY_CANCELLED.to_string()),
                            });
                        }
                        if Instant::now() >= deadline {
                            return Ok(NativeDeliveryOutcome {
                                runtime: Outcome {
                                    outcome,
                                    tools_used,
                                    terminal,
                                },
                                delivery: None,
                                delivery_error: Some(NATIVE_DELIVERY_DEADLINE_EXCEEDED.to_string()),
                            });
                        }

                        let artifact_prof_text = match crate::worker_tools::NativeProfile::artifact_phase_text(
                            native_profile_text,
                            &validated.digest,
                            &state_identity,
                        ) {
                            Ok(t) => t,
                            Err(_) => {
                                return Ok(NativeDeliveryOutcome {
                                    runtime: Outcome {
                                        outcome,
                                        tools_used,
                                        terminal,
                                    },
                                    delivery: None,
                                    delivery_error: Some(NATIVE_DELIVERY_PROFILE_FAILED.to_string()),
                                });
                            }
                        };

                        let mut executor = match crate::worker_tools::ProtectedNativeChecks::open(
                            &prep,
                            &artifact_prof_text,
                        ) {
                            Ok(e) => e,
                            Err(_) => {
                                return Ok(NativeDeliveryOutcome {
                                    runtime: Outcome {
                                        outcome,
                                        tools_used,
                                        terminal,
                                    },
                                    delivery: None,
                                    delivery_error: Some(NATIVE_DELIVERY_EXECUTOR_FAILED.to_string()),
                                });
                            }
                        };

                        if cancel_flag.load(Ordering::Acquire) {
                            return Ok(NativeDeliveryOutcome {
                                runtime: Outcome {
                                    outcome,
                                    tools_used,
                                    terminal,
                                },
                                delivery: None,
                                delivery_error: Some(NATIVE_DELIVERY_CANCELLED.to_string()),
                            });
                        }
                        if Instant::now() >= deadline {
                            return Ok(NativeDeliveryOutcome {
                                runtime: Outcome {
                                    outcome,
                                    tools_used,
                                    terminal,
                                },
                                delivery: None,
                                delivery_error: Some(NATIVE_DELIVERY_DEADLINE_EXCEEDED.to_string()),
                            });
                        }

                        let package = match crate::artifacts::Package::capture_native(
                            &prep,
                            &cancel_flag,
                        ) {
                            Ok(pkg) => pkg,
                            Err(_) => {
                                return Ok(NativeDeliveryOutcome {
                                    runtime: Outcome {
                                        outcome,
                                        tools_used,
                                        terminal,
                                    },
                                    delivery: None,
                                    delivery_error: Some(NATIVE_DELIVERY_PACKAGE_FAILED.to_string()),
                                });
                            }
                        };

                        if cancel_flag.load(Ordering::Acquire) {
                            return Ok(NativeDeliveryOutcome {
                                runtime: Outcome {
                                    outcome,
                                    tools_used,
                                    terminal,
                                },
                                delivery: None,
                                delivery_error: Some(NATIVE_DELIVERY_CANCELLED.to_string()),
                            });
                        }
                        if Instant::now() >= deadline {
                            return Ok(NativeDeliveryOutcome {
                                runtime: Outcome {
                                    outcome,
                                    tools_used,
                                    terminal,
                                },
                                delivery: None,
                                delivery_error: Some(NATIVE_DELIVERY_DEADLINE_EXCEEDED.to_string()),
                            });
                        }

                        let review_dir = state.join("native-review");
                        let review = match crate::independent_review::Review::run_native_with_snapshot(
                            &prep,
                            &package,
                            &review_dir,
                            &mut executor,
                            &cancel_flag,
                            verified,
                        ) {
                            Ok(rev) => rev,
                            Err(_) => {
                                return Ok(NativeDeliveryOutcome {
                                    runtime: Outcome {
                                        outcome,
                                        tools_used,
                                        terminal,
                                    },
                                    delivery: None,
                                    delivery_error: Some(NATIVE_DELIVERY_REVIEW_FAILED.to_string()),
                                });
                            }
                        };

                        if cancel_flag.load(Ordering::Acquire) {
                            return Ok(NativeDeliveryOutcome {
                                runtime: Outcome {
                                    outcome,
                                    tools_used,
                                    terminal,
                                },
                                delivery: None,
                                delivery_error: Some(NATIVE_DELIVERY_CANCELLED.to_string()),
                            });
                        }
                        if Instant::now() >= deadline {
                            return Ok(NativeDeliveryOutcome {
                                runtime: Outcome {
                                    outcome,
                                    tools_used,
                                    terminal,
                                },
                                delivery: None,
                                delivery_error: Some(NATIVE_DELIVERY_DEADLINE_EXCEEDED.to_string()),
                            });
                        }

                        let mut approval = match crate::approval::Approval::issue(
                            &prep,
                            &package,
                            &review,
                            package.digest(),
                            review.digest(),
                        ) {
                            Ok(app) => app,
                            Err(_) => {
                                return Ok(NativeDeliveryOutcome {
                                    runtime: Outcome {
                                        outcome,
                                        tools_used,
                                        terminal,
                                    },
                                    delivery: None,
                                    delivery_error: Some(NATIVE_DELIVERY_APPROVAL_FAILED.to_string()),
                                });
                            }
                        };

                        if cancel_flag.load(Ordering::Acquire) {
                            return Ok(NativeDeliveryOutcome {
                                runtime: Outcome {
                                    outcome,
                                    tools_used,
                                    terminal,
                                },
                                delivery: None,
                                delivery_error: Some(NATIVE_DELIVERY_CANCELLED.to_string()),
                            });
                        }
                        if Instant::now() >= deadline {
                            return Ok(NativeDeliveryOutcome {
                                runtime: Outcome {
                                    outcome,
                                    tools_used,
                                    terminal,
                                },
                                delivery: None,
                                delivery_error: Some(NATIVE_DELIVERY_DEADLINE_EXCEEDED.to_string()),
                            });
                        }

                        match approval.apply_native_until(
                            &mut prep,
                            &package,
                            &review,
                            &cancel_flag,
                            deadline,
                        ) {
                            Ok(receipt) => {
                                let receipt_json = receipt.to_json_value();
                                let deliv_err = if receipt.status() != "applied" || receipt.error().is_some() {
                                    Some(NATIVE_DELIVERY_APPLY_FAILED.to_string())
                                } else {
                                    None
                                };
                                Ok(NativeDeliveryOutcome {
                                    runtime: Outcome {
                                        outcome,
                                        tools_used,
                                        terminal,
                                    },
                                    delivery: Some(receipt_json),
                                    delivery_error: deliv_err,
                                })
                            }
                            Err(_) => {
                                Ok(NativeDeliveryOutcome {
                                    runtime: Outcome {
                                        outcome,
                                        tools_used,
                                        terminal,
                                    },
                                    delivery: None,
                                    delivery_error: Some(NATIVE_DELIVERY_APPLY_FAILED.to_string()),
                                })
                            }
                        }
                    }
                    None => {
                        Ok(NativeDeliveryOutcome {
                            runtime: Outcome {
                                outcome,
                                tools_used,
                                terminal,
                            },
                            delivery: None,
                            delivery_error: Some(NATIVE_DELIVERY_NOT_ELIGIBLE.to_string()),
                        })
                    }
                }
            }
        }
        Err(err) => {
            if journal_failed {
                Err(NATIVE_JOURNAL_FAILED)
            } else if drain_uncertain || quarantined {
                Err(NATIVE_SESSION_QUARANTINED)
            } else {
                Err(err)
            }
        }
    }
}


fn ui_runtime_validate_canonical_path(path_str: &str) -> Result<(&Path, &str), &'static str> {
    if path_str.is_empty() || path_str.len() > 4096 {
        return Err(INVALID_INPUT);
    }
    if path_str.chars().any(|c| c.is_control()) {
        return Err(INVALID_INPUT);
    }
    let segments: Vec<&str> = path_str.split('/').collect();
    if segments.len() < 2 || !segments[0].is_empty() {
        return Err(INVALID_INPUT);
    }
    for seg in &segments[1..] {
        if seg.is_empty() || *seg == "." || *seg == ".." {
            return Err(INVALID_INPUT);
        }
    }
    let p = Path::new(path_str);
    let parent = p.parent().ok_or(INVALID_INPUT)?;
    let leaf = p.file_name().and_then(|s| s.to_str()).ok_or(INVALID_INPUT)?;
    Ok((parent, leaf))
}

fn ui_runtime_load_profiles() -> Result<Vec<crate::ui_guard::UiBridgeProfile>, &'static str> {
    let path_str = match std::env::var("SKY_UI_PROFILE") {
        Ok(v) => v,
        Err(std::env::VarError::NotPresent) => return Ok(Vec::new()),
        Err(std::env::VarError::NotUnicode(_)) => return Err(INVALID_INPUT),
    };
    let (parent, leaf) = ui_runtime_validate_canonical_path(&path_str)?;
    let root = Root::open(parent).map_err(|_| INVALID_INPUT)?;
    root.verify_visible_root().map_err(|_| INVALID_INPUT)?;
    let snapshot1 = crate::model_cli_input::read_public_input(&root, leaf, 16384)
        .map_err(|_| INVALID_INPUT)?;
    let text = std::str::from_utf8(&snapshot1.bytes).map_err(|_| INVALID_INPUT)?;
    let json = crate::json::parse(text).map_err(|_| INVALID_INPUT)?;
    let arr = json.as_array().ok_or(INVALID_INPUT)?;
    if arr.is_empty() || arr.len() > 2 {
        return Err(INVALID_INPUT);
    }
    let mut profiles = Vec::with_capacity(arr.len());
    for item in arr {
        let prof = crate::ui_guard::UiBridgeProfile::parse(item).map_err(|_| INVALID_INPUT)?;
        profiles.push(prof);
    }
    if profiles.len() == 2 && profiles[0].kind() == profiles[1].kind() {
        return Err(INVALID_INPUT);
    }
    root.verify_visible_root().map_err(|_| INVALID_INPUT)?;
    let snapshot2 = crate::model_cli_input::read_public_input(&root, leaf, 16384)
        .map_err(|_| INVALID_INPUT)?;
    if snapshot1 != snapshot2 {
        return Err(INVALID_INPUT);
    }
    Ok(profiles)
}

fn ui_runtime_load_and_attach() -> Result<Vec<(crate::ui_guard::UiKind, crate::ui_guard::OperatorGrant, Box<dyn crate::ui_guard::Adapter>)>, &'static str> {
    let profiles = ui_runtime_load_profiles()?;
    let mut attachments = Vec::with_capacity(profiles.len());
    for prof in profiles {
        let env_var = prof.auth_environment();
        let token = std::env::var(env_var).map_err(|_| INVALID_INPUT)?;
        let attached = prof.attach(&token)?;
        attachments.push(attached);
    }
    Ok(attachments)
}

fn ui_runtime_install_adapters(
    tools: &mut Tools<'_, '_>,
    adapters: Vec<(crate::ui_guard::UiKind, crate::ui_guard::OperatorGrant, Box<dyn crate::ui_guard::Adapter>)>,
) -> Result<(), &'static str> {
    for (kind, grant, adapter) in adapters {
        tools.attach_ui(kind, grant, adapter).map_err(|_| INVALID_INPUT)?;
    }
    Ok(())
}
