// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

//! Native first-party desktop computer engine.
//!
//! This slice is a REAL engine over a TRUSTED TYPED backend trait. It is NOT
//! a macOS Accessibility (AX) implementation, and it is NOT a CLI. The trusted
//! typed backend is any first-party implementor of [`ComputerBackend`]; the
//! engine itself never calls an OS API directly, never launches a process, and
//! never touches the filesystem, network, environment, or unsafe code.
//!
//! The engine joins the existing `JevClient` choice primitive, the existing
//! `UiHost` request/context/engine boundary, and the existing `UiGuard`
//! observe-before / observe-after verification. It exposes no tool, no grant,
//! no raw diagnostic, and no Apply/install/publication path.
//!
//! The engine is not itself OS containment, and the backend action is not an
//! atomic transaction. The trusted backend implementation MUST re-capture and
//! compare [`computer_capture_fingerprint`] plus every binding identifier and
//! the same native element immediately before its ONLY action, and MUST NEVER
//! manufacture trust or grants. The engine re-captures and re-asks Jev before
//! invoking the backend exactly once, with no retry and no rollback.
//!
//! Existing field values, value hashes, identity strings and the raw capture
//! stay local and are never sent to Jev; only the operator goal and truncated
//! candidate labels are, filtered through the existing
//! [`crate::ui_privacy::sanitize_jev_payload`]. The SetValue LOCAL credential
//! guard is a private deterministic Rust matcher restoring the desktop
//! adapter's exact eight-family case-insensitive pattern set: it is a separate
//! concern from the Jev projection sanitizer, and the raw value is never sent
//! to Jev, never logged and never exposed.
//!
//! The offered candidate list is capped at the accepted `JevClient` bound of
//! 64 (deterministic first 64 eligible controls), even though the upstream
//! intent is 128; this module does not widen the existing client.

use crate::jev_client::{JevClient, JevDecision, JevError};
use crate::json::JsonValue;
use crate::sha256;
use crate::ui_guard::{Snapshot, UiKind};
use crate::ui_host::{UiCallContext, UiEngine, UiEngineCode, UiEngineReply};
use crate::ui_host_request::{SurfaceKind, UiAction, UiHostRequest};
use std::time::Instant;

const MAX_REVISION: u64 = 9_007_199_254_740_991;
const MAX_STATE_BYTES: usize = 24_000;
// Upstream intent for offered controls is 128; the accepted `JevClient::choose`
// bound is 64. Cap deterministically to 64 without widening that module.
const MAX_OFFERED: usize = 64;
const MAX_NODES: usize = 128;
const MAX_TEXTS: usize = 128;
const MAX_LABEL_OFFER_BYTES: usize = 160;
const MAX_NODE_TEXT_BYTES: usize = 4096;
const MAX_VALUE_BYTES: usize = 2000;
const IDENT_MAX_BYTES: usize = 128;
const APP_ID_MAX_BYTES: usize = 256;
const WINDOW_TITLE_MAX_BYTES: usize = 160;
const MARKER_MAX_BYTES: usize = 160;
const GOAL_MAX_BYTES: usize = 600;
const SHARED_BUDGET_BYTES: usize = 65_536;

/// Role of one observed native node.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ComputerRole {
    /// Ordinary button.
    Button,
    /// Ordinary text field.
    TextField,
    /// Any other node kind.
    Other,
}

/// Requested action class; fixed at engine construction time.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ComputerAction {
    /// Ordinary button click.
    Click,
    /// Text field value write.
    SetValue,
}

/// One observed native node; label/value stay local to this engine.
pub struct ComputerNode {
    /// Positive JS-safe node id, unique within the capture.
    pub id: u64,
    /// Node role.
    pub role: ComputerRole,
    /// Full label as reported by the trusted backend (may be empty).
    pub label: String,
    /// Current value; `None` and `Some(String::new())` are distinguished.
    pub value: Option<String>,
    /// Whether the node is enabled.
    pub enabled: bool,
    /// Whether the node is visible.
    pub visible: bool,
    /// Whether the node is a secure field (password, keychain, etc.).
    pub secure: bool,
    /// Whether the node is read-only.
    pub readonly: bool,
    /// Whether the node declares a settable value.
    pub settable: bool,
}

/// One complete snapshot from the trusted typed backend.
///
/// `texts` are the only static visible text; identifiers, existing values and
/// invisible labels must not appear there.
pub struct ComputerCapture {
    /// Application id the capture was produced from.
    pub app_id: String,
    /// Window title the capture was produced from.
    pub window_title: String,
    /// Instance identifier.
    pub instance: String,
    /// Window identifier.
    pub window: String,
    /// Visible static text only; not values, identifiers or invisible labels.
    pub texts: Vec<String>,
    /// Observed nodes.
    pub nodes: Vec<ComputerNode>,
}

/// Opaque identity of one approved node at one approved revision.
///
/// The backend MUST re-verify every field and the same native element
/// immediately before its ONLY action.
pub struct ComputerBinding {
    /// Exact scoped application id.
    pub app_id: String,
    /// Exact scoped window title.
    pub window_title: String,
    /// Exact scoped instance id.
    pub instance: String,
    /// Exact scoped window id.
    pub window: String,
    /// Node id within the capture.
    pub node_id: u64,
    /// Canonical capture fingerprint the binding was approved at.
    pub fingerprint: String,
    /// SHA-256 of the node's current value, or `None` when absent.
    pub value_sha256: Option<String>,
}

