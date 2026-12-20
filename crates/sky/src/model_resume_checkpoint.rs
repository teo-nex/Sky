// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use crate::checks;
use crate::envelope;
use crate::model_client::Deadline;
use crate::model_loop;
use crate::worker_tools;

pub const RESUME_BINDING_ERROR: &str = "RESUME_BINDING_ERROR";

pub fn validate_binding(
    tools: &worker_tools::Tools,
    limits: model_loop::Limits,
    nonce: &[u8; 32],
    deadline: impl Into<Deadline>,
    cancel: &AtomicBool,
) -> Result<(), &'static str> {
    let deadline: Deadline = deadline.into();
    if cancel.load(Ordering::SeqCst) {
        return Err(RESUME_BINDING_ERROR);
    }

    let now = Instant::now();
    if now >= deadline || now >= tools.deadline() {
        return Err(RESUME_BINDING_ERROR);
    }

    if nonce.iter().all(|&b| b == 0) {
        return Err(RESUME_BINDING_ERROR);
    }

    let turns_valid = (limits.max_turns == 0) || (1..=40).contains(&limits.max_turns);
    let tools_valid =
        (limits.max_tool_calls == usize::MAX) || (1..=128).contains(&limits.max_tool_calls);
    let context_valid =
        (1..=crate::sealed::MAX_CONTEXT_BUDGET as usize).contains(&limits.max_context_bytes);

    if !turns_valid || !tools_valid || !context_valid {
        return Err(RESUME_BINDING_ERROR);
    }

    if tools.used() != 0 || tools.is_terminal() {
        return Err(RESUME_BINDING_ERROR);
    }

    let prepared = tools.prepared();
    if prepared.verify().is_err() {
        return Err(RESUME_BINDING_ERROR);
    }

    if checks::workspace_revision(prepared).is_err() {
        return Err(RESUME_BINDING_ERROR);
    }

    let validated = match envelope::validate(
        prepared.source_project(),
        prepared.sealed(),
        prepared.policy(),
    ) {
        Ok(v) => v,
        Err(_) => return Err(RESUME_BINDING_ERROR),
    };

    let draft_b = &validated.draft.budgets;
    let policy_b = &validated.policy.budgets;

    if limits.max_turns == 0 {
        if draft_b.model_calls != 0 || policy_b.model_calls != 0 {
            return Err(RESUME_BINDING_ERROR);
        }
    } else {
        let max_turns_u64 = limits.max_turns as u64;
        if draft_b.model_calls != 0 && draft_b.model_calls < max_turns_u64 {
            return Err(RESUME_BINDING_ERROR);
        }
        if policy_b.model_calls != 0 && policy_b.model_calls < max_turns_u64 {
            return Err(RESUME_BINDING_ERROR);
        }
    }

    if limits.max_tool_calls == usize::MAX {
        if draft_b.tool_calls != u64::MAX || policy_b.tool_calls != u64::MAX {
            return Err(RESUME_BINDING_ERROR);
        }
    } else {
        let max_tools_u64 = limits.max_tool_calls as u64;
        if draft_b.tool_calls != u64::MAX && draft_b.tool_calls < max_tools_u64 {
            return Err(RESUME_BINDING_ERROR);
        }
        if policy_b.tool_calls != u64::MAX && policy_b.tool_calls < max_tools_u64 {
            return Err(RESUME_BINDING_ERROR);
        }
    }

    let max_context_u64 = limits.max_context_bytes as u64;
    if draft_b.context_chars < max_context_u64 || policy_b.context_chars < max_context_u64 {
        return Err(RESUME_BINDING_ERROR);
    }

    Ok(())
}

pub struct Session<'a, 'supervisor, 'roots> {
    tools: &'a mut worker_tools::Tools<'supervisor, 'roots>,
    limits: model_loop::Limits,
    _nonce: [u8; 32],
    reserved_turns: usize,
    effective_deadline: Deadline,
    closed: bool,
}

