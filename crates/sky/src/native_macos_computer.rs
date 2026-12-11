// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

//! Real native macOS Accessibility (AX) [`ComputerBackend`] implementation.
//!
//! The public backend carries only safe, `Send` state: the validated
//! configuration, the derived local scope strings, and an optional handle to a
//! single background worker thread. Every `CF*` and `AX*` object lives on that
//! worker thread only; it is created, used, and released there, and it is never
//! moved out through an integer or pointer or via an unsound `Send` impl.
//!
//! `app_id` identifies the executable *path* (`exe-` + SHA-256 of the UTF-8
//! executable string). It is **not** a cryptographic executable integrity
//! check and it is **not** a verified bundle identifier.
//!
//! The backend is an exact OS binding: it is not, by itself, Jev, policy, or
//! OS containment. An OS action is not an atomic transaction; state may change
//! between capture and act, and an already-issued AX action may complete even
//! if the caller times out. On timeout/cancel the backend is poisoned, the
//! worker's authority is revoked, and the caller can release the UI handler.
//! The retired worker releases its CF objects on its own thread as soon as the
//! in-flight OS call returns. An ordinary close joins the worker.

#![allow(non_camel_case_types, non_upper_case_globals)]

use crate::native_computer_engine::{
    ComputerAction, ComputerBackend, ComputerBinding, ComputerCapture,
};
#[cfg(target_os = "macos")]
use crate::native_computer_engine::{ComputerNode, ComputerRole, computer_capture_fingerprint};
use crate::sha256;
use crate::ui_host::UiEngineCode;
#[cfg(target_os = "macos")]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

#[cfg(target_os = "macos")]
mod limits {
    pub(super) const MAX_TRAVERSAL_VISITED: usize = 256;
    pub(super) const MAX_TRAVERSAL_DEPTH: usize = 16;
    pub(super) const MAX_CHILDREN_PER_NODE: usize = 128;
    pub(super) const MAX_CONTROLS: usize = 128;
    pub(super) const MAX_TEXTS: usize = 128;
    pub(super) const MAX_TEXT_BYTES: usize = 4096;
    pub(super) const MAX_UTF16_UNITS: usize = 4096;
    pub(super) const MAX_SHARED_BUDGET: usize = 65_536;
    pub(super) const MAX_VALUE_BYTES: usize = 2000;
    pub(super) const MAX_ACTION_NAMES: usize = 16;
    pub(super) const MAX_WINDOWS: usize = 32;
    pub(super) const MAX_JS_SAFE_ID: u64 = 9_007_199_254_740_991;
    pub(super) const MAX_SCOPE_IDENT_BYTES: usize = 128;
    pub(super) const MAX_APP_ID_BYTES: usize = 256;
    pub(super) const MAX_WINDOW_TITLE_BYTES: usize = 160;
    pub(super) const MAX_FINGERPRINT_BYTES: usize = 128;
    pub(super) const MAX_HASH_HEX_BYTES: usize = 128;
}
#[cfg(target_os = "macos")]
use limits::{
    MAX_ACTION_NAMES, MAX_APP_ID_BYTES, MAX_CHILDREN_PER_NODE, MAX_CONTROLS, MAX_FINGERPRINT_BYTES,
    MAX_HASH_HEX_BYTES, MAX_JS_SAFE_ID, MAX_SCOPE_IDENT_BYTES, MAX_SHARED_BUDGET, MAX_TEXT_BYTES,
    MAX_TEXTS, MAX_TRAVERSAL_DEPTH, MAX_TRAVERSAL_VISITED, MAX_UTF16_UNITS, MAX_VALUE_BYTES,
    MAX_WINDOW_TITLE_BYTES, MAX_WINDOWS,
};
const MAX_TITLE_BYTES: usize = 160;
const MAX_EXEC_BYTES: usize = 4096;

/// Constructor configuration for [`MacComputerBackend`].
pub struct MacComputerConfig {
    /// Target process id (`1..=i32::MAX`).
    pub pid: u32,
    /// Absolute executable path (leading `/`, `1..=4096` UTF-8 bytes, no
    /// ASCII controls / NUL / DEL).
    pub executable: String,
    /// Process start time, whole seconds (`> 0`).
    pub start_seconds: u64,
    /// Process start time, microseconds (`< 1_000_000`).
    pub start_microseconds: u64,
    /// Exact window title (`1..=160` UTF-8 bytes, no ASCII controls / DEL /
    /// `"`).
    pub window_title: String,
}

