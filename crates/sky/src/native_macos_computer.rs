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
    computer_capture_fingerprint, ComputerAction, ComputerBackend, ComputerBinding,
    ComputerCapture, ComputerNode, ComputerRole,
};
use crate::sha256;
use crate::ui_host::UiEngineCode;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

const MAX_TRAVERSAL_VISITED: usize = 256;
const MAX_TRAVERSAL_DEPTH: usize = 16;
const MAX_CHILDREN_PER_NODE: usize = 128;
const MAX_CONTROLS: usize = 128;
const MAX_TEXTS: usize = 128;
const MAX_TEXT_BYTES: usize = 4096;
const MAX_UTF16_UNITS: usize = 4096;
const MAX_SHARED_BUDGET: usize = 65_536;
const MAX_VALUE_BYTES: usize = 2000;
const MAX_ACTION_NAMES: usize = 16;
const MAX_WINDOWS: usize = 32;
const MAX_TITLE_BYTES: usize = 160;
const MAX_EXEC_BYTES: usize = 4096;
const MAX_JS_SAFE_ID: u64 = 9_007_199_254_740_991;
const MAX_SCOPE_IDENT_BYTES: usize = 128;
const MAX_APP_ID_BYTES: usize = 256;
const MAX_WINDOW_TITLE_BYTES: usize = 160;
const MAX_FINGERPRINT_BYTES: usize = 128;
const MAX_HASH_HEX_BYTES: usize = 128;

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
        return unsafe { ffi::AXIsProcessTrusted() != 0 };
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
            if let Some(vs) = binding.value_sha256.as_ref() {
                if vs.len() > MAX_HASH_HEX_BYTES {
                    self.revoke_worker_grant(deadline, cancelled)?;
                    return Err(UiEngineCode::Denied);
                }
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
mod ffi {
    use std::ffi::c_void;

    pub type CFTypeRef = *const c_void;
    pub type CFAllocatorRef = *const c_void;
    pub type CFIndex = isize;
    pub type CFTypeID = usize;
    pub type CFBooleanRef = CFTypeRef;
    pub type CFStringRef = CFTypeRef;
    pub type CFArrayRef = CFTypeRef;
    pub type AXUIElementRef = CFTypeRef;
    pub type AXValueRef = CFTypeRef;
    pub type AXError = i32;
    pub type pid_t = i32;
    pub type UInt8 = u8;
    pub type Boolean = u8;
    pub type CFStringEncoding = u32;

    pub const CF_STRING_ENCODING_UTF8: CFStringEncoding = 0x0800_0100;

    pub const AX_VALUE_CGPOINT_TYPE: i32 = 1;
    pub const AX_VALUE_CGSIZE_TYPE: i32 = 2;

    pub const K_AX_ERROR_SUCCESS: AXError = 0;
    pub const K_AX_ERROR_ATTRIBUTE_UNSUPPORTED: AXError = -25205;
    pub const K_AX_ERROR_ACTION_UNSUPPORTED: AXError = -25206;
    pub const K_AX_ERROR_APIDISABLED: AXError = -25211;
    pub const K_AX_ERROR_NOVALUE: AXError = -25212;
    pub const K_AX_ERROR_INVALIDUIELEMENT: AXError = -25202;

    pub const PROC_PIDTBSDINFO: i32 = 3;
    pub const PROC_PIDPATHINFO_MAXSIZE: u32 = 4096;
    pub const PROC_BSDINFO_SIZE: i32 = 136;

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct CFRange {
        pub location: CFIndex,
        pub length: CFIndex,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct CGPoint {
        pub x: f64,
        pub y: f64,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct CGSize {
        pub width: f64,
        pub height: f64,
    }

    #[repr(C)]
    pub struct ProcBsdInfo {
        pub pbi_flags: u32,
        pub pbi_status: u32,
        pub pbi_xstatus: u32,
        pub pbi_pid: u32,
        pub pbi_ppid: u32,
        pub pbi_uid: u32,
        pub pbi_gid: u32,
        pub pbi_ruid: u32,
        pub pbi_rgid: u32,
        pub pbi_svuid: u32,
        pub pbi_svgid: u32,
        pub rfu_1: u32,
        pub pbi_comm: [u8; 16],
        pub pbi_name: [u8; 32],
        pub pbi_nfiles: u32,
        pub pbi_pgid: u32,
        pub pbi_pjobc: u32,
        pub e_tdev: u32,
        pub e_tpgid: u32,
        pub pbi_nice: i32,
        pub pbi_start_tvsec: u64,
        pub pbi_start_tvusec: u64,
    }

    const _: () = {
        assert!(std::mem::size_of::<ProcBsdInfo>() == 136);
        assert!(std::mem::align_of::<ProcBsdInfo>() == 8);
        assert!(std::mem::size_of::<CFRange>() == 16);
        assert!(std::mem::size_of::<CGPoint>() == 16);
        assert!(std::mem::size_of::<CGSize>() == 16);
    };

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        pub fn CFGetTypeID(cf: CFTypeRef) -> CFTypeID;
        pub fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
        pub fn CFRelease(cf: CFTypeRef);
        pub fn CFEqual(a: CFTypeRef, b: CFTypeRef) -> Boolean;

        pub fn CFArrayGetTypeID() -> CFTypeID;
        pub fn CFArrayGetCount(a: CFArrayRef) -> CFIndex;
        pub fn CFArrayGetValueAtIndex(a: CFArrayRef, idx: CFIndex) -> *const c_void;

        pub fn CFStringGetTypeID() -> CFTypeID;
        pub fn CFStringGetLength(s: CFStringRef) -> CFIndex;
        pub fn CFStringGetBytes(
            s: CFStringRef,
            r: CFRange,
            enc: CFStringEncoding,
            loss: UInt8,
            ext: Boolean,
            buf: *mut UInt8,
            max: CFIndex,
            used: *mut CFIndex,
        ) -> CFIndex;
        pub fn CFStringCreateWithBytes(
            alloc: CFAllocatorRef,
            bytes: *const UInt8,
            n: CFIndex,
            enc: CFStringEncoding,
            ext: Boolean,
        ) -> CFStringRef;

        pub fn CFBooleanGetTypeID() -> CFTypeID;
        pub fn CFBooleanGetValue(b: CFBooleanRef) -> Boolean;
    }

    #[link(name = "ApplicationServices", kind = "framework")]
    unsafe extern "C" {
        pub fn AXIsProcessTrusted() -> Boolean;
        pub fn AXUIElementGetTypeID() -> CFTypeID;
        pub fn AXUIElementCreateApplication(pid: pid_t) -> AXUIElementRef;
        pub fn AXUIElementGetPid(el: AXUIElementRef, pid: *mut pid_t) -> AXError;
        pub fn AXUIElementSetMessagingTimeout(el: AXUIElementRef, secs: f32) -> AXError;
        pub fn AXUIElementCopyAttributeValue(
            el: AXUIElementRef,
            attr: CFStringRef,
            out: *mut CFTypeRef,
        ) -> AXError;
        pub fn AXUIElementGetAttributeValueCount(
            el: AXUIElementRef,
            attr: CFStringRef,
            cnt: *mut CFIndex,
        ) -> AXError;
        pub fn AXUIElementCopyAttributeValues(
            el: AXUIElementRef,
            attr: CFStringRef,
            idx: CFIndex,
            max: CFIndex,
            out: *mut CFArrayRef,
        ) -> AXError;
        pub fn AXUIElementIsAttributeSettable(
            el: AXUIElementRef,
            attr: CFStringRef,
            settable: *mut Boolean,
        ) -> AXError;
        pub fn AXUIElementCopyActionNames(
            el: AXUIElementRef,
            out: *mut CFArrayRef,
        ) -> AXError;
        pub fn AXUIElementPerformAction(el: AXUIElementRef, action: CFStringRef) -> AXError;
        pub fn AXUIElementSetAttributeValue(
            el: AXUIElementRef,
            attr: CFStringRef,
            val: CFTypeRef,
        ) -> AXError;

        pub fn AXValueGetTypeID() -> CFTypeID;
        pub fn AXValueGetType(v: AXValueRef) -> i32;
        pub fn AXValueGetValue(v: AXValueRef, t: i32, ptr: *mut c_void) -> Boolean;
    }

    unsafe extern "C" {
        pub fn proc_pidinfo(
            pid: i32,
            flavor: i32,
            arg: u64,
            buf: *mut c_void,
            bufsize: i32,
        ) -> i32;
        pub fn proc_pidpath(pid: i32, buf: *mut c_void, bufsize: u32) -> i32;
        pub fn getuid() -> u32;
    }
}

#[cfg(target_os = "macos")]
struct RetainedCf {
    ptr: ffi::CFTypeRef,
}

#[cfg(target_os = "macos")]
impl RetainedCf {
    /// SAFETY: `ptr` must be a CF value already owned by the caller (Create
    /// Rule or a previous retain), or null.
    unsafe fn from_owned(ptr: ffi::CFTypeRef) -> Option<Self> {
        if ptr.is_null() {
            None
        } else {
            Some(RetainedCf { ptr })
        }
    }

    /// SAFETY: `ptr` must be a valid CF value (borrowed reference).
    unsafe fn from_borrowed(ptr: ffi::CFTypeRef) -> Option<Self> {
        if ptr.is_null() {
            return None;
        }
        // SAFETY: caller guarantees the pointer is a valid CF object; the
        // returned pointer is a retained, owned reference we now own.
        let r = unsafe { ffi::CFRetain(ptr) };
        if r.is_null() {
            None
        } else {
            Some(RetainedCf { ptr: r })
        }
    }

    fn ptr(&self) -> ffi::CFTypeRef {
        self.ptr
    }

    fn kind(&self) -> ffi::CFTypeID {
        // SAFETY: `self.ptr` is a live CF object we own.
        unsafe { ffi::CFGetTypeID(self.ptr) }
    }

    fn is_kind(&self, tid: ffi::CFTypeID) -> bool {
        self.kind() == tid
    }

    fn equal(&self, other: &RetainedCf) -> bool {
        // SAFETY: both pointers are live CF objects we own.
        unsafe { ffi::CFEqual(self.ptr, other.ptr) != 0 }
    }
}

#[cfg(target_os = "macos")]
impl Drop for RetainedCf {
    fn drop(&mut self) {
        // SAFETY: `self.ptr` is a non-null CF object we own and have not
        // released yet. There is exactly one release per RetainedCf.
        unsafe {
            ffi::CFRelease(self.ptr);
        }
    }
}

#[cfg(target_os = "macos")]
fn make_cfstring(s: &str) -> Result<RetainedCf, UiEngineCode> {
    let bytes = s.as_bytes();
    if bytes.len() > MAX_TEXT_BYTES {
        return Err(UiEngineCode::BoundsExceeded);
    }
    // SAFETY: inputs are local, non-null, correctly typed.
    let ptr = unsafe {
        ffi::CFStringCreateWithBytes(
            std::ptr::null(),
            bytes.as_ptr(),
            bytes.len() as ffi::CFIndex,
            ffi::CF_STRING_ENCODING_UTF8,
            0,
        )
    };
    // SAFETY: CFStringCreateWithBytes follows the Create Rule; on success we
    // own the returned reference and will release it via RetainedCf.
    unsafe { RetainedCf::from_owned(ptr) }.ok_or(UiEngineCode::BackendUnavailable)
}

#[cfg(target_os = "macos")]
fn set_ax_timeout_raw(el: &RetainedCf, deadline: Instant) -> Result<(), UiEngineCode> {
    let now = Instant::now();
    if now >= deadline {
        return Err(UiEngineCode::Expired);
    }
    let secs = (deadline - now).as_secs_f64();
    if !secs.is_finite() || secs <= 0.0 {
        return Err(UiEngineCode::Expired);
    }
    let secs = secs as f32;
    if !secs.is_finite() || secs <= 0.0 {
        return Err(UiEngineCode::Expired);
    }
    // SAFETY: `el` is a live AXUIElementRef we own; secs is strictly positive.
    let err = unsafe { ffi::AXUIElementSetMessagingTimeout(el.ptr(), secs) };
    if err != ffi::K_AX_ERROR_SUCCESS {
        return Err(UiEngineCode::BackendUnavailable);
    }
    Ok(())
}

#[cfg(target_os = "macos")]
#[derive(Clone, Copy)]
struct OpCtx<'a> {
    deadline: Instant,
    cancel: &'a AtomicBool,
}

#[cfg(target_os = "macos")]
impl<'a> OpCtx<'a> {
    fn check(&self) -> Result<(), UiEngineCode> {
        if self.cancel.load(Ordering::SeqCst) || Instant::now() >= self.deadline {
            Err(UiEngineCode::Expired)
        } else {
            Ok(())
        }
    }
}

#[cfg(target_os = "macos")]
fn map_ax_err(e: ffi::AXError) -> UiEngineCode {
    match e {
        ffi::K_AX_ERROR_INVALIDUIELEMENT => UiEngineCode::Stale,
        ffi::K_AX_ERROR_APIDISABLED => UiEngineCode::PermissionDenied,
        _ => UiEngineCode::BackendUnavailable,
    }
}

/// Set the AX messaging timeout for exactly this validated object to the
/// positive remaining original deadline; check the context before and after.
#[cfg(target_os = "macos")]
fn ax_begin(ctx: OpCtx<'_>, el: &RetainedCf) -> Result<(), UiEngineCode> {
    ctx.check()?;
    if !el.is_kind(unsafe { ffi::AXUIElementGetTypeID() }) {
        return Err(UiEngineCode::BackendUnavailable);
    }
    set_ax_timeout_raw(el, ctx.deadline)?;
    ctx.check()
}

#[cfg(target_os = "macos")]
fn copy_attr(
    ctx: OpCtx<'_>,
    el: &RetainedCf,
    attr: &RetainedCf,
) -> Result<Option<RetainedCf>, UiEngineCode> {
    if !attr.is_kind(unsafe { ffi::CFStringGetTypeID() }) {
        return Err(UiEngineCode::BackendUnavailable);
    }
    ax_begin(ctx, el)?;
    let mut out: ffi::CFTypeRef = std::ptr::null();
    // SAFETY: el, attr are live; out is a local out-parameter. Any non-null
    // result, on success or error, is a Create-Rule reference we own.
    let err = unsafe { ffi::AXUIElementCopyAttributeValue(el.ptr(), attr.ptr(), &mut out) };
    // SAFETY: on success the Create Rule transferred ownership of `out` to
    // us; on error a non-null out is still an owned reference to release.
    let owned = unsafe { RetainedCf::from_owned(out) };
    ctx.check()?;
    if err == ffi::K_AX_ERROR_ATTRIBUTE_UNSUPPORTED || err == ffi::K_AX_ERROR_NOVALUE {
        return Ok(None);
    }
    if err != ffi::K_AX_ERROR_SUCCESS {
        return Err(map_ax_err(err));
    }
    owned.map(Some).ok_or(UiEngineCode::BackendUnavailable)
}

#[cfg(target_os = "macos")]
fn get_bool_attr(
    ctx: OpCtx<'_>,
    el: &RetainedCf,
    attr: &RetainedCf,
) -> Result<Option<bool>, UiEngineCode> {
    let v = match copy_attr(ctx, el, attr)? {
        Some(v) => v,
        None => return Ok(None),
    };
    if !v.is_kind(unsafe { ffi::CFBooleanGetTypeID() }) {
        return Err(UiEngineCode::BackendUnavailable);
    }
    // SAFETY: v is a CFBoolean we own.
    let b = unsafe { ffi::CFBooleanGetValue(v.ptr()) };
    Ok(Some(b != 0))
}

#[cfg(target_os = "macos")]
fn cfstring_to_string(ctx: OpCtx<'_>, s: &RetainedCf) -> Result<String, UiEngineCode> {
    ctx.check()?;
    if !s.is_kind(unsafe { ffi::CFStringGetTypeID() }) {
        return Err(UiEngineCode::BackendUnavailable);
    }
    // SAFETY: s is a CFString we own.
    let len = unsafe { ffi::CFStringGetLength(s.ptr()) };
    ctx.check()?;
    if len < 0 {
        return Err(UiEngineCode::BackendUnavailable);
    }
    if len as usize > MAX_UTF16_UNITS {
        return Err(UiEngineCode::BoundsExceeded);
    }
    if len == 0 {
        return Ok(String::new());
    }
    let range = ffi::CFRange {
        location: 0,
        length: len,
    };
    let mut buf = vec![0u8; MAX_TEXT_BYTES];
    let mut used: ffi::CFIndex = 0;
    // SAFETY: buf is a caller-owned buffer of MAX_TEXT_BYTES; used is local.
    let got = unsafe {
        ffi::CFStringGetBytes(
            s.ptr(),
            range,
            ffi::CF_STRING_ENCODING_UTF8,
            0,
            0,
            buf.as_mut_ptr(),
            MAX_TEXT_BYTES as ffi::CFIndex,
            &mut used,
        )
    };
    ctx.check()?;
    if got != len {
        // Partial conversion: the output buffer was too small.
        return Err(UiEngineCode::BoundsExceeded);
    }
    if used < 0 || used as usize > MAX_TEXT_BYTES {
        return Err(UiEngineCode::BoundsExceeded);
    }
    buf.truncate(used as usize);
    String::from_utf8(buf).map_err(|_| UiEngineCode::BackendUnavailable)
}

#[cfg(target_os = "macos")]
fn get_string_attr(
    ctx: OpCtx<'_>,
    el: &RetainedCf,
    attr: &RetainedCf,
) -> Result<Option<String>, UiEngineCode> {
    let v = match copy_attr(ctx, el, attr)? {
        Some(v) => v,
        None => return Ok(None),
    };
    if !v.is_kind(unsafe { ffi::CFStringGetTypeID() }) {
        return Err(UiEngineCode::BackendUnavailable);
    }
    Ok(Some(cfstring_to_string(ctx, &v)?))
}

#[cfg(target_os = "macos")]
/// Classification of a successfully-read subrole string. Only these exact
/// strings are recognized; any other string is ineligible.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SubroleClass {
    Ordinary,
    Secure,
    CloseButton,
    ZoomButton,
    MinimizeButton,
    FullScreenButton,
    Ineligible,
}