impl<'a, 'supervisor, 'roots> Session<'a, 'supervisor, 'roots> {
    pub fn open(
        tools: &'a mut worker_tools::Tools<'supervisor, 'roots>,
        limits: model_loop::Limits,
        nonce: [u8; 32],
        deadline: impl Into<Deadline>,
        cancel: &AtomicBool,
    ) -> Result<Self, &'static str> {
        let deadline: Deadline = deadline.into();
        let binding_limits = model_loop::Limits {
            max_turns: limits.max_turns,
            max_tool_calls: limits.max_tool_calls,
            max_context_bytes: limits.max_context_bytes,
        };
        validate_binding(&*tools, binding_limits, &nonce, deadline, cancel)?;
        let effective_deadline = deadline.min(tools.deadline());
        Ok(Self {
            tools,
            limits,
            _nonce: nonce,
            reserved_turns: 0,
            effective_deadline,
            closed: false,
        })
    }

    pub fn tools(&self) -> &worker_tools::Tools<'supervisor, 'roots> {
        self.tools
    }

    pub fn reserved_turns(&self) -> usize {
        self.reserved_turns
    }

    pub fn remaining(&self) -> Result<model_loop::Limits, &'static str> {
        if self.closed {
            return Err(RESUME_BINDING_ERROR);
        }
        if Instant::now() >= self.effective_deadline {
            return Err(RESUME_BINDING_ERROR);
        }
        if self.tools.is_terminal() {
            return Err(RESUME_BINDING_ERROR);
        }
        if self.limits.max_turns != 0 && self.reserved_turns >= self.limits.max_turns {
            return Err(RESUME_BINDING_ERROR);
        }
        let used = usize::try_from(self.tools.used()).map_err(|_| RESUME_BINDING_ERROR)?;
        if self.limits.max_tool_calls != usize::MAX && used >= self.limits.max_tool_calls {
            return Err(RESUME_BINDING_ERROR);
        }
        let remaining_turns = if self.limits.max_turns == 0 {
            0
        } else {
            self.limits
                .max_turns
                .checked_sub(self.reserved_turns)
                .ok_or(RESUME_BINDING_ERROR)?
        };
        let remaining_tool_calls = if self.limits.max_tool_calls == usize::MAX {
            usize::MAX
        } else {
            self.limits
                .max_tool_calls
                .checked_sub(used)
                .ok_or(RESUME_BINDING_ERROR)?
        };
        Ok(model_loop::Limits {
            max_turns: remaining_turns,
            max_tool_calls: remaining_tool_calls,
            max_context_bytes: self.limits.max_context_bytes,
        })
    }

    pub fn reserve_turn(
        &mut self,
        cancel: &AtomicBool,
    ) -> Result<&mut worker_tools::Tools<'supervisor, 'roots>, &'static str> {
        if self.closed {
            return Err(RESUME_BINDING_ERROR);
        }
        if cancel.load(Ordering::SeqCst) {
            self.closed = true;
            return Err(RESUME_BINDING_ERROR);
        }
        if Instant::now() >= self.effective_deadline {
            self.closed = true;
            return Err(RESUME_BINDING_ERROR);
        }
        if self.tools.is_terminal() {
            self.closed = true;
            return Err(RESUME_BINDING_ERROR);
        }
        if self.limits.max_turns != 0 && self.reserved_turns >= self.limits.max_turns {
            self.closed = true;
            return Err(RESUME_BINDING_ERROR);
        }
        let used = match usize::try_from(self.tools.used()) {
            Ok(u) => u,
            Err(_) => {
                self.closed = true;
                return Err(RESUME_BINDING_ERROR);
            }
        };
        if self.limits.max_tool_calls != usize::MAX && used >= self.limits.max_tool_calls {
            self.closed = true;
            return Err(RESUME_BINDING_ERROR);
        }

        let prepared = self.tools.prepared();
        if prepared.verify().is_err() {
            self.closed = true;
            return Err(RESUME_BINDING_ERROR);
        }
        if checks::workspace_revision(prepared).is_err() {
            self.closed = true;
            return Err(RESUME_BINDING_ERROR);
        }

        let next_reserved = match self.reserved_turns.checked_add(1) {
            Some(n) => n,
            None => {
                self.closed = true;
                return Err(RESUME_BINDING_ERROR);
            }
        };
        self.reserved_turns = next_reserved;

        Ok(self.tools)
    }
}

enum LeafState {
    Absent,
    Present {
        sha256: String,
        mode: u32,
        dev: u64,
        inode: u64,
    },
}

struct LeafEntry {
    rel_path: String,
    state: LeafState,
}

pub struct WorkspaceLedger {
    root: crate::native_fs::Root,
    workspace: std::path::PathBuf,
    contract_digest: String,
    workspace_revision: String,
    leaves: Vec<LeafEntry>,
}

const MAX_LEAF_BYTES: usize = 4 * 1024 * 1024;
const MAX_AGGREGATE_BYTES: usize = 64 * 1024 * 1024;

impl WorkspaceLedger {
    pub fn capture(prepared: &crate::workspace::Prepared) -> Result<Self, &'static str> {
        if prepared.verify().is_err() {
            return Err(RESUME_BINDING_ERROR);
        }