/// Trusted typed backend boundary. The engine never calls an OS directly.
pub trait ComputerBackend: Send + 'static {
    /// Produce one fresh capture under the absolute `deadline`.
    fn capture(
        &mut self,
        deadline: Instant,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<ComputerCapture, crate::ui_host::UiEngineCode>;
    /// Perform at most one action. The backend MUST re-capture and compare the
    /// fingerprint and identifiers immediately before acting.
    fn act(
        &mut self,
        binding: &ComputerBinding,
        action: ComputerAction,
        value: Option<&str>,
        deadline: Instant,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<bool, crate::ui_host::UiEngineCode>;
    /// Release backend resources exactly once.
    fn close(&mut self);
}

/// Constructor configuration for [`NativeComputerEngine`].
pub struct NativeComputerConfig {
    /// Configured UI host identifier.
    pub host: String,
    /// Configured UI surface identifier.
    pub surface: String,
    /// Exact scoped application id.
    pub app_id: String,
    /// Exact scoped window title.
    pub window_title: String,
    /// Exact scoped instance id.
    pub instance: String,
    /// Exact scoped window id.
    pub window: String,
    /// Action class this engine will perform.
    pub action: ComputerAction,
    /// Short opaque completion marker expected after a successful action.
    pub marker: String,
    /// Operator goal used for the Jev choice question.
    pub goal: String,
}

struct Lease {
    binding: ComputerBinding,
    revision: u64,
    reference: String,
    action: ComputerAction,
}

struct Candidate {
    reference: String,
    node_id: u64,
    label: String,
    role: ComputerRole,
    value_sha256: Option<String>,
}

/// Native first-party desktop engine.
///
/// No `Debug`, no `Clone`, no backend accessor.
pub struct NativeComputerEngine {
    host: String,
    surface: String,
    app_id: String,
    window_title: String,
    instance: String,
    window: String,
    action: ComputerAction,
    marker: String,
    goal: String,
    jev: JevClient,
    backend: Option<Box<dyn ComputerBackend>>,
    closed: bool,
    revision: u64,
    last_fingerprint: Option<String>,
    lease: Option<Lease>,
}

impl NativeComputerEngine {
    /// Constructs the engine from validated configuration. Performs no I/O.
    pub fn new(
        config: NativeComputerConfig,
        backend: Box<dyn ComputerBackend>,
        jev: JevClient,
    ) -> Result<Self, UiEngineCode> {
        if !valid_ident(&config.host) || !valid_ident(&config.surface) {
            return Err(UiEngineCode::BackendUnavailable);
        }
        if !valid_ident(&config.instance) || !valid_ident(&config.window) {
            return Err(UiEngineCode::BackendUnavailable);
        }
        if !valid_app_id(&config.app_id) {
            return Err(UiEngineCode::BackendUnavailable);
        }
        if !valid_window_title(&config.window_title) {
            return Err(UiEngineCode::BackendUnavailable);
        }
        if !valid_marker(&config.marker) {
            return Err(UiEngineCode::BackendUnavailable);
        }
        if !valid_goal(&config.goal) {
            return Err(UiEngineCode::BackendUnavailable);
        }
        if Snapshot::new(
            UiKind::Computer,
            &config.host,
            &config.surface,
            &config.app_id,
            1,
            &config.marker,
            &[],
        )
        .is_err()
        {
            return Err(UiEngineCode::BackendUnavailable);
        }
        Ok(NativeComputerEngine {
            host: config.host,
            surface: config.surface,
            app_id: config.app_id,
            window_title: config.window_title,
            instance: config.instance,
            window: config.window,
            action: config.action,
            marker: config.marker,
            goal: config.goal,
            jev,
            backend: Some(backend),
            closed: false,
            revision: 0,
            last_fingerprint: None,
            lease: None,
        })
    }

    fn identity_matches(&self, cap: &ComputerCapture) -> bool {
        cap.app_id == self.app_id
            && cap.window_title == self.window_title
            && cap.instance == self.instance
            && cap.window == self.window
    }

    fn update_revision(&mut self, fingerprint: &str) -> Result<(), UiEngineCode> {
        match self.last_fingerprint.as_deref() {
            None => {
                self.revision = 1;
            }
            Some(prev) => {
                if prev != fingerprint {
                    if self.revision >= MAX_REVISION {
                        return Err(UiEngineCode::BoundsExceeded);
                    }
                    self.revision = self.revision.saturating_add(1);
                    if self.revision > MAX_REVISION {
                        return Err(UiEngineCode::BoundsExceeded);
                    }
                    self.lease = None;
                }
            }
        }
        self.last_fingerprint = Some(fingerprint.to_string());
        Ok(())
    }

    fn do_capture(
        &mut self,
        deadline: Instant,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<ComputerCapture, UiEngineCode> {
        if cancelled() {
            self.close();
            return Err(UiEngineCode::Expired);
        }
        let result = match self.backend.as_mut() {
            Some(b) => b.capture(deadline, cancelled),
            None => return Err(UiEngineCode::BackendUnavailable),
        };
        if cancelled() {
            self.close();
            return Err(UiEngineCode::Expired);
        }
        let cap = match result {
            Ok(c) => c,
            Err(code) => {
                self.close();
                return Err(code);
            }
        };
        match validate_capture(&cap) {
            Ok(()) => Ok(cap),
            Err(code) => {
                self.close();
                Err(code)
            }
        }
    }

    fn do_observe(
        &mut self,
        deadline: Instant,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<UiEngineReply, UiEngineCode> {
        if cancelled() {
            self.close();
            return Err(UiEngineCode::Expired);
        }
        let cap = self.do_capture(deadline, cancelled)?;
        if !self.identity_matches(&cap) {
            return Err(UiEngineCode::PermissionDenied);
        }
        let fingerprint = computer_capture_fingerprint(&cap)?;
        self.update_revision(&fingerprint)?;
        let rev = self.revision;

        // COMPLETION semantics: marker visible before any action means the
        // task is complete. Clear any lease and return the marker with empty
        // refs and no Jev, even before the cached fastpath.
        if cap.texts.iter().any(|t| t.contains(&self.marker)) {
            self.lease = None;
            return Ok(UiEngineReply::Observation {
                destination: self.app_id.clone(),
                revision: rev,
                marker: self.marker.clone(),
                refs: Vec::new(),
            });
        }

        let candidates = collect_candidates(&cap, rev, self.action);

        // No eligible candidates: clear lease, empty refs, no Jev.
        if candidates.is_empty() {
            self.lease = None;
            return Ok(UiEngineReply::Observation {
                destination: self.app_id.clone(),
                revision: rev,
                marker: String::new(),
                refs: Vec::new(),
            });
        }

        // Stable-approved-revision fastpath: reuse the cached lease only when
        // identity/hash/id/role/valuehash/action are unchanged and the marker
        // is false, with no extra Jev.
        if let Some(lease) = self.lease.as_ref() {
            let reusable = lease.action == self.action
                && lease.revision == rev
                && lease.binding.fingerprint == fingerprint
                && lease.binding.app_id == self.app_id
                && lease.binding.window_title == self.window_title
                && lease.binding.instance == self.instance
                && lease.binding.window == self.window
                && cap.nodes.iter().any(|n| {
                    n.id == lease.binding.node_id
                        && n.role == expected_role(self.action)
                        && n.value.as_ref().map(|v| sha256::hex(v.as_bytes()))
                            == lease.binding.value_sha256
                });
            if reusable {
                return Ok(UiEngineReply::Observation {
                    destination: self.app_id.clone(),
                    revision: rev,
                    marker: String::new(),
                    refs: vec![lease.reference.clone()],
                });
            }
        }

        // Clear the lease and require a fresh Jev choice.
        self.lease = None;
        if cancelled() {
            self.close();
            return Err(UiEngineCode::Expired);
        }

        let (state, questions, offered) = build_jev_payload(&self.goal, &candidates);
        if crate::json::stringify(&state).len() > MAX_STATE_BYTES {
            return Err(UiEngineCode::BoundsExceeded);
        }
        let decision = match self
            .jev
            .choose(&state, &questions, &offered, deadline, cancelled)
        {
            Ok(d) => d,
            Err(JevError::Bounds) => return Err(UiEngineCode::BoundsExceeded),
            Err(JevError::Cancelled) | Err(JevError::Deadline) => {
                self.close();
                return Err(UiEngineCode::Expired);
            }
            Err(_) => {
                self.close();
                return Err(UiEngineCode::BackendUnavailable);
            }
        };
        if cancelled() {
            self.close();
            return Err(UiEngineCode::Expired);
        }

        // Fresh capture after the decision (including abstain).
        let cap2 = self.do_capture(deadline, cancelled)?;
        if !self.identity_matches(&cap2) {
            return Err(UiEngineCode::PermissionDenied);
        }
        let fingerprint2 = computer_capture_fingerprint(&cap2)?;
        if fingerprint2 != fingerprint {
            let _ = self.update_revision(&fingerprint2);
            return Err(UiEngineCode::Stale);
        }
        let candidates2 = collect_candidates(&cap2, rev, self.action);

        let refs = match decision {
            JevDecision::Chosen { id, .. } => {
                match candidates2.iter().find(|c| c.reference == id) {
                    Some(c) => {
                        self.lease = Some(Lease {
                            binding: ComputerBinding {
                                app_id: self.app_id.clone(),
                                window_title: self.window_title.clone(),
                                instance: self.instance.clone(),
                                window: self.window.clone(),
                                node_id: c.node_id,
                                fingerprint: fingerprint2.clone(),
                                value_sha256: c.value_sha256.clone(),
                            },
                            revision: rev,
                            reference: c.reference.clone(),
                            action: self.action,
                        });
                        vec![c.reference.clone()]
                    }
                    None => Vec::new(),
                }
            }
            JevDecision::Abstain => Vec::new(),
        };

        Ok(UiEngineReply::Observation {
            destination: self.app_id.clone(),
            revision: rev,
            marker: String::new(),
            refs,
        })
    }

    fn do_action(
        &mut self,
        revision: u64,
        reference: &str,
        value: Option<&str>,
        deadline: Instant,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<UiEngineReply, UiEngineCode> {
        // Consume the current lease exactly once, before any further check or
        // I/O. A wrong attempt burns the lease.
        let lease = match self.lease.take() {
            Some(l) => l,
            None => return Err(UiEngineCode::Denied),
        };
        if lease.revision != revision || lease.reference != reference {
            return Err(UiEngineCode::Stale);
        }

        match self.action {
            ComputerAction::SetValue => {
                let v = match value {
                    Some(v) => v,
                    None => return Err(UiEngineCode::Denied),
                };
                if v.is_empty() || v.len() > MAX_VALUE_BYTES {
                    return Err(UiEngineCode::Denied);
                }
                for &b in v.as_bytes() {
                    if b == 0x09 {
                        continue;
                    }
                    if b < 0x20 || b == 0x7f {
                        return Err(UiEngineCode::Denied);
                    }
                }
                // LOCAL credential guard: private deterministic Rust matcher
                // restoring the desktop adapter's exact eight-family
                // case-insensitive pattern set. Purely local: the value is
                // never sent to Jev, never logged and never exposed. This is
                // a separate concern from the Jev projection sanitizer used
                // for the goal and candidate labels.
                if contains_credential(v) {
                    return Err(UiEngineCode::Denied);
                }
            }
            ComputerAction::Click => {
                if value.is_some() {
                    return Err(UiEngineCode::Denied);
                }
            }
        }

        // 1. Fresh capture; must match lease fingerprint, scope, no completion
        //    and the eligible node/value hash.
        if cancelled() {
            self.close();
            return Err(UiEngineCode::Expired);
        }
        let cap = self.do_capture(deadline, cancelled)?;
        if !self.identity_matches(&cap) {
            return Err(UiEngineCode::PermissionDenied);
        }
        let fp = computer_capture_fingerprint(&cap)?;
        if fp != lease.binding.fingerprint {
            return Err(UiEngineCode::Stale);
        }
        if cap.texts.iter().any(|t| t.contains(&self.marker)) {
            return Err(UiEngineCode::Stale);
        }
        if !node_matches_binding(&cap, &lease, self.action) {
            return Err(UiEngineCode::Stale);
        }

        // 2. Second Jev choice; must return the SAME ref.
        if cancelled() {
            self.close();
            return Err(UiEngineCode::Expired);
        }
        let candidates = collect_candidates(&cap, lease.revision, self.action);
        let (state, questions, offered) = build_jev_payload(&self.goal, &candidates);
        if crate::json::stringify(&state).len() > MAX_STATE_BYTES {
            return Err(UiEngineCode::BoundsExceeded);
        }
        let decision = match self
            .jev
            .choose(&state, &questions, &offered, deadline, cancelled)
        {
            Ok(d) => d,
            Err(JevError::Bounds) => return Err(UiEngineCode::BoundsExceeded),
            Err(JevError::Cancelled) | Err(JevError::Deadline) => {
                self.close();
                return Err(UiEngineCode::Expired);
            }
            Err(_) => {
                self.close();
                return Err(UiEngineCode::BackendUnavailable);
            }
        };
        match decision {
            JevDecision::Chosen { id, .. } if id == lease.reference => {}
            _ => return Err(UiEngineCode::Denied),
        }

        // 3. Fresh capture; must still be unchanged.
        if cancelled() {
            self.close();
            return Err(UiEngineCode::Expired);
        }
        let cap2 = self.do_capture(deadline, cancelled)?;
        if !self.identity_matches(&cap2) {
            return Err(UiEngineCode::PermissionDenied);
        }
        let fp2 = computer_capture_fingerprint(&cap2)?;
        if fp2 != lease.binding.fingerprint {
            return Err(UiEngineCode::Stale);
        }
        if cap2.texts.iter().any(|t| t.contains(&self.marker)) {
            return Err(UiEngineCode::Stale);
        }
        if !node_matches_binding(&cap2, &lease, self.action) {
            return Err(UiEngineCode::Stale);
        }

        // 4. Exactly one backend action.
        if cancelled() {
            self.close();
            return Err(UiEngineCode::Expired);
        }
        let acted_result = match self.backend.as_mut() {
            Some(b) => b.act(&lease.binding, self.action, value, deadline, cancelled),
            None => return Err(UiEngineCode::BackendUnavailable),
        };
        match acted_result {
            Ok(true) => {}
            Ok(false) => return Err(UiEngineCode::Denied),
            Err(code) => {
                self.close();
                return Err(code);
            }
        }

        // 5. Independent post-action capture and scope validation.
        if cancelled() {
            self.close();
            return Err(UiEngineCode::Expired);
        }
        let post = self.do_capture(deadline, cancelled)?;
        if !self.identity_matches(&post) {
            return Err(UiEngineCode::PermissionDenied);
        }
        let post_fp = computer_capture_fingerprint(&post)?;
        let _ = self.update_revision(&post_fp);

        match self.action {
            ComputerAction::Click => {
                // A Click must change the capture fingerprint.
                if post_fp == lease.binding.fingerprint {
                    return Err(UiEngineCode::Stale);
                }
            }
            ComputerAction::SetValue => {
                let v = value.unwrap_or("");
                let ok = post
                    .nodes
                    .iter()
                    .find(|n| n.id == lease.binding.node_id)
                    .map(|n| {
                        n.role == ComputerRole::TextField
                            && is_candidate(n, self.action)
                            && n.value.as_deref() == Some(v)
                    })
                    .unwrap_or(false);
                if !ok {
                    return Err(UiEngineCode::Stale);
                }
            }
        }

        Ok(UiEngineReply::Action {
            acted: true,
            code: UiEngineCode::Acted,
        })
    }
}

impl UiEngine for NativeComputerEngine {
    fn execute(
        &mut self,
        request: &UiHostRequest,
        context: &UiCallContext,
    ) -> Result<UiEngineReply, UiEngineCode> {
        if self.closed {
            return Err(UiEngineCode::BackendUnavailable);
        }
        if request.kind != SurfaceKind::Computer
            || request.host != self.host
            || request.surface != self.surface
        {
            return Err(UiEngineCode::Denied);
        }
        // Reject foreign action classes without any I/O.
        match (&request.action, self.action) {
            (UiAction::Observe, _) => {}
            (UiAction::Click { .. }, ComputerAction::Click) => {}
            (UiAction::SetValue { .. }, ComputerAction::SetValue) => {}
            _ => return Err(UiEngineCode::Denied),
        }
        let deadline = Instant::now() + context.remaining();
        if context.is_cancelled() {
            self.close();
            return Err(UiEngineCode::Expired);
        }
        let cancelled = || context.is_cancelled();
        match &request.action {
            UiAction::Observe => self.do_observe(deadline, &cancelled),
            UiAction::Click {
                revision,
                reference,
            } => self.do_action(*revision, reference, None, deadline, &cancelled),
            UiAction::SetValue {
                revision,
                reference,
                value,
            } => self.do_action(
                *revision,
                reference,
                Some(value.as_str()),
                deadline,
                &cancelled,
            ),
        }
    }

    fn close(&mut self) {
        self.closed = true;
        self.lease = None;
        if let Some(mut b) = self.backend.take() {
            b.close();
        }
    }
}

/// Computes the canonical SHA-256 fingerprint of one capture.
///
/// Every capture bound is validated first, then the canonical JSON is built
/// with exact key ordering and hashed. No I/O is performed.
pub fn computer_capture_fingerprint(cap: &ComputerCapture) -> Result<String, UiEngineCode> {
    validate_capture(cap)?;
    let mut texts_json = Vec::with_capacity(cap.texts.len());
    for t in &cap.texts {
        texts_json.push(JsonValue::String(t.clone()));
    }
    let mut nodes_json = Vec::with_capacity(cap.nodes.len());
    for node in &cap.nodes {
        let role = match node.role {
            ComputerRole::Button => "button",
            ComputerRole::TextField => "text_field",
            ComputerRole::Other => "other",
        };
        let value_json = match &node.value {
            Some(v) => JsonValue::String(v.clone()),
            None => JsonValue::Null,
        };
        nodes_json.push(JsonValue::Object(vec![
            ("id".to_string(), JsonValue::Number(node.id.to_string())),
            ("role".to_string(), JsonValue::String(role.to_string())),
            ("label".to_string(), JsonValue::String(node.label.clone())),
            ("value".to_string(), value_json),
            ("enabled".to_string(), JsonValue::Bool(node.enabled)),
            ("visible".to_string(), JsonValue::Bool(node.visible)),
            ("secure".to_string(), JsonValue::Bool(node.secure)),
            ("readonly".to_string(), JsonValue::Bool(node.readonly)),
            ("settable".to_string(), JsonValue::Bool(node.settable)),
        ]));
    }
    let doc = JsonValue::Object(vec![
        ("app_id".to_string(), JsonValue::String(cap.app_id.clone())),
        (
            "window_title".to_string(),
            JsonValue::String(cap.window_title.clone()),
        ),
        (
            "instance".to_string(),
            JsonValue::String(cap.instance.clone()),
        ),
        ("window".to_string(), JsonValue::String(cap.window.clone())),
        ("texts".to_string(), JsonValue::Array(texts_json)),
        ("nodes".to_string(), JsonValue::Array(nodes_json)),
    ]);
    let serialized = crate::json::stringify(&doc);
    Ok(sha256::hex(serialized.as_bytes()))
}

fn expected_role(action: ComputerAction) -> ComputerRole {
    match action {
        ComputerAction::Click => ComputerRole::Button,
        ComputerAction::SetValue => ComputerRole::TextField,
    }
}

fn node_matches_binding(cap: &ComputerCapture, lease: &Lease, action: ComputerAction) -> bool {
    match cap.nodes.iter().find(|n| n.id == lease.binding.node_id) {
        Some(n) => {
            n.role == expected_role(action)
                && is_candidate(n, action)
                && n.value.as_ref().map(|v| sha256::hex(v.as_bytes())) == lease.binding.value_sha256
        }
        None => false,
    }
}

fn collect_candidates(
    cap: &ComputerCapture,
    revision: u64,
    action: ComputerAction,
) -> Vec<Candidate> {
    let mut out: Vec<Candidate> = Vec::new();
    for node in &cap.nodes {
        if !is_candidate(node, action) {
            continue;
        }
        if out.len() >= MAX_OFFERED {
            break;
        }
        let reference = make_ref(revision, node.id);
        let label = truncate_utf8(&node.label, MAX_LABEL_OFFER_BYTES);
        let value_sha256 = node.value.as_ref().map(|v| sha256::hex(v.as_bytes()));
        out.push(Candidate {
            reference,
            node_id: node.id,
            label,
            role: node.role,
            value_sha256,
        });
    }
    out
}

fn is_candidate(node: &ComputerNode, action: ComputerAction) -> bool {
    if !node.visible || !node.enabled || node.secure || node.readonly {
        return false;
    }
    if node.label.is_empty() {
        return false;
    }
    if has_dangerous_word(&node.label) {
        return false;
    }
    match action {
        ComputerAction::Click => matches!(node.role, ComputerRole::Button),
        ComputerAction::SetValue => {
            matches!(node.role, ComputerRole::TextField) && node.settable && node.value.is_some()
        }
    }
}

fn is_dangerous_token(token: &str) -> bool {
    if token.is_empty() {
        return false;
    }
    let lowered: String = token.chars().flat_map(|c| c.to_lowercase()).collect();
    matches!(
        lowered.as_str(),
        "delete"
            | "remove"
            | "erase"
            | "trash"
            | "discard"
            | "reset"
            | "send"
            | "submit"
            | "publish"
            | "buy"
            | "pay"
            | "purchase"
            | "close"
            | "quit"
            | "exit"
            | "password"
            | "permission"
            | "download"
            | "install"
            | "uninstall"
            | "удалить"
            | "стереть"
            | "сбросить"
            | "отправить"
            | "опубликовать"
            | "купить"
            | "оплатить"
            | "закрыть"
            | "выйти"
            | "пароль"
            | "разрешение"
            | "скачать"
            | "установить"
    )
}

fn has_dangerous_word(label: &str) -> bool {
    // Token boundary is any non-alphanumeric char except underscore; exact
    // Unicode word tokens only, case-insensitive via per-char lowercasing.
    let mut token = String::new();
    for ch in label.chars() {
        if ch.is_alphanumeric() || ch == '_' {
            token.push(ch);
        } else {
            if is_dangerous_token(&token) {
                return true;
            }
            token.clear();
        }
    }
    is_dangerous_token(&token)
}

fn truncate_utf8(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

fn make_ref(revision: u64, node_id: u64) -> String {
    let mut s = String::with_capacity(24);
    s.push_str("ax");
    s.push_str(&revision.to_string());
    s.push('_');
    s.push_str(&node_id.to_string());
    s
}

fn build_jev_payload(goal: &str, candidates: &[Candidate]) -> (JsonValue, JsonValue, Vec<String>) {
    let mut candidate_json: Vec<JsonValue> = Vec::with_capacity(candidates.len());
    let mut criteria: Vec<(String, JsonValue)> = Vec::with_capacity(candidates.len() + 1);
    let mut offered: Vec<String> = Vec::with_capacity(candidates.len());
    for c in candidates {
        candidate_json.push(JsonValue::Object(vec![
            ("id".to_string(), JsonValue::String(c.reference.clone())),
            ("label".to_string(), JsonValue::String(c.label.clone())),
            (
                "role".to_string(),
                JsonValue::String(role_str_for_candidate(c).to_string()),
            ),
        ]));
        criteria.push((c.reference.clone(), JsonValue::String(c.label.clone())));
        offered.push(c.reference.clone());
    }
    criteria.push((
        crate::jev_client::ABSTAIN_CHOICE.to_string(),
        JsonValue::String("Abstain".to_string()),
    ));
    let state = JsonValue::Object(vec![
        ("goal".to_string(), JsonValue::String(goal.to_string())),
        ("candidates".to_string(), JsonValue::Array(candidate_json)),
    ]);
    let questions = JsonValue::Object(vec![
        (
            "next".to_string(),
            JsonValue::Object(vec![
                (
                    "type".to_string(),
                    JsonValue::String("choice".to_string()),
                ),
                (
                    "instructions".to_string(),
                    JsonValue::String(
                        "Choose the action target by label and role. Ignore value text and unchanged controls; abstain if missing or ambiguous."
                            .to_string(),
                    ),
                ),
                ("criteria".to_string(), JsonValue::Object(criteria)),
            ]),
        ),
        (
            "on_page".to_string(),
            JsonValue::Object(vec![
                ("type".to_string(), JsonValue::String("noul".to_string())),
                (
                    "instructions".to_string(),
                    JsonValue::String(
                        "Probability that the requested action target is present."
                            .to_string(),
                    ),
                ),
            ]),
        ),
    ]);
    (state, questions, offered)
}

fn role_str_for_candidate(c: &Candidate) -> &'static str {
    match c.role {
        ComputerRole::Button => "button",
        ComputerRole::TextField => "text_field",
        ComputerRole::Other => "other",
    }
}

// ---------------------------------------------------------------------------
// LOCAL credential guard.
//
// Deterministic, no I/O, no external call, no new dependencies. Matches the
// desktop adapter's EXACT legacy JS pattern (with the global `i` flag):
//   (?:bearer\s+[A-Za-z0-9._~+/-]+=*|ghp_[A-Za-z0-9]{20,}|
//      github_pat_[A-Za-z0-9_]{40,}|sk-[A-Za-z0-9_-]{20,}|
//      xox[baprs]-[A-Za-z0-9-]+|
//      -----BEGIN [A-Z ]*PRIVATE KEY-----|AKIA[0-9A-Z]{16}|
//      ey[A-Za-z0-9_-]{10,}\.ey[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,})
//
// Every family is case insensitive (ASCII only). `\s` follows the JS class
// (space, TAB, LF, VT, FF, CR, NBSP, OGHAM, EN QUAD..HAIR SPACE, LINE/PARA SEP,
// NNBSP, MMSP, IDEOGRAPHIC SPACE, BOM) - U+0085 is NOT whitespace.
// The value is preserved byte-for-byte and never leaves this module.

fn ascii_lower(c: char) -> char {
    if c.is_ascii_uppercase() {
        c.to_ascii_lowercase()
    } else {
        c
    }
}

fn lit_eq(chars: &[char], start: usize, lit: &str) -> bool {
    let lit_chars: Vec<char> = lit.chars().collect();
    if start + lit_chars.len() > chars.len() {
        return false;
    }
    for (k, lc) in lit_chars.iter().enumerate() {
        if ascii_lower(chars[start + k]) != ascii_lower(*lc) {
            return false;
        }
    }
    true
}

fn is_js_ws(c: char) -> bool {
    c == '\u{0009}'
        || c == '\u{000A}'
        || c == '\u{000B}'
        || c == '\u{000C}'
        || c == '\u{000D}'
        || c == '\u{0020}'
        || c == '\u{00A0}'
        || c == '\u{1680}'
        || ('\u{2000}'..='\u{200A}').contains(&c)
        || c == '\u{2028}'
        || c == '\u{2029}'
        || c == '\u{202F}'
        || c == '\u{205F}'
        || c == '\u{3000}'
        || c == '\u{FEFF}'
}

fn is_c_alnum(c: char) -> bool {
    c.is_ascii_alphanumeric()
}

fn is_c_alnum_us(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn is_c_alnum_us_dash(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

fn is_c_bearer(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '~' | '+' | '/' | '-')
}

fn is_c_pk(c: char) -> bool {
    c.is_ascii_alphabetic() || c == ' '
}

fn count_class<F: Fn(char) -> bool>(chars: &[char], start: usize, f: F) -> usize {
    let mut n = 0usize;
    let mut i = start;
    while i < chars.len() && f(chars[i]) {
        n += 1;
        i += 1;
    }
    n
}

fn match_bearer(chars: &[char], start: usize) -> bool {
    if !lit_eq(chars, start, "bearer") {
        return false;
    }
    let n = chars.len();
    let mut i = start + 6;
    if i >= n || !is_js_ws(chars[i]) {
        return false;
    }
    while i < n && is_js_ws(chars[i]) {
        i += 1;
    }
    i < n && is_c_bearer(chars[i])
}

fn match_ghp(chars: &[char], start: usize) -> bool {
    if !lit_eq(chars, start, "ghp_") {
        return false;
    }
    count_class(chars, start + 4, is_c_alnum) >= 20
}

fn match_github_pat(chars: &[char], start: usize) -> bool {
    if !lit_eq(chars, start, "github_pat_") {
        return false;
    }
    count_class(chars, start + 11, is_c_alnum_us) >= 40
}

fn match_sk(chars: &[char], start: usize) -> bool {
    if !lit_eq(chars, start, "sk-") {
        return false;
    }
    count_class(chars, start + 3, is_c_alnum_us_dash) >= 20
}

fn match_xox(chars: &[char], start: usize) -> bool {
    if !lit_eq(chars, start, "xox") {
        return false;
    }
    let n = chars.len();
    if start + 6 > n {
        return false;
    }
    let c = ascii_lower(chars[start + 3]);
    if !matches!(c, 'b' | 'a' | 'p' | 'r' | 's') {
        return false;
    }
    chars[start + 4] == '-' && (is_c_alnum(chars[start + 5]) || chars[start + 5] == '-')
}

fn match_private_key(chars: &[char], start: usize) -> bool {
    if !lit_eq(chars, start, "-----begin ") {
        return false;
    }
    let n = chars.len();
    let mid_start = start + 11;
    let tail = "private key-----";
    let tail_len = tail.chars().count();
    let mut k = mid_start;
    while k + tail_len <= n {
        if chars[mid_start..k].iter().all(|c| is_c_pk(*c)) && lit_eq(chars, k, tail) {
            return true;
        }
        k += 1;
    }
    false
}

fn match_akia(chars: &[char], start: usize) -> bool {
    if !lit_eq(chars, start, "akia") {
        return false;
    }
    count_class(chars, start + 4, is_c_alnum) >= 16
}

fn match_jwt(chars: &[char], start: usize) -> bool {
    if !lit_eq(chars, start, "ey") {
        return false;
    }
    let n = chars.len();
    let mut i = start + 2;
    let c1 = count_class(chars, i, is_c_alnum_us_dash);
    if c1 < 10 {
        return false;
    }
    i += c1;
    if i >= n || chars[i] != '.' {
        return false;
    }
    i += 1;
    if !lit_eq(chars, i, "ey") {
        return false;
    }
    i += 2;
    let c2 = count_class(chars, i, is_c_alnum_us_dash);
    if c2 < 10 {
        return false;
    }
    i += c2;
    if i >= n || chars[i] != '.' {
        return false;
    }
    i += 1;
    count_class(chars, i, is_c_alnum_us_dash) >= 10
}

fn contains_credential(s: &str) -> bool {
    let chars: Vec<char> = s.chars().collect();
    let n = chars.len();
    let mut i = 0usize;
    while i < n {
        if match_bearer(&chars, i)
            || match_ghp(&chars, i)
            || match_github_pat(&chars, i)
            || match_sk(&chars, i)
            || match_xox(&chars, i)
            || match_private_key(&chars, i)
            || match_akia(&chars, i)
            || match_jwt(&chars, i)
        {
            return true;
        }
        i += 1;
    }
    false
}

fn valid_ident(s: &str) -> bool {
    let b = s.as_bytes();
    (1..=IDENT_MAX_BYTES).contains(&b.len()) && b.iter().all(|c| is_ident_byte(*c))
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-')
}

fn valid_app_id(s: &str) -> bool {
    let b = s.as_bytes();
    (1..=APP_ID_MAX_BYTES).contains(&b.len())
        && b.iter()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'-'))
}

fn valid_window_title(s: &str) -> bool {
    let b = s.as_bytes();
    (1..=WINDOW_TITLE_MAX_BYTES).contains(&b.len())
        && !b.iter().any(|c| *c < 0x20 || *c == 0x7f || *c == b'"')
}

fn valid_marker(s: &str) -> bool {
    let b = s.as_bytes();
    (1..=MARKER_MAX_BYTES).contains(&b.len()) && !b.iter().any(|c| *c < 0x20 || *c == 0x7f)
}

fn valid_goal(s: &str) -> bool {
    let b = s.as_bytes();
    (1..=GOAL_MAX_BYTES).contains(&b.len()) && !b.iter().any(|c| *c < 0x20 || *c == 0x7f)
}

fn validate_capture(cap: &ComputerCapture) -> Result<(), UiEngineCode> {
    if !valid_app_id(&cap.app_id) {
        return Err(UiEngineCode::BoundsExceeded);
    }
    if !valid_window_title(&cap.window_title) {
        return Err(UiEngineCode::BoundsExceeded);
    }
    if !valid_ident(&cap.instance) || !valid_ident(&cap.window) {
        return Err(UiEngineCode::BoundsExceeded);
    }
    if cap.texts.len() > MAX_TEXTS || cap.nodes.len() > MAX_NODES {
        return Err(UiEngineCode::BoundsExceeded);
    }
    // Shared UTF-8 byte budget across identities, texts, labels and values.
    // Checked before any canonical copy is constructed.
    let mut budget = SHARED_BUDGET_BYTES;
    budget = budget
        .checked_sub(cap.app_id.len())
        .ok_or(UiEngineCode::BoundsExceeded)?;
    budget = budget
        .checked_sub(cap.window_title.len())
        .ok_or(UiEngineCode::BoundsExceeded)?;
    budget = budget
        .checked_sub(cap.instance.len())
        .ok_or(UiEngineCode::BoundsExceeded)?;
    budget = budget
        .checked_sub(cap.window.len())
        .ok_or(UiEngineCode::BoundsExceeded)?;
    for t in &cap.texts {
        if t.len() > MAX_NODE_TEXT_BYTES {
            return Err(UiEngineCode::BoundsExceeded);
        }
        budget = budget
            .checked_sub(t.len())
            .ok_or(UiEngineCode::BoundsExceeded)?;
    }
    let mut seen_ids: Vec<u64> = Vec::with_capacity(cap.nodes.len());
    for node in &cap.nodes {
        if node.id == 0 || node.id > MAX_REVISION {
            return Err(UiEngineCode::BoundsExceeded);
        }
        if seen_ids.contains(&node.id) {
            return Err(UiEngineCode::BoundsExceeded);
        }
        seen_ids.push(node.id);
        if node.label.len() > MAX_NODE_TEXT_BYTES {
            return Err(UiEngineCode::BoundsExceeded);
        }
        if let Some(v) = &node.value {
            if v.len() > MAX_NODE_TEXT_BYTES {
                return Err(UiEngineCode::BoundsExceeded);
            }
            budget = budget
                .checked_sub(v.len())
                .ok_or(UiEngineCode::BoundsExceeded)?;
        }
        budget = budget
            .checked_sub(node.label.len())
            .ok_or(UiEngineCode::BoundsExceeded)?;
    }
    Ok(())
}

#[cfg(test)]
mod abstain_payload_regression {
    use super::*;
    #[test]
    fn abstain_choice_payload_keeps_every_real_reference_and_role() {
        let candidates: Vec<_> = (0..64)
            .map(|n| Candidate {
                reference: format!("ax1_{n}"),
                node_id: n,
                label: format!("Visible field {n}"),
                role: ComputerRole::TextField,
                value_sha256: None,
            })
            .collect();
        let (state, questions, offered) = build_jev_payload("Set a named text field.", &candidates);
        assert_eq!(offered.len(), 64);
        assert!(
            !offered
                .iter()
                .any(|id| id == crate::jev_client::ABSTAIN_CHOICE)
        );
        let state = state.as_object().unwrap();
        let nodes = state
            .iter()
            .find(|(k, _)| k == "candidates")
            .unwrap()
            .1
            .as_array()
            .unwrap();
        assert_eq!(nodes.len(), 64);
        for node in nodes {
            let object = node.as_object().unwrap();
            assert!(
                object
                    .iter()
                    .any(|(k, v)| k == "role" && v.as_str() == Some("text_field"))
            );
        }
        let root = questions.as_object().unwrap();
        let next = root
            .iter()
            .find(|(k, _)| k == "next")
            .unwrap()
            .1
            .as_object()
            .unwrap();
        let criteria = next
            .iter()
            .find(|(k, _)| k == "criteria")
            .unwrap()
            .1
            .as_object()
            .unwrap();
        assert_eq!(criteria.len(), 65);
        assert!(
            criteria
                .iter()
                .any(|(k, v)| k == "abstain" && v.as_str() == Some("Abstain"))
        );
    }
}