#[cfg(target_os = "macos")]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SubroleRead {
    /// AXErrorAttributeUnsupported: subrole is absent, so the role alone is
    /// sufficient and the node is ordinary-compatible.
    AttributeUnsupported,
    /// Subrole attribute present with a recognized or unrecognized string.
    Present(SubroleClass),
    /// AXErrorNoValue: ineligible.
    NoValue,
}

#[cfg(target_os = "macos")]
fn classify_subrole_string(s: &str) -> SubroleClass {
    match s {
        "" | "AXUnknown" => SubroleClass::Ordinary,
        "AXSecureTextField" => SubroleClass::Secure,
        "AXCloseButton" => SubroleClass::CloseButton,
        "AXZoomButton" => SubroleClass::ZoomButton,
        "AXMinimizeButton" => SubroleClass::MinimizeButton,
        "AXFullScreenButton" => SubroleClass::FullScreenButton,
        _ => SubroleClass::Ineligible,
    }
}

/// Status-aware AXSubrole reader: distinguishes AttributeUnsupported (ordinary
/// compatible) from NoValue (ineligible), a present but unknown string
/// (ineligible), and malformed values / operational errors (fail closed). The
/// generic copy_attr path collapses Unsupported and NoValue into None, so this
/// dedicated reader is required; existing copy_attr callers are unchanged.
#[cfg(target_os = "macos")]
fn read_subrole(
    ctx: OpCtx<'_>,
    el: &RetainedCf,
    attrs: &AttrCache,
) -> Result<SubroleRead, UiEngineCode> {
    if !attrs.subrole.is_kind(unsafe { ffi::CFStringGetTypeID() }) {
        return Err(UiEngineCode::BackendUnavailable);
    }
    ax_begin(ctx, el)?;
    let mut out: ffi::CFTypeRef = std::ptr::null();
    // SAFETY: el and attrs.subrole are live; out is a local out-parameter.
    let err =
        unsafe { ffi::AXUIElementCopyAttributeValue(el.ptr(), attrs.subrole.ptr(), &mut out) };
    // SAFETY: any non-null result, on success or error, is a Create-Rule
    // reference we own; wrap it in RAII before any check/error branch.
    let owned = unsafe { RetainedCf::from_owned(out) };
    ctx.check()?;
    if err == ffi::K_AX_ERROR_ATTRIBUTE_UNSUPPORTED {
        // An Unsupported error must not carry a contradictory value.
        if owned.is_some() {
            return Err(UiEngineCode::BackendUnavailable);
        }
        return Ok(SubroleRead::AttributeUnsupported);
    }
    if err == ffi::K_AX_ERROR_NOVALUE {
        if owned.is_some() {
            return Err(UiEngineCode::BackendUnavailable);
        }
        return Ok(SubroleRead::NoValue);
    }
    if err != ffi::K_AX_ERROR_SUCCESS {
        // Operational error: fail closed. `owned` is released on drop.
        return Err(map_ax_err(err));
    }
    let v = owned.ok_or(UiEngineCode::BackendUnavailable)?;
    if !v.is_kind(unsafe { ffi::CFStringGetTypeID() }) {
        // Malformed (non-string) value: fail closed.
        return Err(UiEngineCode::BackendUnavailable);
    }
    let s = cfstring_to_string(ctx, &v)?;
    Ok(SubroleRead::Present(classify_subrole_string(&s)))
}