        let validated = envelope::validate(
            prepared.source_project(),
            prepared.sealed(),
            prepared.policy(),
        )
        .map_err(|_| RESUME_BINDING_ERROR)?;

        let mut combined: Vec<String> = Vec::new();
        for inp in &validated.draft.inputs {
            if !combined.iter().any(|x| x == inp) {
                combined.push(inp.clone());
            }
        }
        for ws in &validated.draft.write_scope {
            if !combined.iter().any(|x| x == ws) {
                combined.push(ws.clone());
            }
        }

        if combined.len() > 256 {
            return Err(RESUME_BINDING_ERROR);
        }

        combined.sort();

        let root =
            crate::native_fs::Root::open(prepared.workspace()).map_err(|_| RESUME_BINDING_ERROR)?;

        let revision = checks::workspace_revision(prepared).map_err(|_| RESUME_BINDING_ERROR)?;

        let mut leaves = Vec::with_capacity(combined.len());
        let mut aggregate_bytes: usize = 0;

        for rel_path in combined {
            let is_input = validated.draft.inputs.iter().any(|x| x == &rel_path);

            let remaining = MAX_AGGREGATE_BYTES
                .checked_sub(aggregate_bytes)
                .ok_or(RESUME_BINDING_ERROR)?;
            let max_read = std::cmp::min(MAX_LEAF_BYTES, remaining);

            let snapshot_opt = root
                .read(&rel_path, max_read)
                .map_err(|_| RESUME_BINDING_ERROR)?;

            match snapshot_opt {
                Some(snapshot) => {
                    aggregate_bytes = aggregate_bytes
                        .checked_add(snapshot.bytes.len())
                        .ok_or(RESUME_BINDING_ERROR)?;
                    if aggregate_bytes > MAX_AGGREGATE_BYTES {
                        return Err(RESUME_BINDING_ERROR);
                    }
                    leaves.push(LeafEntry {
                        rel_path,
                        state: LeafState::Present {
                            sha256: snapshot.sha256,
                            mode: snapshot.mode,
                            dev: snapshot.dev,
                            inode: snapshot.inode,
                        },
                    });
                }
                None => {
                    if is_input {
                        return Err(RESUME_BINDING_ERROR);
                    }
                    leaves.push(LeafEntry {
                        rel_path,
                        state: LeafState::Absent,
                    });
                }
            }
        }

        Ok(Self {
            root,
            workspace: prepared.workspace().to_path_buf(),
            contract_digest: validated.digest,
            workspace_revision: revision,
            leaves,
        })
    }

    pub fn verify(&self, prepared: &crate::workspace::Prepared) -> Result<(), &'static str> {
        if prepared.verify().is_err() {
            return Err(RESUME_BINDING_ERROR);
        }

        if prepared.workspace() != self.workspace {
            return Err(RESUME_BINDING_ERROR);
        }

        let validated = envelope::validate(
            prepared.source_project(),
            prepared.sealed(),
            prepared.policy(),
        )
        .map_err(|_| RESUME_BINDING_ERROR)?;

        if validated.digest != self.contract_digest {
            return Err(RESUME_BINDING_ERROR);
        }

        let current_revision =
            checks::workspace_revision(prepared).map_err(|_| RESUME_BINDING_ERROR)?;
        if current_revision != self.workspace_revision {
            return Err(RESUME_BINDING_ERROR);
        }

        let mut aggregate_bytes: usize = 0;

        for leaf in &self.leaves {
            let remaining = MAX_AGGREGATE_BYTES
                .checked_sub(aggregate_bytes)
                .ok_or(RESUME_BINDING_ERROR)?;
            let max_read = std::cmp::min(MAX_LEAF_BYTES, remaining);

            let snapshot_opt = self
                .root
                .read(&leaf.rel_path, max_read)
                .map_err(|_| RESUME_BINDING_ERROR)?;

            match (&leaf.state, snapshot_opt) {
                (
                    LeafState::Present {
                        sha256,
                        mode,
                        dev,
                        inode,
                    },
                    Some(snapshot),
                ) => {
                    aggregate_bytes = aggregate_bytes
                        .checked_add(snapshot.bytes.len())
                        .ok_or(RESUME_BINDING_ERROR)?;
                    if aggregate_bytes > MAX_AGGREGATE_BYTES {
                        return Err(RESUME_BINDING_ERROR);
                    }
                    if &snapshot.sha256 != sha256
                        || snapshot.mode != *mode
                        || snapshot.dev != *dev
                        || snapshot.inode != *inode
                    {
                        return Err(RESUME_BINDING_ERROR);
                    }
                }
                (LeafState::Absent, None) => {}
                _ => return Err(RESUME_BINDING_ERROR),
            }
        }

        Ok(())
    }
}