/// Local trusted scope produced by [`MacComputerBackend::scope`].
pub struct MacComputerScope {
    /// `"exe-"` + SHA-256 hex of the configured executable UTF-8 string.
    pub app_id: String,
    /// `"pid-{pid}-{sec}-{usec}"`.
    pub instance: String,
    /// Opaque runtime-unique window nonce (locale-trusted, ASCII safe set).
    pub window: String,
    /// Exact configured window title.
    pub window_title: String,
}

/// Real native macOS Accessibility [`ComputerBackend`].
///
/// All `CF` / `AX` objects are confined to one worker thread constructed
/// lazily at first capture; the public struct itself carries no pointers.
pub struct MacComputerBackend {
    config: MacComputerConfig,
    app_id: String,
    instance: String,
    window: String,
    #[cfg(target_os = "macos")]
    worker: Option<Worker>,
    #[cfg(target_os = "macos")]
    capture_ready: bool,
    #[cfg(target_os = "macos")]
    poisoned: bool,
}

static WINDOW_NONCE_COUNTER: AtomicU64 = AtomicU64::new(0);

fn make_window_id() -> String {
    let n = WINDOW_NONCE_COUNTER.fetch_add(1, Ordering::SeqCst);
    let dur = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or(Duration::from_secs(0));
    format!("window-{}-{}-{}", dur.as_secs(), dur.subsec_nanos(), n)
}

impl MacComputerConfig {
    fn validate(&self) -> Result<(), UiEngineCode> {
        if self.pid == 0 || self.pid > i32::MAX as u32 {
            return Err(UiEngineCode::BackendUnavailable);
        }
        if !self.executable.starts_with('/') {
            return Err(UiEngineCode::BackendUnavailable);
        }
        if self.executable.is_empty() || self.executable.len() > MAX_EXEC_BYTES {
            return Err(UiEngineCode::BackendUnavailable);
        }
        for b in self.executable.bytes() {
            if b < 0x20 || b == 0x7F {
                return Err(UiEngineCode::BackendUnavailable);
            }
        }
        if self.start_seconds == 0 {
            return Err(UiEngineCode::BackendUnavailable);
        }
        if self.start_microseconds >= 1_000_000 {
            return Err(UiEngineCode::BackendUnavailable);
        }
        if self.window_title.is_empty() || self.window_title.len() > MAX_TITLE_BYTES {
            return Err(UiEngineCode::BackendUnavailable);
        }
        for b in self.window_title.bytes() {
            if b < 0x20 || b == 0x7F || b == b'"' {
                return Err(UiEngineCode::BackendUnavailable);
            }
        }
        Ok(())
    }
}

impl MacComputerBackend {
    /// Construct a backend handle. No AX / proc / thread work occurs here.
    pub fn new(config: MacComputerConfig) -> Result<Self, UiEngineCode> {
        config.validate()?;
        let app_id = format!("exe-{}", sha256::hex(config.executable.as_bytes()));
        let instance = format!(
            "pid-{}-{}-{}",
            config.pid, config.start_seconds, config.start_microseconds
        );
        let window = make_window_id();

        #[cfg(target_os = "macos")]
        {
            Ok(MacComputerBackend {
                config,
                app_id,
                instance,
                window,
                worker: None,
                capture_ready: false,
                poisoned: false,
            })
        }

        #[cfg(not(target_os = "macos"))]
        {
            let _ = (app_id, instance, window, &config);
            Err(UiEngineCode::BackendUnavailable)
        }
    }

    /// Return the local trusted scope. Never includes diagnostic output.
    pub fn scope(&self) -> MacComputerScope {
        MacComputerScope {
            app_id: self.app_id.clone(),
            instance: self.instance.clone(),
            window: self.window.clone(),
            window_title: self.config.window_title.clone(),
        }
    }
}