#[cfg(all(test, target_os = "macos"))]
mod subrole_classification_tests {
    use super::*;

    #[test]
    fn empty_and_unknown_are_ordinary() {
        assert_eq!(classify_subrole_string(""), SubroleClass::Ordinary);
        assert_eq!(classify_subrole_string("AXUnknown"), SubroleClass::Ordinary);
    }

    #[test]
    fn secure_and_window_buttons_are_recognized() {
        assert_eq!(classify_subrole_string("AXSecureTextField"), SubroleClass::Secure);
        assert_eq!(classify_subrole_string("AXCloseButton"), SubroleClass::CloseButton);
        assert_eq!(classify_subrole_string("AXZoomButton"), SubroleClass::ZoomButton);
        assert_eq!(classify_subrole_string("AXMinimizeButton"), SubroleClass::MinimizeButton);
        assert_eq!(classify_subrole_string("AXFullScreenButton"), SubroleClass::FullScreenButton);
    }

    #[test]
    fn unknown_strings_are_ineligible() {
        assert_eq!(classify_subrole_string("AXCustomThing"), SubroleClass::Ineligible);
        assert_eq!(classify_subrole_string("AXNextButton"), SubroleClass::Ineligible);
    }
}

#[cfg(target_os = "macos")]
fn is_attr_settable(
    ctx: OpCtx<'_>,
    el: &RetainedCf,
    attr: &RetainedCf,
) -> Result<bool, UiEngineCode> {
    if !attr.is_kind(unsafe { ffi::CFStringGetTypeID() }) {
        return Err(UiEngineCode::BackendUnavailable);
    }
    ax_begin(ctx, el)?;
    let mut b: ffi::Boolean = 0;
    // SAFETY: el, attr are live; b is a local out-parameter.
    let err = unsafe { ffi::AXUIElementIsAttributeSettable(el.ptr(), attr.ptr(), &mut b) };
    ctx.check()?;
    if err == ffi::K_AX_ERROR_ATTRIBUTE_UNSUPPORTED || err == ffi::K_AX_ERROR_NOVALUE {
        return Ok(false);
    }
    if err != ffi::K_AX_ERROR_SUCCESS {
        return Err(map_ax_err(err));
    }
    Ok(b != 0)
}

#[cfg(target_os = "macos")]
#[derive(Clone, Copy)]
struct Rect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

#[cfg(target_os = "macos")]
impl Rect {
    fn is_finite_positive(&self) -> bool {
        self.x.is_finite()
            && self.y.is_finite()
            && self.w.is_finite()
            && self.h.is_finite()
            && self.w > 0.0
            && self.h > 0.0
            && self.x.abs() < 1.0e9
            && self.y.abs() < 1.0e9
            && self.w < 1.0e9
            && self.h < 1.0e9
    }
    fn contains(&self, o: &Rect) -> bool {
        o.x >= self.x
            && o.y >= self.y
            && o.x + o.w <= self.x + self.w
            && o.y + o.h <= self.y + self.h
    }
    fn intersect(&self, o: &Rect) -> Rect {
        let x1 = self.x.max(o.x);
        let y1 = self.y.max(o.y);
        let x2 = (self.x + self.w).min(o.x + o.w);
        let y2 = (self.y + self.h).min(o.y + o.h);
        Rect {
            x: x1,
            y: y1,
            w: (x2 - x1).max(0.0),
            h: (y2 - y1).max(0.0),
        }
    }
}

#[cfg(target_os = "macos")]
fn get_ax_point(
    ctx: OpCtx<'_>,
    el: &RetainedCf,
    attr: &RetainedCf,
) -> Result<Option<ffi::CGPoint>, UiEngineCode> {
    let v = match copy_attr(ctx, el, attr)? {
        Some(v) => v,
        None => return Ok(None),
    };
    if !v.is_kind(unsafe { ffi::AXValueGetTypeID() }) {
        return Err(UiEngineCode::BackendUnavailable);
    }
    // SAFETY: v is an AXValue we own.
    let t = unsafe { ffi::AXValueGetType(v.ptr()) };
    if t != ffi::AX_VALUE_CGPOINT_TYPE {
        return Err(UiEngineCode::BackendUnavailable);
    }
    let mut p = ffi::CGPoint { x: 0.0, y: 0.0 };
    // SAFETY: p is a correctly sized, correctly aligned CGPoint.
    let ok = unsafe { ffi::AXValueGetValue(v.ptr(), t, &mut p as *mut _ as *mut _) };
    ctx.check()?;
    if ok == 0 {
        return Err(UiEngineCode::BackendUnavailable);
    }
    Ok(Some(p))
}

#[cfg(target_os = "macos")]
fn get_ax_size(
    ctx: OpCtx<'_>,
    el: &RetainedCf,
    attr: &RetainedCf,
) -> Result<Option<ffi::CGSize>, UiEngineCode> {
    let v = match copy_attr(ctx, el, attr)? {
        Some(v) => v,
        None => return Ok(None),
    };
    if !v.is_kind(unsafe { ffi::AXValueGetTypeID() }) {
        return Err(UiEngineCode::BackendUnavailable);
    }
    // SAFETY: v is an AXValue we own.
    let t = unsafe { ffi::AXValueGetType(v.ptr()) };
    if t != ffi::AX_VALUE_CGSIZE_TYPE {
        return Err(UiEngineCode::BackendUnavailable);
    }
    let mut s = ffi::CGSize {
        width: 0.0,
        height: 0.0,
    };
    // SAFETY: s is a correctly sized, correctly aligned CGSize.
    let ok = unsafe { ffi::AXValueGetValue(v.ptr(), t, &mut s as *mut _ as *mut _) };
    ctx.check()?;
    if ok == 0 {
        return Err(UiEngineCode::BackendUnavailable);
    }
    Ok(Some(s))
}