impl<'a, 'supervisor, 'roots> Session<'a, 'supervisor, 'roots> {
    pub fn checkpoint<'s, 'h>(
        &'s mut self,
        history: &'h crate::json::JsonValue,
        cancel: &AtomicBool,
    ) -> Result<Checkpoint<'s, 'a, 'h, 'supervisor, 'roots>, &'static str> {
        if crate::model_tool_result::validate_public_history(
            history,
            &self.tools.prepared().authority().draft.checks,
            self.limits.max_context_bytes,
        )
        .is_err()
        {
            self.closed = true;
            return Err(RESUME_BINDING_ERROR);
        }
        if cancel.load(Ordering::SeqCst) {
            self.closed = true;
            return Err(RESUME_BINDING_ERROR);
        }

        if self.remaining().is_err() {
            self.closed = true;
            return Err(RESUME_BINDING_ERROR);
        }

        if crate::model_history::validate_resume(
            history,
            self.limits.max_context_bytes,
            self.limits.max_tool_calls,
        )
        .is_err()
        {
            self.closed = true;
            return Err(RESUME_BINDING_ERROR);
        }

        let arr = match history.as_array() {
            Some(a) => a,
            None => {
                self.closed = true;
                return Err(RESUME_BINDING_ERROR);
            }
        };

        if arr.len() > 256 {
            self.closed = true;
            return Err(RESUME_BINDING_ERROR);
        }

        let mut assistant_count: usize = 0;
        let mut tool_count: u64 = 0;

        for msg in arr {
            let role = msg.get("role").and_then(crate::json::JsonValue::as_str);
            match role {
                Some("assistant") => {
                    assistant_count = match assistant_count.checked_add(1) {
                        Some(c) => c,
                        None => {
                            self.closed = true;
                            return Err(RESUME_BINDING_ERROR);
                        }
                    };
                }
                Some("tool") => {
                    tool_count = match tool_count.checked_add(1) {
                        Some(c) => c,
                        None => {
                            self.closed = true;
                            return Err(RESUME_BINDING_ERROR);
                        }
                    };
                }
                _ => {}
            }
        }

        if assistant_count > self.reserved_turns || tool_count != self.tools.used() {
            self.closed = true;
            return Err(RESUME_BINDING_ERROR);
        }

        let ledger = match WorkspaceLedger::capture(self.tools.prepared()) {
            Ok(l) => l,
            Err(_) => {
                self.closed = true;
                return Err(RESUME_BINDING_ERROR);
            }
        };

        let rev = match checks::workspace_revision(self.tools.prepared()) {
            Ok(r) => r,
            Err(_) => {
                self.closed = true;
                return Err(RESUME_BINDING_ERROR);
            }
        };

        let h_str = crate::json::stringify(history);
        let h_sha = crate::sha256::hex(h_str.as_bytes());
        let reserved_turns = self.reserved_turns;

        if cancel.load(std::sync::atomic::Ordering::SeqCst)
            || self.remaining().is_err()
            || self.closed
            || self.tools.used() != tool_count
            || self.reserved_turns != reserved_turns
        {
            self.closed = true;
            return Err(RESUME_BINDING_ERROR);
        }

        Ok(Checkpoint {
            session: self,
            history,
            history_sha256: h_sha,
            revision: rev,
            used: tool_count,
            reserved_turns,
            ledger,
        })
    }
}

pub struct Checkpoint<'s, 'a, 'h, 'supervisor, 'roots> {
    session: &'s mut Session<'a, 'supervisor, 'roots>,
    history: &'h crate::json::JsonValue,
    history_sha256: String,
    revision: String,
    used: u64,
    reserved_turns: usize,
    ledger: WorkspaceLedger,
}

impl<'s, 'a, 'h, 'supervisor, 'roots> Checkpoint<'s, 'a, 'h, 'supervisor, 'roots> {
    pub fn history_sha256(&self) -> &str {
        &self.history_sha256
    }

    pub fn revision(&self) -> &str {
        &self.revision
    }

    pub fn used(&self) -> u64 {
        self.used
    }

    pub fn reserved_turns(&self) -> usize {
        self.reserved_turns
    }