/// Returns whether the current process is trusted for Accessibility control.
///
/// Only `AXIsProcessTrusted()` is called; no option flags, no user-visible
/// prompt, no filesystem probe. On non-macOS this returns `false`.
pub fn accessibility_trusted() -> bool {
    #[cfg(target_os = "macos")]
    {
        // SAFETY: AXIsProcessTrusted is a pure query with no out-parameters.
        unsafe { ffi::AXIsProcessTrusted() != 0 }
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

#[cfg(target_os = "macos")]
impl MacComputerBackend {
    fn ensure_worker(&mut self) -> Result<(), UiEngineCode> {
        if self.worker.is_some() {
            return Ok(());
        }
        let w = Worker::spawn(WorkerParams {
            pid: self.config.pid,
            executable: self.config.executable.clone(),
            start_seconds: self.config.start_seconds,
            start_microseconds: self.config.start_microseconds,
            window_title: self.config.window_title.clone(),
            app_id: self.app_id.clone(),
            instance: self.instance.clone(),
            window_scope: self.window.clone(),
        })?;
        self.worker = Some(w);
        Ok(())
    }

    fn poison_and_close(&mut self) {
        self.poisoned = true;
        self.capture_ready = false;
        if let Some(worker) = self.worker.take() {
            worker.retire();
        }
    }
}

impl Drop for MacComputerBackend {
    fn drop(&mut self) {
        self.close();
    }
}

impl ComputerBackend for MacComputerBackend {
    fn capture(
        &mut self,
        deadline: Instant,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<ComputerCapture, UiEngineCode> {
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (deadline, cancelled, &self);
            return Err(UiEngineCode::BackendUnavailable);
        }

        #[cfg(target_os = "macos")]
        {
            if self.poisoned {
                return Err(UiEngineCode::BackendUnavailable);
            }
            if cancelled() || Instant::now() >= deadline {
                self.poison_and_close();
                return Err(UiEngineCode::Expired);
            }
            // Revoke any previously granted capture authority at the start of
            // every capture attempt. It stays revoked on failure.
            self.capture_ready = false;
            if let Err(e) = self.ensure_worker() {
                self.poison_and_close();
                return Err(e);
            }
            {
                let worker = match self.worker.as_mut() {
                    Some(w) => w,
                    None => return Err(UiEngineCode::BackendUnavailable),
                };
                if worker
                    .cmd_tx
                    .try_send(Command::Capture { deadline })
                    .is_err()
                {
                    self.poison_and_close();
                    return Err(UiEngineCode::BackendUnavailable);
                }
            }
            let poll = Duration::from_millis(50);
            loop {
                if cancelled() {
                    self.poison_and_close();
                    return Err(UiEngineCode::Expired);
                }
                let now = Instant::now();
                if now >= deadline {
                    self.poison_and_close();
                    return Err(UiEngineCode::Expired);
                }
                let remaining = (deadline - now).min(poll);
                let res = {
                    let worker = match self.worker.as_mut() {
                        Some(w) => w,
                        None => return Err(UiEngineCode::BackendUnavailable),
                    };
                    worker.res_rx.recv_timeout(remaining)
                };
                match res {
                    Ok(ResMsg::Capture(r)) => {
                        // Recheck caller callback and absolute deadline BEFORE
                        // surfacing success. A late success is not success.
                        if cancelled() || Instant::now() >= deadline {
                            self.poison_and_close();
                            return Err(UiEngineCode::Expired);
                        }
                        match r {
                            Ok(cap) => {
                                self.capture_ready = true;
                                return Ok(cap);
                            }
                            Err(e) => {
                                self.capture_ready = false;
                                return Err(e);
                            }
                        }
                    }
                    Ok(ResMsg::Act(_)) => {
                        self.poison_and_close();
                        return Err(UiEngineCode::BackendUnavailable);
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                        self.poison_and_close();
                        return Err(UiEngineCode::BackendUnavailable);
                    }
                }
            }
        }
    }

    fn act(
        &mut self,
        binding: &ComputerBinding,
        action: ComputerAction,
        value: Option<&str>,
        deadline: Instant,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<bool, UiEngineCode> {
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (binding, action, value, deadline, cancelled, &self);
            return Err(UiEngineCode::BackendUnavailable);
        }

        #[cfg(target_os = "macos")]
        {
            if self.poisoned {
                return Err(UiEngineCode::BackendUnavailable);
            }
            if cancelled() || Instant::now() >= deadline {
                self.poison_and_close();
                return Err(UiEngineCode::Expired);
            }
            if self.worker.is_none() {
                return Err(UiEngineCode::Denied);
            }
            // Every act attempt consumes the public capture authority BEFORE
            // any caller-shape validation or IO, including invalid or expired
            // attempts. The local flag is never reset except by a new
            // successful capture.
            if !self.capture_ready {
                return Err(UiEngineCode::Denied);
            }
            self.capture_ready = false;

            // Validate caller-supplied string lengths and id shape before we
            // clone anything into the bounded worker channel.
            if binding.app_id.len() > MAX_APP_ID_BYTES
                || binding.instance.len() > MAX_SCOPE_IDENT_BYTES
                || binding.window.len() > MAX_SCOPE_IDENT_BYTES
                || binding.window_title.len() > MAX_WINDOW_TITLE_BYTES
                || binding.fingerprint.len() > MAX_FINGERPRINT_BYTES
            {
                self.revoke_worker_grant(deadline, cancelled)?;
                return Err(UiEngineCode::Denied);
            }
            if let Some(vs) = binding.value_sha256.as_ref()
                && vs.len() > MAX_HASH_HEX_BYTES
            {
                self.revoke_worker_grant(deadline, cancelled)?;
                return Err(UiEngineCode::Denied);
            }
            if binding.node_id == 0 || binding.node_id > MAX_JS_SAFE_ID {
                self.revoke_worker_grant(deadline, cancelled)?;
                return Err(UiEngineCode::Denied);
            }
            match action {
                ComputerAction::Click => {
                    if value.is_some() {
                        self.revoke_worker_grant(deadline, cancelled)?;
                        return Err(UiEngineCode::Denied);
                    }
                }
                ComputerAction::SetValue => {
                    let v = match value {
                        Some(v) => v,
                        None => {
                            self.revoke_worker_grant(deadline, cancelled)?;
                            return Err(UiEngineCode::Denied);
                        }
                    };
                    if v.is_empty() || v.len() > MAX_VALUE_BYTES {
                        self.revoke_worker_grant(deadline, cancelled)?;
                        return Err(UiEngineCode::Denied);
                    }
                    for b in v.bytes() {
                        if b == b'\t' {
                            continue;
                        }
                        if b < 0x20 || b == 0x7F {
                            self.revoke_worker_grant(deadline, cancelled)?;
                            return Err(UiEngineCode::Denied);
                        }
                    }
                }
            }

            let binding_data = BindingData {
                app_id: binding.app_id.clone(),
                window_title: binding.window_title.clone(),
                instance: binding.instance.clone(),
                window: binding.window.clone(),
                node_id: binding.node_id,
                fingerprint: binding.fingerprint.clone(),
                value_sha256: binding.value_sha256.clone(),
            };
            let value_owned = value.map(|s| s.to_string());
            {
                let worker = match self.worker.as_mut() {
                    Some(w) => w,
                    None => return Err(UiEngineCode::BackendUnavailable),
                };
                if worker
                    .cmd_tx
                    .try_send(Command::Act {
                        binding: binding_data,
                        action,
                        value: value_owned,
                        deadline,
                    })
                    .is_err()
                {
                    self.poison_and_close();
                    return Err(UiEngineCode::BackendUnavailable);
                }
            }
            let poll = Duration::from_millis(50);
            loop {
                if cancelled() {
                    self.poison_and_close();
                    return Err(UiEngineCode::Expired);
                }
                let now = Instant::now();
                if now >= deadline {
                    self.poison_and_close();
                    return Err(UiEngineCode::Expired);
                }
                let remaining = (deadline - now).min(poll);
                let res = {
                    let worker = match self.worker.as_mut() {
                        Some(w) => w,
                        None => return Err(UiEngineCode::BackendUnavailable),
                    };
                    worker.res_rx.recv_timeout(remaining)
                };
                match res {
                    Ok(ResMsg::Act(r)) => {
                        if cancelled() || Instant::now() >= deadline {
                            self.poison_and_close();
                            return Err(UiEngineCode::Expired);
                        }
                        return r;
                    }
                    Ok(ResMsg::Capture(_)) => {
                        self.poison_and_close();
                        return Err(UiEngineCode::BackendUnavailable);
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                        self.poison_and_close();
                        return Err(UiEngineCode::BackendUnavailable);
                    }
                }
            }
        }
    }

    fn close(&mut self) {
        #[cfg(target_os = "macos")]
        {
            self.poisoned = true;
            self.capture_ready = false;
            drop(self.worker.take());
        }
    }
}

#[cfg(target_os = "macos")]
impl MacComputerBackend {
    /// Synchronously ask the worker to drop any pending capture grant without
    /// performing any action. Used when local shape validation rejects an act
    /// request after the public authority has already been consumed.
    fn revoke_worker_grant(
        &mut self,
        deadline: Instant,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<(), UiEngineCode> {
        if cancelled() || Instant::now() >= deadline {
            self.poison_and_close();
            return Err(UiEngineCode::Expired);
        }
        {
            let worker = match self.worker.as_mut() {
                Some(w) => w,
                None => return Ok(()),
            };
            if worker.cmd_tx.try_send(Command::Revoke).is_err() {
                self.poison_and_close();
                return Err(UiEngineCode::BackendUnavailable);
            }
        }
        let poll = Duration::from_millis(50);
        loop {
            if cancelled() {
                self.poison_and_close();
                return Err(UiEngineCode::Expired);
            }
            let now = Instant::now();
            if now >= deadline {
                self.poison_and_close();
                return Err(UiEngineCode::Expired);
            }
            let remaining = (deadline - now).min(poll);
            let res = {
                let worker = match self.worker.as_mut() {
                    Some(w) => w,
                    None => return Ok(()),
                };
                worker.res_rx.recv_timeout(remaining)
            };
            match res {
                Ok(ResMsg::Act(_)) => return Ok(()),
                Ok(ResMsg::Capture(_)) => {
                    self.poison_and_close();
                    return Err(UiEngineCode::BackendUnavailable);
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    self.poison_and_close();
                    return Err(UiEngineCode::BackendUnavailable);
                }
            }
        }
    }
}

/* ---------------- macOS-only implementation ---------------- */

#[cfg(target_os = "macos")]
mod accessibility;
#[cfg(target_os = "macos")]
mod ffi;
#[cfg(target_os = "macos")]
mod tree;
#[cfg(target_os = "macos")]
mod worker;
#[cfg(target_os = "macos")]
use worker::worker_main;
#[cfg(target_os = "macos")]
struct WorkerParams {
    pid: u32,
    executable: String,
    start_seconds: u64,
    start_microseconds: u64,
    window_title: String,
    app_id: String,
    instance: String,
    window_scope: String,
}

#[cfg(target_os = "macos")]
enum Command {
    Capture {
        deadline: Instant,
    },
    Act {
        binding: BindingData,
        action: ComputerAction,
        value: Option<String>,
        deadline: Instant,
    },
    Revoke,
    Close,
}

#[cfg(target_os = "macos")]
enum ResMsg {
    Capture(Result<ComputerCapture, UiEngineCode>),
    Act(Result<bool, UiEngineCode>),
}

#[cfg(target_os = "macos")]
struct BindingData {
    app_id: String,
    window_title: String,
    instance: String,
    window: String,
    node_id: u64,
    fingerprint: String,
    value_sha256: Option<String>,
}

#[cfg(target_os = "macos")]
struct Worker {
    cmd_tx: std::sync::mpsc::SyncSender<Command>,
    res_rx: std::sync::mpsc::Receiver<ResMsg>,
    join: Option<std::thread::JoinHandle<()>>,
    cancel: std::sync::Arc<AtomicBool>,
}

#[cfg(target_os = "macos")]
impl Worker {
    fn spawn(params: WorkerParams) -> Result<Self, UiEngineCode> {
        let (cmd_tx, cmd_rx) = std::sync::mpsc::sync_channel::<Command>(1);
        let (res_tx, res_rx) = std::sync::mpsc::sync_channel::<ResMsg>(1);
        let cancel = std::sync::Arc::new(AtomicBool::new(false));
        let cancel_worker = std::sync::Arc::clone(&cancel);
        let join = std::thread::Builder::new()
            .name("mac-computer-ax".to_string())
            .spawn(move || worker_main(cmd_rx, res_tx, cancel_worker, params))
            .map_err(|_| UiEngineCode::BackendUnavailable)?;
        Ok(Worker {
            cmd_tx,
            res_rx,
            join: Some(join),
            cancel,
        })
    }

    fn request_stop(&self) {
        self.cancel.store(true, Ordering::SeqCst);
        let _ = self.cmd_tx.try_send(Command::Close);
    }

    fn retire(mut self) {
        self.request_stop();
        // An AX message may already be in flight. Its permanently revoked
        // worker owns all native references and checks cancellation before
        // issuing any further action. Dropping the handle detaches the thread.
        drop(self.join.take());
    }
}

#[cfg(target_os = "macos")]
impl Drop for Worker {
    fn drop(&mut self) {
        if let Some(handle) = self.join.take() {
            self.request_stop();
            let _ = handle.join();
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
mod accessibility_regressions {
    use super::tree::control_and_label_visible;
    use super::*;

    use super::accessibility::{OpCtx, Rect};

    use std::sync::{Arc, mpsc};

    #[test]
    fn sibling_label_and_control_must_both_fit_the_visible_container() {
        let window = Rect {
            x: 0.0,
            y: 0.0,
            w: 400.0,
            h: 200.0,
        };
        let row = Rect {
            x: 20.0,
            y: 50.0,
            w: 320.0,
            h: 40.0,
        };
        let field = Rect {
            x: 120.0,
            y: 60.0,
            w: 200.0,
            h: 20.0,
        };
        let label = Rect {
            x: 30.0,
            y: 60.0,
            w: 80.0,
            h: 20.0,
        };
        let viewport = row.intersect(&window);
        assert!(control_and_label_visible(viewport, field, label));
        assert!(!control_and_label_visible(
            viewport,
            field,
            Rect { x: 10.0, ..label }
        ));
        assert!(!control_and_label_visible(
            viewport,
            Rect { x: 300.0, ..field },
            label
        ));
    }

    #[test]
    fn cancelled_capture_releases_handler_while_the_worker_is_still_blocked() {
        let mut backend = MacComputerBackend::new(MacComputerConfig {
            pid: 1,
            executable: "/fixture".into(),
            start_seconds: 1,
            start_microseconds: 0,
            window_title: "Fixture".into(),
        })
        .unwrap();
        let (cmd_tx, cmd_rx) = mpsc::sync_channel(1);
        let (res_tx, res_rx) = mpsc::sync_channel(1);
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let (retired_tx, retired_rx) = mpsc::channel();
        let revoked = Arc::new(AtomicBool::new(false));
        let flag = revoked.clone();
        let join = std::thread::spawn(move || {
            let Ok(Command::Capture { deadline }) = cmd_rx.recv() else {
                panic!("expected capture")
            };
            entered_tx.send(()).unwrap();
            release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            let now_revoked = OpCtx {
                deadline,
                cancel: &flag,
            }
            .check()
            .err();
            drop(res_tx);
            retired_tx.send(now_revoked).unwrap();
        });
        backend.worker = Some(Worker {
            cmd_tx,
            res_rx,
            join: Some(join),
            cancel: revoked.clone(),
        });

        let cancelled = Arc::new(AtomicBool::new(false));
        let caller_flag = cancelled.clone();
        let (returned_tx, returned_rx) = mpsc::channel();
        let handler = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(10);
            let result = backend
                .capture(deadline, &|| caller_flag.load(Ordering::Acquire))
                .err();
            let next = backend.capture(deadline, &|| false).err();
            returned_tx.send((result, next)).unwrap();
        });
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        cancelled.store(true, Ordering::Release);
        let returned = returned_rx.recv_timeout(Duration::from_secs(1));
        let revoked_before_release = revoked.load(Ordering::SeqCst);
        release_tx.send(()).unwrap();
        handler.join().unwrap();
        assert_eq!(
            returned.unwrap(),
            (
                Some(UiEngineCode::Expired),
                Some(UiEngineCode::BackendUnavailable)
            )
        );
        assert!(revoked_before_release);
        assert_eq!(
            retired_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            Some(UiEngineCode::Expired)
        );
    }
}