#[cfg(target_os = "macos")]
fn get_rect(
    ctx: OpCtx<'_>,
    el: &RetainedCf,
    pos_attr: &RetainedCf,
    size_attr: &RetainedCf,
) -> Result<Option<Rect>, UiEngineCode> {
    let p = match get_ax_point(ctx, el, pos_attr)? {
        Some(p) => p,
        None => return Ok(None),
    };
    let s = match get_ax_size(ctx, el, size_attr)? {
        Some(s) => s,
        None => return Ok(None),
    };
    let r = Rect {
        x: p.x,
        y: p.y,
        w: s.width,
        h: s.height,
    };
    if !r.is_finite_positive() {
        return Err(UiEngineCode::BackendUnavailable);
    }
    Ok(Some(r))
}

#[cfg(target_os = "macos")]
fn copy_element_array_attr_opt(
    ctx: OpCtx<'_>,
    el: &RetainedCf,
    attr: &RetainedCf,
    max_count: usize,
) -> Result<Option<Vec<RetainedCf>>, UiEngineCode> {
    if !attr.is_kind(unsafe { ffi::CFStringGetTypeID() }) {
        return Err(UiEngineCode::BackendUnavailable);
    }
    ax_begin(ctx, el)?;
    let mut count: ffi::CFIndex = 0;
    // SAFETY: el, attr are live; count is a local out-parameter.
    let err =
        unsafe { ffi::AXUIElementGetAttributeValueCount(el.ptr(), attr.ptr(), &mut count) };
    ctx.check()?;
    if err == ffi::K_AX_ERROR_ATTRIBUTE_UNSUPPORTED || err == ffi::K_AX_ERROR_NOVALUE {
        return Ok(None);
    }
    if err != ffi::K_AX_ERROR_SUCCESS {
        return Err(map_ax_err(err));
    }
    if count < 0 {
        return Err(UiEngineCode::BackendUnavailable);
    }
    if count as usize > max_count {
        return Err(UiEngineCode::BoundsExceeded);
    }
    if count == 0 {
        return Ok(Some(Vec::new()));
    }
    ax_begin(ctx, el)?;
    let mut arr: ffi::CFArrayRef = std::ptr::null();
    // SAFETY: el, attr are live; arr is a local out-parameter; count is
    // bounded and positive.
    let err = unsafe {
        ffi::AXUIElementCopyAttributeValues(el.ptr(), attr.ptr(), 0, count, &mut arr)
    };
    // SAFETY: on success the Create Rule transferred ownership of `arr` to
    // us; on error a non-null arr is still an owned reference to release.
    let arr_owned = unsafe { RetainedCf::from_owned(arr) };
    ctx.check()?;
    if err != ffi::K_AX_ERROR_SUCCESS {
        return Err(map_ax_err(err));
    }
    let arr = arr_owned.ok_or(UiEngineCode::BackendUnavailable)?;
    if !arr.is_kind(unsafe { ffi::CFArrayGetTypeID() }) {
        return Err(UiEngineCode::BackendUnavailable);
    }
    // SAFETY: arr is a CFArray we own.
    let real = unsafe { ffi::CFArrayGetCount(arr.ptr()) };
    if real != count {
        return Err(UiEngineCode::Stale);
    }
    let mut out: Vec<RetainedCf> = Vec::with_capacity(real as usize);
    for i in 0..real {
        ctx.check()?;
        // SAFETY: arr is a live CFArray we own; i is within bounds.
        let item = unsafe { ffi::CFArrayGetValueAtIndex(arr.ptr(), i) };
        if item.is_null() {
            return Err(UiEngineCode::BackendUnavailable);
        }
        // SAFETY: item is a borrowed CF value owned by the array we own.
        let r = unsafe { RetainedCf::from_borrowed(item) }
            .ok_or(UiEngineCode::BackendUnavailable)?;
        out.push(r);
    }
    Ok(Some(out))
}

#[cfg(target_os = "macos")]
fn copy_action_names(ctx: OpCtx<'_>, el: &RetainedCf) -> Result<Vec<String>, UiEngineCode> {
    ax_begin(ctx, el)?;
    let mut arr: ffi::CFArrayRef = std::ptr::null();
    // SAFETY: el is live; arr is a local out-parameter.
    let err = unsafe { ffi::AXUIElementCopyActionNames(el.ptr(), &mut arr) };
    // SAFETY: on success the Create Rule transferred ownership of `arr` to
    // us; on error a non-null arr is still an owned reference to release.
    let arr_owned = unsafe { RetainedCf::from_owned(arr) };
    ctx.check()?;
    if err == ffi::K_AX_ERROR_ACTION_UNSUPPORTED || err == ffi::K_AX_ERROR_ATTRIBUTE_UNSUPPORTED {
        return Ok(Vec::new());
    }
    if err != ffi::K_AX_ERROR_SUCCESS {
        return Err(map_ax_err(err));
    }
    let arr = arr_owned.ok_or(UiEngineCode::BackendUnavailable)?;
    if !arr.is_kind(unsafe { ffi::CFArrayGetTypeID() }) {
        return Err(UiEngineCode::BackendUnavailable);
    }
    // SAFETY: arr is a CFArray we own.
    let n = unsafe { ffi::CFArrayGetCount(arr.ptr()) };
    if n < 0 {
        return Err(UiEngineCode::BackendUnavailable);
    }
    if n as usize > MAX_ACTION_NAMES {
        return Err(UiEngineCode::BoundsExceeded);
    }
    let mut out = Vec::with_capacity(n as usize);
    for i in 0..n {
        ctx.check()?;
        // SAFETY: arr is a live CFArray we own; i is within bounds.
        let item = unsafe { ffi::CFArrayGetValueAtIndex(arr.ptr(), i) };
        if item.is_null() {
            return Err(UiEngineCode::BackendUnavailable);
        }
        // SAFETY: item is a borrowed CF value owned by the array we own.
        let r = unsafe { RetainedCf::from_borrowed(item) }
            .ok_or(UiEngineCode::BackendUnavailable)?;
        if !r.is_kind(unsafe { ffi::CFStringGetTypeID() }) {
            return Err(UiEngineCode::BackendUnavailable);
        }
        let s = cfstring_to_string(ctx, &r)?;
        out.push(s);
    }
    Ok(out)
}

#[cfg(target_os = "macos")]
struct AttrCache {
    title: RetainedCf,
    description: RetainedCf,
    value: RetainedCf,
    role: RetainedCf,
    subrole: RetainedCf,
    enabled: RetainedCf,
    position: RetainedCf,
    size: RetainedCf,
    hidden: RetainedCf,
    minimized: RetainedCf,
    windows: RetainedCf,
    children: RetainedCf,
    visible_children: RetainedCf,
    title_ui_element: RetainedCf,
    window_name: RetainedCf,
}

#[cfg(target_os = "macos")]
impl AttrCache {
    fn new() -> Result<Self, UiEngineCode> {
        Ok(AttrCache {
            title: make_cfstring("AXTitle")?,
            description: make_cfstring("AXDescription")?,
            value: make_cfstring("AXValue")?,
            role: make_cfstring("AXRole")?,
            subrole: make_cfstring("AXSubrole")?,
            enabled: make_cfstring("AXEnabled")?,
            position: make_cfstring("AXPosition")?,
            size: make_cfstring("AXSize")?,
            hidden: make_cfstring("AXHidden")?,
            minimized: make_cfstring("AXMinimized")?,
            windows: make_cfstring("AXWindows")?,
            children: make_cfstring("AXChildren")?,
            visible_children: make_cfstring("AXVisibleChildren")?,
            title_ui_element: make_cfstring("AXTitleUIElement")?,
            window_name: make_cfstring("AXWindow")?,
        })
    }
}

#[cfg(target_os = "macos")]
struct CapturedControl {
    element: RetainedCf,
    role: ComputerRole,
    label: String,
    value: Option<String>,
    enabled: bool,
    visible: bool,
    secure: bool,
    readonly: bool,
    settable: bool,
}

#[cfg(target_os = "macos")]
struct RetainedNode {
    element: RetainedCf,
    id: u64,
    role: ComputerRole,
    label: String,
    value: Option<String>,
    enabled: bool,
    visible: bool,
    secure: bool,
    readonly: bool,
    settable: bool,
    value_sha256: Option<String>,
}

#[cfg(target_os = "macos")]
fn role_to_enum(role: &str) -> ComputerRole {
    match role {
        "AXButton" => ComputerRole::Button,
        "AXTextField" => ComputerRole::TextField,
        _ => ComputerRole::Other,
    }
}

#[cfg(target_os = "macos")]
fn is_structural_role(role: &str) -> bool {
    matches!(
        role,
        "AXGroup"
            | "AXUnknown"
            | "AXScrollArea"
            | "AXList"
            | "AXOutline"
            | "AXTable"
            | "AXRow"
            | "AXColumn"
            | "AXLayoutArea"
            | "AXLayoutItem"
            | "AXSplitGroup"
            | "AXToolbar"
            | "AXMenuBar"
            | "AXWindow"
            | "AXSheet"
            | "AXDrawer"
            | "AXPopover"
            | "AXBrowser"
            | "AXGrid"
            | "AXApplication"
            | "AXMenu"
            | "AXMenuItem"
            | "AXMenuBarItem"
    )
}