    pub fn admit(
        self,
        nonce: [u8; 32],
        cancel: &AtomicBool,
    ) -> Result<
        (
            &'s mut Session<'a, 'supervisor, 'roots>,
            &'h crate::json::JsonValue,
        ),
        &'static str,
    > {
        let session = self.session;

        if cancel.load(Ordering::SeqCst) || session._nonce != nonce {
            session.closed = true;
            return Err(RESUME_BINDING_ERROR);
        }

        if session.remaining().is_err() {
            session.closed = true;
            return Err(RESUME_BINDING_ERROR);
        }

        if session.reserved_turns != self.reserved_turns || session.tools.used() != self.used {
            session.closed = true;
            return Err(RESUME_BINDING_ERROR);
        }

        if self.ledger.verify(session.tools.prepared()).is_err() {
            session.closed = true;
            return Err(RESUME_BINDING_ERROR);
        }

        let cur_rev = match checks::workspace_revision(session.tools.prepared()) {
            Ok(r) => r,
            Err(_) => {
                session.closed = true;
                return Err(RESUME_BINDING_ERROR);
            }
        };

        if cur_rev != self.revision {
            session.closed = true;
            return Err(RESUME_BINDING_ERROR);
        }

        let cur_h_str = crate::json::stringify(self.history);
        let cur_h_sha = crate::sha256::hex(cur_h_str.as_bytes());
        if cur_h_sha != self.history_sha256 {
            session.closed = true;
            return Err(RESUME_BINDING_ERROR);
        }

        if cancel.load(Ordering::SeqCst) || session.remaining().is_err() {
            session.closed = true;
            return Err(RESUME_BINDING_ERROR);
        }

        Ok((session, self.history))
    }
}

impl<'s, 'a, 'h, 'supervisor, 'roots> Checkpoint<'s, 'a, 'h, 'supervisor, 'roots> {
    pub fn run_turn(
        self,
        nonce: [u8; 32],
        client: &crate::model_client::Client,
        deadline: impl Into<Deadline>,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<
        (
            &'s mut Session<'a, 'supervisor, 'roots>,
            crate::one_turn::Outcome,
        ),
        &'static str,
    > {
        self.execute_turn(nonce, client, deadline.into(), cancel, true, &[])
    }

    // The full loop inspects every receipt and closes the session itself for terminal failures.
    pub(crate) fn run_loop_turn(
        self,
        nonce: [u8; 32],
        client: &crate::model_client::Client,
        deadline: impl Into<Deadline>,
        cancel: &std::sync::atomic::AtomicBool,
        notices: &[(usize, &'static str)],
    ) -> Result<
        (
            &'s mut Session<'a, 'supervisor, 'roots>,
            crate::one_turn::Outcome,
        ),
        &'static str,
    > {
        self.execute_turn(nonce, client, deadline.into(), cancel, false, notices)
    }

    fn execute_turn(
        self,
        nonce: [u8; 32],
        client: &crate::model_client::Client,
        deadline: Deadline,
        cancel: &std::sync::atomic::AtomicBool,
        close_on_tool_error: bool,
        notices: &[(usize, &'static str)],
    ) -> Result<
        (
            &'s mut Session<'a, 'supervisor, 'roots>,
            crate::one_turn::Outcome,
        ),
        &'static str,
    > {
        let (session, history) = self.admit(nonce, cancel)?;

        let remaining = match session.remaining() {
            Ok(rem) => rem,
            Err(e) => {
                session.closed = true;
                return Err(e);
            }
        };

        let now = std::time::Instant::now();
        let effective_deadline = deadline
            .min(session.effective_deadline)
            .min(session.tools.deadline());

        if cancel.load(std::sync::atomic::Ordering::SeqCst) || now >= effective_deadline {
            session.closed = true;
            return Err(RESUME_BINDING_ERROR);
        }

        let tools = session.reserve_turn(cancel)?;

        let outcome = crate::one_turn::run_with_notices(
            client,
            history,
            tools,
            effective_deadline,
            cancel,
            remaining.max_tool_calls,
            crate::model_wire::Notices {
                budget: &[],
                repairs: notices,
                limit: remaining.max_context_bytes,
            },
        );

        let tool_error = close_on_tool_error
            && outcome.tool_results.iter().any(|result| {
                result.get("ok").and_then(crate::json::JsonValue::as_bool) != Some(true)
            });
        if outcome.error.is_some()
            || cancel.load(Ordering::SeqCst)
            || std::time::Instant::now() >= effective_deadline
            || session.tools.is_terminal()
            || outcome.finish_reason.as_deref() != Some("tool_calls")
            || tool_error
        {
            session.closed = true;
        }

        Ok((session, outcome))
    }
}

impl<'a, 'supervisor, 'roots> Session<'a, 'supervisor, 'roots> {
    pub(crate) fn close(&mut self) {
        self.closed = true;
    }
}