#[cfg(target_os = "macos")]
fn is_scroll_like_role(role: &str) -> bool {
    matches!(role, "AXScrollArea" | "AXList" | "AXOutline" | "AXTable")
}

#[cfg(target_os = "macos")]
fn compute_value_sha256(v: &Option<String>) -> Option<String> {
    v.as_ref().map(|s| sha256::hex(s.as_bytes()))
}

#[cfg(target_os = "macos")]
fn validate_element(
    ctx: OpCtx<'_>,
    el: &RetainedCf,
    pid: u32,
) -> Result<(), UiEngineCode> {
    ctx.check()?;
    if !el.is_kind(unsafe { ffi::AXUIElementGetTypeID() }) {
        return Err(UiEngineCode::BackendUnavailable);
    }
    ax_begin(ctx, el)?;
    let mut p: ffi::pid_t = 0;
    // SAFETY: el is live; p is a local out-parameter.
    let err = unsafe { ffi::AXUIElementGetPid(el.ptr(), &mut p) };
    ctx.check()?;
    if err != ffi::K_AX_ERROR_SUCCESS || (p as u32) != pid {
        return Err(UiEngineCode::Stale);
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn control_and_label_visible(viewport: Rect, control: Rect, label: Rect) -> bool {
    viewport.contains(&control) && viewport.contains(&label)
}

#[cfg(target_os = "macos")]
fn validate_title_ui_element(
    ctx: OpCtx<'_>,
    pid: u32,
    pinned_window: &RetainedCf,
    tuie: &RetainedCf,
    attrs: &AttrCache,
    viewport: Rect,
    control: Rect,
) -> Result<bool, UiEngineCode> {
    if !tuie.is_kind(unsafe { ffi::AXUIElementGetTypeID() }) {
        return Ok(false);
    }
    ax_begin(ctx, tuie)?;
    let mut p: ffi::pid_t = 0;
    // SAFETY: tuie is live; p is a local out-parameter.
    let err = unsafe { ffi::AXUIElementGetPid(tuie.ptr(), &mut p) };
    ctx.check()?;
    if err != ffi::K_AX_ERROR_SUCCESS || (p as u32) != pid {
        return Ok(false);
    }
    let tuie_window = match copy_attr(ctx, tuie, &attrs.window_name)? {
        Some(w) => w,
        None => return Ok(false),
    };
    if !tuie_window.is_kind(unsafe { ffi::AXUIElementGetTypeID() }) {
        return Ok(false);
    }
    ctx.check()?;
    let mut tuie_pid: ffi::pid_t = 0;
    // SAFETY: tuie_window is a live AXUIElement we own; tuie_pid is local.
    let err = unsafe { ffi::AXUIElementGetPid(tuie_window.ptr(), &mut tuie_pid) };
    ctx.check()?;
    if err != ffi::K_AX_ERROR_SUCCESS || (tuie_pid as u32) != pid {
        return Ok(false);
    }
    if !tuie_window.equal(pinned_window) {
        return Ok(false);
    }
    let role = match get_string_attr(ctx, tuie, &attrs.role)? {
        Some(r) => r,
        None => return Ok(false),
    };
    if role != "AXStaticText" {
        return Ok(false);
    }
    let r = match get_rect(ctx, tuie, &attrs.position, &attrs.size)? {
        Some(r) => r,
        None => return Ok(false),
    };
    Ok(control_and_label_visible(viewport, control, r))
}

#[cfg(target_os = "macos")]
#[allow(clippy::too_many_arguments)]
fn traverse_node(
    ctx: OpCtx<'_>,
    pid: u32,
    pinned_window: &RetainedCf,
    el: &RetainedCf,
    depth: usize,
    clip: Rect,
    window_rect: Rect,
    attrs: &AttrCache,
    visited: &mut usize,
    seen: &mut Vec<RetainedCf>,
    controls: &mut Vec<CapturedControl>,
    texts: &mut Vec<String>,
    budget: &mut usize,
) -> Result<(), UiEngineCode> {
    if *visited >= MAX_TRAVERSAL_VISITED {
        return Err(UiEngineCode::BoundsExceeded);
    }
    if depth > MAX_TRAVERSAL_DEPTH {
        return Err(UiEngineCode::BoundsExceeded);
    }
    ctx.check()?;
    *visited += 1;

    // Validate CF type and pinned PID for EVERY AX element before reading its
    // attributes. The root is the pinned window itself (AXWindow may be absent
    // on a window); every non-root descendant must resolve its AXWindow to the
    // same pinned window before any label/role/value read.
    if depth == 0 {
        validate_element(ctx, el, pid)?;
        if !el.equal(pinned_window) {
            return Err(UiEngineCode::Stale);
        }
    } else {
        verify_element_belongs_to_window(ctx, el, pinned_window, pid)?;
    }

    // Cycle / repeated-node detection via CFEqual on retained refs.
    for s in seen.iter() {
        if s.equal(el) {
            return Err(UiEngineCode::Stale);
        }
    }
    // SAFETY: el is a borrowed CF object owned by the caller; we retain it.
    let cloned = unsafe { RetainedCf::from_borrowed(el.ptr()) }
        .ok_or(UiEngineCode::BackendUnavailable)?;
    seen.push(cloned);

    ax_begin(ctx, el)?;

    let role = match get_string_attr(ctx, el, &attrs.role)? {
        Some(r) => r,
        None => String::new(),
    };
    let subrole_read = read_subrole(ctx, el, attrs)?;
    let subrole_class = match subrole_read {
        SubroleRead::Present(c) => c,
        _ => SubroleClass::Ineligible,
    };
    // Role AXSecureTextField is secure even when the subrole is unsupported.
    let secure = subrole_class == SubroleClass::Secure || role == "AXSecureTextField";
    // Ordinary when the subrole attribute is unsupported (role alone is
    // sufficient), present empty, or present "AXUnknown". A noValue, unknown,
    // or custom subrole is ineligible; no read of AXValue follows for those.
    let ordinary_textfield_subrole = matches!(
        subrole_read,
        SubroleRead::AttributeUnsupported | SubroleRead::Present(SubroleClass::Ordinary)
    );

    // Narrow authority by excluding only system window-management buttons
    // whose subrole is PRESENT. Normal Next/other buttons, groups, app
    // content, and absent/unknown subroles are never pruned.
    if role == "AXButton" {
        match subrole_class {
            SubroleClass::CloseButton
            | SubroleClass::ZoomButton
            | SubroleClass::MinimizeButton
            | SubroleClass::FullScreenButton => return Ok(()),
            _ => {}
        }
    }

    // Geometry is required before exposing any descendant. Unknown geometry
    // prunes the subtree (no inherited-clip widening fallback).
    let r = match get_rect(ctx, el, &attrs.position, &attrs.size)? {
        Some(r) => r,
        None => return Ok(()),
    };
    let viewport = clip.intersect(&window_rect);
    let own_visible = viewport.contains(&r);

    // Label: AXTitle, then AXDescription; AXTitleUIElement only when it is a
    // non-editable AXStaticText belonging to the same pinned window and wholly
    // inside the current clip. Never fall back to the target's own current
    // AXValue as its label.
    let mut label = match get_string_attr(ctx, el, &attrs.title)? {
        Some(s) => s,
        None => String::new(),
    };
    if label.is_empty() {
        if let Some(d) = get_string_attr(ctx, el, &attrs.description)? {
            label = d;
        }
    }
    if label.is_empty() {
        if let Some(tuie) = copy_attr(ctx, el, &attrs.title_ui_element)? {
            if validate_title_ui_element(ctx, pid, pinned_window, &tuie, attrs, viewport, r)? {
                let mut t = match get_string_attr(ctx, &tuie, &attrs.value)? {
                    Some(v) => v,
                    None => String::new(),
                };
                if t.is_empty() {
                    if let Some(s) = get_string_attr(ctx, &tuie, &attrs.title)? {
                        t = s;
                    }
                }
                label = t;
            }
        }
    }
    if label.len() > MAX_TEXT_BYTES {
        return Err(UiEngineCode::BoundsExceeded);
    }

    let enabled = match get_bool_attr(ctx, el, &attrs.enabled)? {
        Some(b) => b,
        None => false,
    };

    let role_enum = role_to_enum(&role);

    // Read value ONLY for a visible, known-nonsecure ordinary text field.
    let value = if role == "AXTextField"
        && ordinary_textfield_subrole
        && !secure
        && own_visible
    {
        get_string_attr(ctx, el, &attrs.value)?
    } else {
        None
    };
    if let Some(v) = &value {
        if v.len() > MAX_TEXT_BYTES {
            return Err(UiEngineCode::BoundsExceeded);
        }
    }

    let settable = if role == "AXTextField"
        && ordinary_textfield_subrole
        && !secure
        && own_visible
    {
        is_attr_settable(ctx, el, &attrs.value)?
    } else {
        false
    };
    let readonly = role == "AXTextField" && !settable;

    // Static visible AXStaticText goes to `texts` only.
    if role == "AXStaticText" && own_visible {
        if let Some(t) = get_string_attr(ctx, el, &attrs.value)? {
            if !t.is_empty() {
                if t.len() > MAX_TEXT_BYTES {
                    return Err(UiEngineCode::BoundsExceeded);
                }
                if texts.len() >= MAX_TEXTS {
                    return Err(UiEngineCode::BoundsExceeded);
                }
                *budget = budget
                    .checked_add(t.len())
                    .ok_or(UiEngineCode::BoundsExceeded)?;
                if *budget > MAX_SHARED_BUDGET {
                    return Err(UiEngineCode::BoundsExceeded);
                }
                texts.push(t);
            }
        }
    }

    // Collect controls (Button / TextField / Other), skipping structural
    // containers.
    if !is_structural_role(&role) {
        if controls.len() >= MAX_CONTROLS {
            return Err(UiEngineCode::BoundsExceeded);
        }
        *budget = budget
            .checked_add(label.len())
            .ok_or(UiEngineCode::BoundsExceeded)?;
        if let Some(v) = &value {
            *budget = budget
                .checked_add(v.len())
                .ok_or(UiEngineCode::BoundsExceeded)?;
        }
        if *budget > MAX_SHARED_BUDGET {
            return Err(UiEngineCode::BoundsExceeded);
        }
        // SAFETY: el is a borrowed CF object owned by the caller; we retain.
        let element = unsafe { RetainedCf::from_borrowed(el.ptr()) }
            .ok_or(UiEngineCode::BackendUnavailable)?;
        controls.push(CapturedControl {
            element,
            role: role_enum,
            label,
            value,
            enabled,
            visible: own_visible,
            secure,
            readonly,
            settable,
        });
    }

    ctx.check()?;

    // Prefer the visible-child subset. For scroll/list/outline/table, where
    // offscreen children matter, require that visible subset; never fall back
    // to AXChildren in that case.
    let vis = copy_element_array_attr_opt(ctx, el, &attrs.visible_children, MAX_CHILDREN_PER_NODE)?;
    let children: Vec<RetainedCf> = match vis {
        Some(v) => v,
        None => {
            if is_scroll_like_role(&role) {
                Vec::new()
            } else {
                copy_element_array_attr_opt(ctx, el, &attrs.children, MAX_CHILDREN_PER_NODE)?
                    .unwrap_or_default()
            }
        }
    };
    if children.len() > MAX_CHILDREN_PER_NODE {
        return Err(UiEngineCode::BoundsExceeded);
    }

    let child_clip = viewport.intersect(&r);
    for child in children.iter() {
        if !child.is_kind(unsafe { ffi::AXUIElementGetTypeID() }) {
            return Err(UiEngineCode::BackendUnavailable);
        }
        traverse_node(
            ctx,
            pid,
            pinned_window,
            child,
            depth + 1,
            child_clip,
            window_rect,
            attrs,
            visited,
            seen,
            controls,
            texts,
            budget,
        )?;
    }
    Ok(())
}

#[cfg(target_os = "macos")]
struct ProcIdentity {
    pid: u32,
    executable: String,
    start_seconds: u64,
    start_microseconds: u64,
}

#[cfg(target_os = "macos")]
fn verify_process(ctx: OpCtx<'_>, id: &ProcIdentity) -> Result<(), UiEngineCode> {
    ctx.check()?;
    let p = id.pid as i32;
    let mut info = std::mem::MaybeUninit::<ffi::ProcBsdInfo>::zeroed();
    // SAFETY: info is a local, zeroed ProcBsdInfo sized exactly to the ABI; we
    // pass its pointer and the exact size to proc_pidinfo.
    let r = unsafe {
        ffi::proc_pidinfo(
            p,
            ffi::PROC_PIDTBSDINFO,
            0,
            info.as_mut_ptr() as *mut _,
            ffi::PROC_BSDINFO_SIZE,
        )
    };
    ctx.check()?;
    if r != ffi::PROC_BSDINFO_SIZE {
        return Err(UiEngineCode::PermissionDenied);
    }
    // SAFETY: proc_pidinfo wrote the exact 136 bytes we requested.
    let info = unsafe { info.assume_init() };
    if info.pbi_pid != id.pid {
        return Err(UiEngineCode::PermissionDenied);
    }
    // SAFETY: getuid has no preconditions.
    let uid = unsafe { ffi::getuid() };
    if info.pbi_uid != uid {
        return Err(UiEngineCode::PermissionDenied);
    }
    if info.pbi_start_tvsec != id.start_seconds || info.pbi_start_tvusec != id.start_microseconds
    {
        return Err(UiEngineCode::PermissionDenied);
    }

    let mut buf = vec![0u8; ffi::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: buf is a local, 4096-byte buffer; proc_pidpath writes at most
    // PROC_PIDPATHINFO_MAXSIZE bytes.
    let r = unsafe {
        ffi::proc_pidpath(
            p,
            buf.as_mut_ptr() as *mut _,
            ffi::PROC_PIDPATHINFO_MAXSIZE,
        )
    };
    ctx.check()?;
    if r <= 0 {
        return Err(UiEngineCode::PermissionDenied);
    }
    let len = r as usize;
    if len == 0 || len >= ffi::PROC_PIDPATHINFO_MAXSIZE as usize {
        return Err(UiEngineCode::PermissionDenied);
    }
    let end = buf[..len].iter().position(|&b| b == 0).unwrap_or(len);
    if end == 0 {
        return Err(UiEngineCode::PermissionDenied);
    }
    let s = std::str::from_utf8(&buf[..end]).map_err(|_| UiEngineCode::PermissionDenied)?;
    if s != id.executable {
        return Err(UiEngineCode::PermissionDenied);
    }
    Ok(())
}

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

#[cfg(target_os = "macos")]
fn worker_main(
    rx: std::sync::mpsc::Receiver<Command>,
    tx: std::sync::mpsc::SyncSender<ResMsg>,
    cancel: std::sync::Arc<AtomicBool>,
    params: WorkerParams,
) {
    let mut state = match WorkerState::new(params) {
        Ok(s) => s,
        Err(_) => return,
    };
    let poll = Duration::from_millis(100);
    loop {
        if cancel.load(Ordering::SeqCst) {
            break;
        }
        match rx.recv_timeout(poll) {
            Ok(Command::Close) => break,
            Ok(Command::Capture { deadline }) => {
                let ctx = OpCtx {
                    deadline,
                    cancel: cancel.as_ref(),
                };
                let r = state.capture_public(ctx);
                let _ = tx.try_send(ResMsg::Capture(r));
            }
            Ok(Command::Act {
                binding,
                action,
                value,
                deadline,
            }) => {
                let ctx = OpCtx {
                    deadline,
                    cancel: cancel.as_ref(),
                };
                let r = state.do_act(binding, action, value, ctx);
                let _ = tx.try_send(ResMsg::Act(r));
            }
            Ok(Command::Revoke) => {
                state.granted = None;
                let _ = tx.try_send(ResMsg::Act(Err(UiEngineCode::Denied)));
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    // `state` drops here on the worker thread; every RetainedCf releases.
}

#[cfg(target_os = "macos")]
struct WorkerState {
    pid: u32,
    executable: String,
    start_seconds: u64,
    start_microseconds: u64,
    window_title: String,
    app_id: String,
    instance: String,
    window_scope: String,

    app: Option<RetainedCf>,
    window: Option<RetainedCf>,
    attrs: Option<AttrCache>,

    prev_nodes: Vec<RetainedNode>,
    next_id: u64,
    granted: Option<String>,
}

#[cfg(target_os = "macos")]
impl WorkerState {
    fn new(p: WorkerParams) -> Result<Self, UiEngineCode> {
        Ok(WorkerState {
            pid: p.pid,
            executable: p.executable,
            start_seconds: p.start_seconds,
            start_microseconds: p.start_microseconds,
            window_title: p.window_title,
            app_id: p.app_id,
            instance: p.instance,
            window_scope: p.window_scope,
            app: None,
            window: None,
            attrs: None,
            prev_nodes: Vec::new(),
            next_id: 0,
            granted: None,
        })
    }

    fn identity(&self) -> ProcIdentity {
        ProcIdentity {
            pid: self.pid,
            executable: self.executable.clone(),
            start_seconds: self.start_seconds,
            start_microseconds: self.start_microseconds,
        }
    }

    fn ensure_attrs(&mut self) -> Result<(), UiEngineCode> {
        if self.attrs.is_none() {
            self.attrs = Some(AttrCache::new()?);
        }
        Ok(())
    }

    fn capture_public(&mut self, ctx: OpCtx<'_>) -> Result<ComputerCapture, UiEngineCode> {
        // Revoke any previous grant at the start; keep it revoked on failure.
        self.granted = None;
        let cap = self.do_capture_internal(ctx)?;
        let fp = computer_capture_fingerprint(&cap)?;
        self.granted = Some(fp);
        Ok(cap)
    }

    fn do_capture_internal(&mut self, ctx: OpCtx<'_>) -> Result<ComputerCapture, UiEngineCode> {
        ctx.check()?;

        // Proc identity must precede any target AX trust / tree work.
        let id_probe = self.identity();
        verify_process(ctx, &id_probe)?;
        ctx.check()?;

        let trusted = unsafe { ffi::AXIsProcessTrusted() };
        ctx.check()?;
        if trusted == 0 {
            return Err(UiEngineCode::PermissionDenied);
        }

        self.ensure_attrs()?;

        // Establish the app AXUIElement once, pinned to this exact pid.
        if self.app.is_none() {
            // SAFETY: AXUIElementCreateApplication follows the Create Rule for
            // the pinned pid; we own the returned reference even if a later
            // cancellation check fails.
            let ptr = unsafe { ffi::AXUIElementCreateApplication(self.pid as ffi::pid_t) };
            // SAFETY: on success the Create Rule transferred ownership to us.
            let app = unsafe { RetainedCf::from_owned(ptr) };
            ctx.check()?;
            let app = app.ok_or(UiEngineCode::BackendUnavailable)?;
            if !app.is_kind(unsafe { ffi::AXUIElementGetTypeID() }) {
                return Err(UiEngineCode::BackendUnavailable);
            }
            ax_begin(ctx, &app)?;
            let mut p: ffi::pid_t = 0;
            // SAFETY: app is a live AXUIElement we own; p is local.
            let err = unsafe { ffi::AXUIElementGetPid(app.ptr(), &mut p) };
            ctx.check()?;
            if err != ffi::K_AX_ERROR_SUCCESS || (p as u32) != self.pid {
                return Err(UiEngineCode::PermissionDenied);
            }
            self.app = Some(app);
        }

        {
            let app_ref = self.app.as_ref().ok_or(UiEngineCode::BackendUnavailable)?;
            // SAFETY: app_ref is a retained AXUIElement.
            ax_begin(ctx, app_ref)?;
            let hidden = get_bool_attr(ctx, app_ref, &self.attrs.as_ref().unwrap().hidden)?;
            if hidden != Some(false) {
                return Err(UiEngineCode::PermissionDenied);
            }
        }
        ctx.check()?;

        // Pin / verify the target window by exact title and by CFEqual against
        // the retained window reference. Every window entry is bounded (<=32)
        // and its attributes are read only after PID/CF-type validation.
        if self.window.is_none() {
            let app_ref = self.app.as_ref().ok_or(UiEngineCode::BackendUnavailable)?;
            let attrs = self.attrs.as_ref().ok_or(UiEngineCode::BackendUnavailable)?;
            let windows = copy_element_array_attr_opt(ctx, app_ref, &attrs.windows, MAX_WINDOWS)?
                .ok_or(UiEngineCode::PermissionDenied)?;
            let mut found: Option<RetainedCf> = None;
            let mut count = 0usize;
            for w in windows.iter() {
                ctx.check()?;
                if !w.is_kind(unsafe { ffi::AXUIElementGetTypeID() }) {
                    return Err(UiEngineCode::BackendUnavailable);
                }
                validate_element(ctx, w, self.pid)?;
                let t = match get_string_attr(ctx, w, &attrs.title)? {
                    Some(s) => s,
                    None => String::new(),
                };
                if t == self.window_title {
                    count += 1;
                    if count == 1 {
                        // SAFETY: w is a borrowed CF object owned by the array
                        // that is still alive in scope.
                        found = unsafe { RetainedCf::from_borrowed(w.ptr()) };
                    }
                }
            }
            if count != 1 {
                return Err(UiEngineCode::PermissionDenied);
            }
            self.window = Some(found.ok_or(UiEngineCode::PermissionDenied)?);
        } else {
            let app_ref = self.app.as_ref().ok_or(UiEngineCode::BackendUnavailable)?;
            let attrs = self.attrs.as_ref().ok_or(UiEngineCode::BackendUnavailable)?;
            let pinned = self.window.as_ref().ok_or(UiEngineCode::Stale)?;
            let windows = copy_element_array_attr_opt(ctx, app_ref, &attrs.windows, MAX_WINDOWS)?
                .ok_or(UiEngineCode::Stale)?;
            let mut title_count = 0usize;
            let mut found_same = false;
            for w in windows.iter() {
                ctx.check()?;
                if !w.is_kind(unsafe { ffi::AXUIElementGetTypeID() }) {
                    return Err(UiEngineCode::BackendUnavailable);
                }
                validate_element(ctx, w, self.pid)?;
                let t = match get_string_attr(ctx, w, &attrs.title)? {
                    Some(s) => s,
                    None => String::new(),
                };
                if t == self.window_title {
                    title_count += 1;
                    if w.equal(pinned) {
                        found_same = true;
                    }
                }
            }
            if title_count != 1 || !found_same {
                return Err(UiEngineCode::Stale);
            }
        }

        let window_ref = self.window.as_ref().ok_or(UiEngineCode::Stale)?;
        ax_begin(ctx, window_ref)?;
        let minimized = get_bool_attr(
            ctx,
            window_ref,
            &self.attrs.as_ref().ok_or(UiEngineCode::BackendUnavailable)?.minimized,
        )?;
        if minimized != Some(false) {
            return Err(UiEngineCode::PermissionDenied);
        }
        ctx.check()?;

        // Window rectangle is required for clipping.
        let window_rect = {
            let attrs = self.attrs.as_ref().ok_or(UiEngineCode::BackendUnavailable)?;
            match get_rect(ctx, window_ref, &attrs.position, &attrs.size)? {
                Some(r) => r,
                None => return Err(UiEngineCode::PermissionDenied),
            }
        };

        let mut controls: Vec<CapturedControl> = Vec::new();
        let mut texts: Vec<String> = Vec::new();
        let mut visited: usize = 0;
        let mut seen: Vec<RetainedCf> = Vec::new();
        let mut budget: usize = 0;
        {
            let attrs = self.attrs.as_ref().ok_or(UiEngineCode::BackendUnavailable)?;
            traverse_node(
                ctx,
                self.pid,
                window_ref,
                window_ref,
                0,
                window_rect,
                window_rect,
                attrs,
                &mut visited,
                &mut seen,
                &mut controls,
                &mut texts,
                &mut budget,
            )?;
        }
        drop(seen);

        ctx.check()?;

        // Preserve IDs across captures by matching retained native objects via
        // CFEqual. New native objects receive fresh, monotonically increasing
        // ids; ids are never reused for replaced objects.
        let mut new_nodes: Vec<RetainedNode> = Vec::with_capacity(controls.len());
        let mut next_id = self.next_id;
        for c in controls.into_iter() {
            let mut reuse: Option<u64> = None;
            for old in self.prev_nodes.iter() {
                if old.element.equal(&c.element) {
                    reuse = Some(old.id);
                    break;
                }
            }
            let id = match reuse {
                Some(v) => v,
                None => {
                    next_id = next_id
                        .checked_add(1)
                        .ok_or(UiEngineCode::BoundsExceeded)?;
                    if next_id == 0 || next_id > MAX_JS_SAFE_ID {
                        return Err(UiEngineCode::BoundsExceeded);
                    }
                    next_id
                }
            };
            let value_sha256 = compute_value_sha256(&c.value);
            new_nodes.push(RetainedNode {
                element: c.element,
                id,
                role: c.role,
                label: c.label,
                value: c.value,
                enabled: c.enabled,
                visible: c.visible,
                secure: c.secure,
                readonly: c.readonly,
                settable: c.settable,
                value_sha256,
            });
        }

        // Charge identity strings against the shared budget before cloning
        // labels/values into the returned nodes.
        budget = budget
            .checked_add(self.app_id.len())
            .ok_or(UiEngineCode::BoundsExceeded)?;
        budget = budget
            .checked_add(self.instance.len())
            .ok_or(UiEngineCode::BoundsExceeded)?;
        budget = budget
            .checked_add(self.window_scope.len())
            .ok_or(UiEngineCode::BoundsExceeded)?;
        budget = budget
            .checked_add(self.window_title.len())
            .ok_or(UiEngineCode::BoundsExceeded)?;
        if budget > MAX_SHARED_BUDGET {
            return Err(UiEngineCode::BoundsExceeded);
        }

        let nodes: Vec<ComputerNode> = new_nodes
            .iter()
            .map(|n| ComputerNode {
                id: n.id,
                role: n.role,
                label: n.label.clone(),
                value: n.value.clone(),
                enabled: n.enabled,
                visible: n.visible,
                secure: n.secure,
                readonly: n.readonly,
                settable: n.settable,
            })
            .collect();

        // Final identity re-check before returning a fresh capture.
        verify_process(ctx, &self.identity())?;
        ctx.check()?;

        self.prev_nodes = new_nodes;
        self.next_id = next_id;

        Ok(ComputerCapture {
            app_id: self.app_id.clone(),
            window_title: self.window_title.clone(),
            instance: self.instance.clone(),
            window: self.window_scope.clone(),
            texts,
            nodes,
        })
    }

    fn do_act(
        &mut self,
        binding: BindingData,
        action: ComputerAction,
        value: Option<String>,
        ctx: OpCtx<'_>,
    ) -> Result<bool, UiEngineCode> {
        ctx.check()?;

        // Consume the worker-side grant BEFORE validation/IO so a malformed or
        // duplicate attempt cannot be retried without another fresh capture.
        let granted = match self.granted.take() {
            Some(g) => g,
            None => return Err(UiEngineCode::Denied),
        };
        if granted != binding.fingerprint {
            return Err(UiEngineCode::Denied);
        }

        if binding.app_id != self.app_id
            || binding.instance != self.instance
            || binding.window != self.window_scope
            || binding.window_title != self.window_title
        {
            return Err(UiEngineCode::Denied);
        }

        match action {
            ComputerAction::Click => {
                if value.is_some() {
                    return Err(UiEngineCode::Denied);
                }
            }
            ComputerAction::SetValue => {
                let v = match value.as_ref() {
                    Some(v) => v,
                    None => return Err(UiEngineCode::Denied),
                };
                if v.is_empty() || v.len() > MAX_VALUE_BYTES {
                    return Err(UiEngineCode::Denied);
                }
                for b in v.bytes() {
                    if b == b'\t' {
                        continue;
                    }
                    if b < 0x20 || b == 0x7F {
                        return Err(UiEngineCode::Denied);
                    }
                }
            }
        }

        ctx.check()?;

        // Proc identity BEFORE any target AX trust / tree work.
        verify_process(ctx, &self.identity())?;
        ctx.check()?;

        let trusted = unsafe { ffi::AXIsProcessTrusted() };
        ctx.check()?;
        if trusted == 0 {
            return Err(UiEngineCode::PermissionDenied);
        }

        // Fresh bounded capture + fingerprint check inside the worker.
        let fresh = self.do_capture_internal(ctx)?;
        let fresh_fp = computer_capture_fingerprint(&fresh)?;
        if fresh_fp != binding.fingerprint {
            return Err(UiEngineCode::Stale);
        }

        let target = match fresh.nodes.iter().find(|n| n.id == binding.node_id) {
            Some(n) => n,
            None => return Err(UiEngineCode::Stale),
        };
        let retained = match self.prev_nodes.iter().find(|n| n.id == binding.node_id) {
            Some(n) => n,
            None => return Err(UiEngineCode::Stale),
        };

        if retained.role != target.role {
            return Err(UiEngineCode::Stale);
        }
        if retained.value_sha256 != binding.value_sha256 {
            return Err(UiEngineCode::Stale);
        }

        match action {
            ComputerAction::Click => {
                if target.role != ComputerRole::Button {
                    return Err(UiEngineCode::Denied);
                }
            }
            ComputerAction::SetValue => {
                if target.role != ComputerRole::TextField {
                    return Err(UiEngineCode::Denied);
                }
                if target.secure {
                    return Err(UiEngineCode::Denied);
                }
                if !target.settable {
                    return Err(UiEngineCode::Denied);
                }
            }
        }
        if !target.enabled {
            return Err(UiEngineCode::Denied);
        }
        if target.secure {
            return Err(UiEngineCode::Denied);
        }
        if !target.visible {
            return Err(UiEngineCode::Denied);
        }

        let window_ref = self.window.as_ref().ok_or(UiEngineCode::Stale)?;
        let attrs = self.attrs.as_ref().ok_or(UiEngineCode::BackendUnavailable)?;

        verify_element_belongs_to_window(ctx, &retained.element, window_ref, self.pid)?;

        ax_begin(ctx, window_ref)?;
        let minimized = get_bool_attr(ctx, window_ref, &attrs.minimized)?;
        if minimized != Some(false) {
            return Err(UiEngineCode::PermissionDenied);
        }

        validate_element(ctx, &retained.element, self.pid)?;

        // Re-verify process identity immediately before the sole mutating AX
        // call, catching PID reuse / exec.
        verify_process(ctx, &self.identity())?;
        ctx.check()?;

        match action {
            ComputerAction::Click => {
                let actions = copy_action_names(ctx, &retained.element)?;
                if actions.len() > MAX_ACTION_NAMES {
                    return Err(UiEngineCode::BoundsExceeded);
                }
                if !actions.iter().any(|a| a == "AXPress") {
                    return Err(UiEngineCode::Denied);
                }
                ctx.check()?;
                let press = make_cfstring("AXPress")?;
                ax_begin(ctx, &retained.element)?;
                verify_process(ctx, &self.identity())?;
                ctx.check()?;
                // SAFETY: retained.element is a live AXUIElement we own; press
                // is a live CFString we own. Exactly one AXPress is issued.
                let err = unsafe {
                    ffi::AXUIElementPerformAction(retained.element.ptr(), press.ptr())
                };
                ctx.check()?;
                if err == ffi::K_AX_ERROR_SUCCESS {
                    Ok(true)
                } else {
                    Err(map_ax_err(err))
                }
            }
            ComputerAction::SetValue => {
                let v = value.as_ref().ok_or(UiEngineCode::Denied)?;
                let cfv = make_cfstring(v)?;
                ax_begin(ctx, &retained.element)?;
                verify_process(ctx, &self.identity())?;
                ctx.check()?;
                // SAFETY: retained.element is a live AXUIElement we own; attrs
                // .value is the exact pinned AXValue attribute name; cfv is a
                // live CFString we own. Exactly one set is issued.
                let err = unsafe {
                    ffi::AXUIElementSetAttributeValue(
                        retained.element.ptr(),
                        attrs.value.ptr(),
                        cfv.ptr(),
                    )
                };
                ctx.check()?;
                if err == ffi::K_AX_ERROR_SUCCESS {
                    Ok(true)
                } else {
                    Err(map_ax_err(err))
                }
            }
        }
    }
}

#[cfg(target_os = "macos")]
fn verify_element_belongs_to_window(
    ctx: OpCtx<'_>,
    el: &RetainedCf,
    window: &RetainedCf,
    pid: u32,
) -> Result<(), UiEngineCode> {
    validate_element(ctx, el, pid)?;
    let window_attr_name = make_cfstring("AXWindow")?;
    let el_window = match copy_attr(ctx, el, &window_attr_name)? {
        Some(w) => w,
        None => return Err(UiEngineCode::Stale),
    };
    if !el_window.is_kind(unsafe { ffi::AXUIElementGetTypeID() }) {
        return Err(UiEngineCode::Stale);
    }
    validate_element(ctx, &el_window, pid)?;
    if !el_window.equal(window) {
        return Err(UiEngineCode::Stale);
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
use std::marker::PhantomData as _NonMacosMarker;


#[cfg(all(test, target_os = "macos"))]
mod accessibility_regressions {
    use super::*;
    use std::sync::{Arc, mpsc};

    #[test]
    fn sibling_label_and_control_must_both_fit_the_visible_container() {
        let window = Rect { x: 0.0, y: 0.0, w: 400.0, h: 200.0 };
        let row = Rect { x: 20.0, y: 50.0, w: 320.0, h: 40.0 };
        let field = Rect { x: 120.0, y: 60.0, w: 200.0, h: 20.0 };
        let label = Rect { x: 30.0, y: 60.0, w: 80.0, h: 20.0 };
        let viewport = row.intersect(&window);
        assert!(control_and_label_visible(viewport, field, label));
        assert!(!control_and_label_visible(viewport, field, Rect { x: 10.0, ..label }));
        assert!(!control_and_label_visible(viewport, Rect { x: 300.0, ..field }, label));
    }

    #[test]
    fn cancelled_capture_releases_handler_while_the_worker_is_still_blocked() {
        let mut backend = MacComputerBackend::new(MacComputerConfig {
            pid: 1, executable: "/fixture".into(), start_seconds: 1,
            start_microseconds: 0, window_title: "Fixture".into(),
        }).unwrap();
        let (cmd_tx, cmd_rx) = mpsc::sync_channel(1);
        let (res_tx, res_rx) = mpsc::sync_channel(1);
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let (retired_tx, retired_rx) = mpsc::channel();
        let revoked = Arc::new(AtomicBool::new(false));
        let flag = revoked.clone();
        let join = std::thread::spawn(move || {
            let Ok(Command::Capture { deadline }) = cmd_rx.recv() else { panic!("expected capture") };
            entered_tx.send(()).unwrap();
            release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            let now_revoked = OpCtx { deadline, cancel: &flag }.check().err();
            drop(res_tx);
            retired_tx.send(now_revoked).unwrap();
        });
        backend.worker = Some(Worker { cmd_tx, res_rx, join: Some(join), cancel: revoked.clone() });

        let cancelled = Arc::new(AtomicBool::new(false));
        let caller_flag = cancelled.clone();
        let (returned_tx, returned_rx) = mpsc::channel();
        let handler = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(10);
            let result = backend.capture(deadline, &|| caller_flag.load(Ordering::Acquire)).err();
            let next = backend.capture(deadline, &|| false).err();
            returned_tx.send((result, next)).unwrap();
        });
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        cancelled.store(true, Ordering::Release);
        let returned = returned_rx.recv_timeout(Duration::from_secs(1));
        let revoked_before_release = revoked.load(Ordering::SeqCst);
        release_tx.send(()).unwrap();
        handler.join().unwrap();
        assert_eq!(returned.unwrap(), (Some(UiEngineCode::Expired), Some(UiEngineCode::BackendUnavailable)));
        assert!(revoked_before_release);
        assert_eq!(retired_rx.recv_timeout(Duration::from_secs(2)).unwrap(), Some(UiEngineCode::Expired));
    }
}
