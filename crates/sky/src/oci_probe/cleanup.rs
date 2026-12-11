// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use super::*;

pub(super) const INVALID_NATIVE_SCOPE: &str = "INVALID_NATIVE_SCOPE";

fn validate_hex64_cid(cid: &str) -> Result<(), &'static str> {
    if cid.len() != 64 {
        return Err(INVALID_NATIVE_SCOPE);
    }
    for &b in cid.as_bytes() {
        if !matches!(b, b'0'..=b'9' | b'a'..=b'f') {
            return Err(INVALID_NATIVE_SCOPE);
        }
    }
    Ok(())
}

pub(super) fn check_cleanup_capture_base(c: &Capture) -> Result<(), &'static str> {
    if c.status != CaptureStatus::Completed {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if !c.child_reaped || !c.pipes_closed || !c.output_complete {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if c.unreaped_child.is_some() {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if c.signals_before_reap != 0 || c.signals_after_reap != 0 {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if c.scope_cleanup_verified {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if !c.stderr.is_empty() {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if !c.wall_seconds.is_finite() || c.wall_seconds < 0.0 || c.wall_seconds > 10.0 {
        return Err(INVALID_NATIVE_SCOPE);
    }
    Ok(())
}

pub(crate) struct NativeScopeBinding {
    pub(super) cid: String,
    pub(super) nonce: String,
    pub(super) cgroup_path: String,
    pub(super) boot_uuid: String,
    pub(super) image_digest: [u8; 32],
    pub(super) initialized_digest: [u8; 32],
    pub(super) spec_digest: [u8; 32],
}

impl NativeScopeBinding {
    pub(crate) fn cid(&self) -> &str {
        &self.cid
    }

    pub(crate) fn cgroup_path(&self) -> &str {
        &self.cgroup_path
    }

    pub(crate) fn execution_authority(&self) -> bool {
        false
    }
}

pub(crate) fn native_scope_bind(
    request: &NativeAttachRequest<'_>,
    fresh_host: &crate::oci_vm::HostSnapshot,
    running: &Capture,
    current_spec: &Capture,
    current_boot: &Capture,
) -> Result<NativeScopeBinding, &'static str> {
    let _running_snapshot = native_attach_barrier_validate_with_budget(
        request,
        fresh_host,
        running,
        current_spec,
        current_boot,
    )?;

    validate_hex64_cid(request.cid)?;

    let running_str = std::str::from_utf8(&running.stdout).map_err(|_| INVALID_NATIVE_SCOPE)?;
    let parsed_json = crate::json::parse(running_str).map_err(|_| INVALID_NATIVE_SCOPE)?;
    let arr = parsed_json.as_array().ok_or(INVALID_NATIVE_SCOPE)?;
    if arr.len() != 1 {
        return Err(INVALID_NATIVE_SCOPE);
    }
    let first_obj = &arr[0];
    let state_obj = first_obj.get("State").ok_or(INVALID_NATIVE_SCOPE)?;
    let cgroup_val = state_obj.get("CgroupPath").ok_or(INVALID_NATIVE_SCOPE)?;
    let cgroup_str = cgroup_val.as_str().ok_or(INVALID_NATIVE_SCOPE)?;

    let expected_cgroup = format!(
        "/user.slice/user-{uid}.slice/user@{uid}.service/user.slice/libpod-{cid}.scope",
        uid = request.context.guest_uid,
        cid = request.cid,
    );

    if cgroup_str != expected_cgroup {
        return Err(INVALID_NATIVE_SCOPE);
    }

    let boot_stdout = &current_boot.stdout;
    let canonical_uuid_bytes = if boot_stdout.len() == 37 {
        &boot_stdout[..36]
    } else {
        &boot_stdout[..]
    };
    let boot_uuid_str =
        std::str::from_utf8(canonical_uuid_bytes).map_err(|_| INVALID_NATIVE_SCOPE)?;

    let image_digest = crate::sha256::digest(&request.image_capture.stdout);
    let initialized_digest = crate::sha256::digest(&request.initialized_capture.stdout);
    let spec_digest = crate::sha256::digest(&current_spec.stdout);

    request
        .stored
        .verify_current()
        .map_err(|_| STALE_NATIVE_ATTACH)?;
    request
        .connected
        .verify_current()
        .map_err(|_| STALE_NATIVE_ATTACH)?;
    request
        .host
        .verify_current()
        .map_err(|_| STALE_NATIVE_ATTACH)?;
    fresh_host
        .verify_current()
        .map_err(|_| STALE_NATIVE_ATTACH)?;

    if request.cancel.load(std::sync::atomic::Ordering::Relaxed) {
        return Err(CANCELLED);
    }

    Ok(NativeScopeBinding {
        cid: request.cid.to_string(),
        nonce: request.context.nonce.to_string(),
        cgroup_path: expected_cgroup,
        boot_uuid: boot_uuid_str.to_string(),
        image_digest,
        initialized_digest,
        spec_digest,
    })
}

pub(crate) fn native_scope_cleanup_validate(
    scope: &NativeScopeBinding,
    remove: &Capture,
    exists: &Capture,
    cgroup_absent: &Capture,
    boot_after: &Capture,
) -> Result<(), &'static str> {
    if remove.stdout.len() > 65536 || remove.stderr.len() > 65536 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }
    if exists.stdout.len() > 65536 || exists.stderr.len() > 65536 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }
    if cgroup_absent.stdout.len() > 65536 || cgroup_absent.stderr.len() > 65536 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }
    if boot_after.stdout.len() > 37 || boot_after.stderr.len() > 65536 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    check_cleanup_capture_base(remove)?;
    check_cleanup_capture_base(exists)?;
    check_cleanup_capture_base(cgroup_absent)?;
    check_cleanup_capture_base(boot_after)?;

    if remove.exit_code != Some(0) {
        return Err(INVALID_NATIVE_SCOPE);
    }
    let remove_stdout = &remove.stdout;
    if remove_stdout.len() != 65 {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if &remove_stdout[..64] != scope.cid.as_bytes() || remove_stdout[64] != b'\n' {
        return Err(INVALID_NATIVE_SCOPE);
    }

    if exists.exit_code != Some(1) {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if !exists.stdout.is_empty() {
        return Err(INVALID_NATIVE_SCOPE);
    }

    if cgroup_absent.exit_code != Some(0) {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if !cgroup_absent.stdout.is_empty() {
        return Err(INVALID_NATIVE_SCOPE);
    }

    if boot_after.exit_code != Some(0) {
        return Err(INVALID_NATIVE_SCOPE);
    }
    check_boot_uuid(&boot_after.stdout).map_err(|_| INVALID_NATIVE_SCOPE)?;

    let boot_bytes = if boot_after.stdout.len() == 37 {
        &boot_after.stdout[..36]
    } else {
        &boot_after.stdout[..]
    };

    if boot_bytes != scope.boot_uuid.as_bytes() {
        return Err(INVALID_NATIVE_SCOPE);
    }

    Ok(())
}

// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

pub(crate) struct NativeOwnedAttachCapture {
    pub(crate) attach: NativeAttachCapture,
    pub(crate) scope: Option<NativeScopeBinding>,
}

pub(crate) fn native_owned_attach_collect(
    request: &NativeAttachRequest<'_>,
) -> Result<NativeOwnedAttachCapture, &'static str> {
    if !cfg!(target_os = "macos") {
        return Err(UNSUPPORTED_PLATFORM);
    }
    let fresh_host: crate::oci_vm::HostSnapshot = native_attach_preflight_with_budget(request)?;
    let plan = crate::oci_roles::plan_with_budget(
        request.context,
        crate::oci_roles::Role::StartAttach { cid: request.cid },
    )?;
    fresh_host.verify_current()?;
    request.stored.verify_current()?;
    request.connected.verify_current()?;
    request.host.verify_current()?;
    if request.cancel.load(std::sync::atomic::Ordering::SeqCst) {
        return Err(CANCELLED);
    }
    let started = std::time::Instant::now();
    let deadline: std::time::Instant = match started.checked_add(request.collector_timeout) {
        Some(deadline) => deadline,
        None => return Err(INVALID_NATIVE_ATTACH),
    };
    let args: Vec<&str> = plan.argv().iter().skip(1).map(String::as_str).collect();
    let mut command = podman_command(request.home, &args, request.cancel)?;
    command
        .env_clear()
        .env("HOME", request.home)
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .env("LANG", "C")
        .current_dir(request.home)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let child = match command.spawn() {
        Ok(child) => child,
        Err(_) => return Err(INVALID_NATIVE_ATTACH),
    };
    let remaining: std::time::Duration =
        deadline.saturating_duration_since(std::time::Instant::now());
    let mut inspections: [Option<Capture>; NATIVE_ATTACH_INSPECTION_SLOTS] =
        std::array::from_fn(|_| None);
    let mut spec_capture: Option<Capture> = None;
    let mut boot_capture: Option<Capture> = None;
    let mut running: Option<crate::oci_vm::OciRunningSnapshot> = None;
    let mut barrier_error: Option<&'static str> = None;
    let mut scope: Option<NativeScopeBinding> = None;
    let nonce: &str = &request.context.nonce;
    let gate = collect_gated_child_with_budget(child, remaining, nonce, request.cancel, || {
        if let Err(reason) = native_attach_barrier_collect_with_budget(
            request,
            &fresh_host,
            &mut inspections,
            &mut spec_capture,
            &mut boot_capture,
            &mut running,
            deadline,
        ) {
            barrier_error = Some(reason);
            return Err(reason);
        }

        let actual_running: &Capture = inspections
            .iter()
            .rev()
            .find_map(|opt| opt.as_ref())
            .ok_or_else(|| {
                barrier_error = Some(INVALID_NATIVE_SCOPE);
                INVALID_NATIVE_SCOPE
            })?;

        let actual_spec: &Capture = match spec_capture.as_ref() {
            Some(cap) => cap,
            None => {
                barrier_error = Some(INVALID_NATIVE_SCOPE);
                return Err(INVALID_NATIVE_SCOPE);
            }
        };

        let actual_boot: &Capture = match boot_capture.as_ref() {
            Some(cap) => cap,
            None => {
                barrier_error = Some(INVALID_NATIVE_SCOPE);
                return Err(INVALID_NATIVE_SCOPE);
            }
        };

        let bound_scope = match native_scope_bind(
            request,
            &fresh_host,
            actual_running,
            actual_spec,
            actual_boot,
        ) {
            Ok(b) => b,
            Err(reason) => {
                barrier_error = Some(reason);
                return Err(reason);
            }
        };
        scope = Some(bound_scope);

        if request.cancel.load(std::sync::atomic::Ordering::Relaxed) {
            barrier_error = Some(CANCELLED);
            return Err(CANCELLED);
        }

        if deadline.saturating_duration_since(std::time::Instant::now())
            < std::time::Duration::from_millis(1000)
        {
            barrier_error = Some(CANCELLED);
            return Err(CANCELLED);
        }

        Ok(())
    });
    Ok(NativeOwnedAttachCapture {
        attach: NativeAttachCapture {
            gate,
            inspections,
            spec_capture,
            boot_capture,
            running,
            fresh_host,
            barrier_error,
        },
        scope,
    })
}
// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

pub(crate) struct NativeCleanupPreflight {
    fresh_host: crate::oci_vm::HostSnapshot,
    cgroup_target: String,
}

impl NativeCleanupPreflight {
    pub(crate) fn execution_authority(&self) -> bool {
        false
    }
}

pub(crate) fn native_scope_cleanup_preflight(
    request: &NativeAttachRequest<'_>,
    scope: &NativeScopeBinding,
) -> Result<NativeCleanupPreflight, &'static str> {
    let home_raw = request.home.as_os_str().as_encoded_bytes();
    if home_raw.is_empty() || home_raw.len() > 4096 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }
    if !valid_home(request.home) {
        return Err(INVALID_NATIVE_ATTACH);
    }

    if request.cid.is_empty() || request.cid.len() > 64 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }
    validate_hex64_cid(request.cid)?;

    check_context_bounds(request.context)?;

    check_capture_bounds(request.image_capture)?;
    check_capture_bounds(request.initialized_capture)?;
    check_capture_bounds(request.original_spec_capture)?;
    check_capture_bounds(request.original_boot_capture)?;

    if request.original_boot_capture.stdout.len() > 37 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    if scope.cid.is_empty() || scope.cid.len() > 64 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }
    if scope.nonce.is_empty() || scope.nonce.len() > 32 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }
    if scope.boot_uuid.len() != 36 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }
    if scope.cgroup_path.is_empty() || scope.cgroup_path.len() > 512 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    if request.cid != scope.cid {
        return Err(INVALID_NATIVE_SCOPE);
    }
    if request.context.nonce != scope.nonce {
        return Err(INVALID_NATIVE_SCOPE);
    }

    check_boot_uuid(&request.original_boot_capture.stdout)?;

    let boot_stdout = &request.original_boot_capture.stdout;
    let canonical_uuid_bytes = if boot_stdout.len() == 37 {
        &boot_stdout[..36]
    } else {
        &boot_stdout[..]
    };
    let canonical_boot_uuid =
        std::str::from_utf8(canonical_uuid_bytes).map_err(|_| INVALID_NATIVE_SCOPE)?;
    if canonical_boot_uuid != scope.boot_uuid {
        return Err(INVALID_NATIVE_SCOPE);
    }

    let image_digest = crate::sha256::digest(&request.image_capture.stdout);
    if image_digest != scope.image_digest {
        return Err(INVALID_NATIVE_SCOPE);
    }

    let initialized_digest = crate::sha256::digest(&request.initialized_capture.stdout);
    if initialized_digest != scope.initialized_digest {
        return Err(INVALID_NATIVE_SCOPE);
    }

    let spec_digest = crate::sha256::digest(&request.original_spec_capture.stdout);
    if spec_digest != scope.spec_digest {
        return Err(INVALID_NATIVE_SCOPE);
    }

    let expected_cgroup = format!(
        "/user.slice/user-{uid}.slice/user@{uid}.service/user.slice/libpod-{cid}.scope",
        uid = request.context.guest_uid,
        cid = request.cid,
    );

    if scope.cgroup_path != expected_cgroup {
        return Err(INVALID_NATIVE_SCOPE);
    }

    let cgroup_target = format!("/sys/fs/cgroup{}", scope.cgroup_path);

    let cleanup_cancel = std::sync::atomic::AtomicBool::new(false);
    let cleanup_request = NativeAttachRequest {
        home: request.home,
        context: request.context,
        initialized_expected: request.initialized_expected,
        spec_expected: request.spec_expected,
        cid: request.cid,
        argv: request.argv,
        collector_timeout: request.collector_timeout,
        image_capture: request.image_capture,
        initialized_capture: request.initialized_capture,
        original_spec_capture: request.original_spec_capture,
        original_boot_capture: request.original_boot_capture,
        initialized: request.initialized,
        original_spec: request.original_spec,
        stored: request.stored,
        connected: request.connected,
        host: request.host,
        cancel: &cleanup_cancel,
    };

    let fresh_host = native_attach_preflight_with_budget(&cleanup_request)?;

    fresh_host
        .verify_current()
        .map_err(|_| STALE_NATIVE_ATTACH)?;
    request
        .stored
        .verify_current()
        .map_err(|_| STALE_NATIVE_ATTACH)?;
    request
        .connected
        .verify_current()
        .map_err(|_| STALE_NATIVE_ATTACH)?;
    request
        .host
        .verify_current()
        .map_err(|_| STALE_NATIVE_ATTACH)?;

    Ok(NativeCleanupPreflight {
        fresh_host,
        cgroup_target,
    })
}

// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

pub(crate) struct NativeCleanupCapture {
    pub(crate) boot_before: Option<Capture>,
    pub(crate) remove: Option<Capture>,
    pub(crate) exists: Option<Capture>,
    pub(crate) cgroup_absent: Option<Capture>,
    pub(crate) boot_after: Option<Capture>,
    pub(crate) fresh_host: Option<crate::oci_vm::HostSnapshot>,
    pub(crate) cleanup_verified: bool,
    pub(crate) error: Option<&'static str>,
}

#[derive(Copy, Clone)]
pub(super) enum FixedCleanupCmdRole<'a> {
    Remove,
    Exists,
    CgroupAbsent(&'a str),
}

pub(super) fn execute_fixed_cleanup_command(
    home: &std::path::Path,
    cmd_role: FixedCleanupCmdRole<'_>,
    context: &crate::oci_roles::Context<'_>,
    cid: &str,
    local_cancel: &std::sync::atomic::AtomicBool,
) -> Result<Capture, &'static str> {
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (home, cmd_role, context, cid, local_cancel);
        return Err("INVALID_PROBE");
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        let home_len = home.as_os_str().as_encoded_bytes().len();
        if home_len < 1 || home_len > 4096 {
            return Err(NATIVE_ATTACH_BOUNDS);
        }
        if !valid_home(home) {
            return Err(INVALID_NATIVE_ATTACH);
        }

        let exe = "/opt/homebrew/bin/podman";
        let mut cmd = match cmd_role {
            FixedCleanupCmdRole::Remove => {
                let plan = crate::oci_roles::plan_with_budget(
                    context,
                    crate::oci_roles::Role::Remove { cid },
                )?;
                let plan_argv = plan.argv();
                if plan_argv.is_empty() || plan_argv[0] != exe {
                    return Err(INVALID_NATIVE_SCOPE);
                }
                let args: Vec<&str> = plan_argv[1..].iter().map(String::as_str).collect();
                podman_command(home, &args, local_cancel)?
            }
            FixedCleanupCmdRole::Exists => {
                let plan = crate::oci_roles::plan_with_budget(
                    context,
                    crate::oci_roles::Role::Exists { cid },
                )?;
                let plan_argv = plan.argv();
                if plan_argv.is_empty() || plan_argv[0] != exe {
                    return Err(INVALID_NATIVE_SCOPE);
                }
                let args: Vec<&str> = plan_argv[1..].iter().map(String::as_str).collect();
                podman_command(home, &args, local_cancel)?
            }
            FixedCleanupCmdRole::CgroupAbsent(cgroup_target) => {
                guest_command(home, &["test", "!", "-e", cgroup_target], local_cancel)?
            }
        };

        cmd.env_clear();
        cmd.env("HOME", home.as_os_str());
        cmd.env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin");
        cmd.env("LANG", "C");
        cmd.current_dir(home);
        cmd.stdin(std::process::Stdio::null());
        cmd.stdout(std::process::Stdio::piped());
        cmd.stderr(std::process::Stdio::piped());

        let child = match cmd.spawn() {
            Ok(c) => c,
            Err(_) => return Err("SPAWN_FAILED"),
        };

        let capture = collect_child(child, std::time::Duration::from_secs(8), local_cancel);
        #[cfg(target_os = "macos")]
        if matches!(cmd_role, FixedCleanupCmdRole::CgroupAbsent(_)) {
            crate::guest_transport::observe(&capture);
        }
        Ok(capture)
    }
}

pub(crate) fn native_scope_cleanup_collect(
    request: &NativeAttachRequest<'_>,
    scope: &NativeScopeBinding,
) -> Result<NativeCleanupCapture, &'static str> {
    let start_instant = std::time::Instant::now();
    let overall_budget = std::time::Duration::from_secs(45);
    let deadline = match start_instant.checked_add(overall_budget) {
        Some(dl) => dl,
        None => return Err(NATIVE_ATTACH_BOUNDS),
    };

    let mut result = NativeCleanupCapture {
        boot_before: None,
        remove: None,
        exists: None,
        cgroup_absent: None,
        boot_after: None,
        fresh_host: None,
        cleanup_verified: false,
        error: None,
    };

    let preflight = native_scope_cleanup_preflight(request, scope)?;
    result.fresh_host = Some(preflight.fresh_host);
    let cgroup_target = preflight.cgroup_target;

    let local_cancel = std::sync::atomic::AtomicBool::new(false);

    // Call 1: BootId before (Reserve: 42250ms)
    {
        let now = std::time::Instant::now();
        let remaining = match deadline.checked_duration_since(now) {
            Some(rem) => rem,
            None => {
                result.error = Some("TIMEOUT");
                return Ok(result);
            }
        };
        if remaining < std::time::Duration::from_millis(42250) {
            result.error = Some("TIMEOUT");
            return Ok(result);
        }

        let cap = match guest_probe(request.home, GuestRole::BootId, &local_cancel) {
            Ok(c) => c,
            Err(err) => {
                result.error = Some(err);
                return Ok(result);
            }
        };

        result.boot_before = Some(cap);

        let now_after = std::time::Instant::now();
        let remaining_after = match deadline.checked_duration_since(now_after) {
            Some(rem) => rem,
            None => {
                result.error = Some("TIMEOUT");
                return Ok(result);
            }
        };
        if remaining_after < std::time::Duration::from_millis(1000) {
            result.error = Some("TIMEOUT");
            return Ok(result);
        }

        let c_ref = match &result.boot_before {
            Some(c) => c,
            None => {
                result.error = Some(INVALID_NATIVE_SCOPE);
                return Ok(result);
            }
        };

        if let Err(err) = check_capture_bounds(c_ref) {
            result.error = Some(err);
            return Ok(result);
        }
        if c_ref.stdout.len() > 37 {
            result.error = Some(NATIVE_ATTACH_BOUNDS);
            return Ok(result);
        }
        if let Err(err) = check_cleanup_capture_base(c_ref) {
            result.error = Some(err);
            return Ok(result);
        }
        if c_ref.exit_code != Some(0) {
            result.error = Some(INVALID_NATIVE_SCOPE);
            return Ok(result);
        }
        if let Err(err) = check_boot_uuid(&c_ref.stdout) {
            result.error = Some(err);
            return Ok(result);
        }
        let boot_bytes = if c_ref.stdout.len() == 37 {
            &c_ref.stdout[..36]
        } else {
            &c_ref.stdout[..]
        };
        if boot_bytes != scope.boot_uuid.as_bytes() {
            result.error = Some(INVALID_NATIVE_SCOPE);
            return Ok(result);
        }
    }

    // Immediately before Remove: recheck retained fresh_host and request snapshots
    {
        let fh = match &result.fresh_host {
            Some(h) => h,
            None => {
                result.error = Some(STALE_NATIVE_ATTACH);
                return Ok(result);
            }
        };
        if fh.verify_current().is_err() {
            result.error = Some(STALE_NATIVE_ATTACH);
            return Ok(result);
        }
        if request.stored.verify_current().is_err() {
            result.error = Some(STALE_NATIVE_ATTACH);
            return Ok(result);
        }
        if request.connected.verify_current().is_err() {
            result.error = Some(STALE_NATIVE_ATTACH);
            return Ok(result);
        }
        if request.host.verify_current().is_err() {
            result.error = Some(STALE_NATIVE_ATTACH);
            return Ok(result);
        }
    }

    // Call 2: Remove (Reserve: 34000ms)
    {
        let now = std::time::Instant::now();
        let remaining = match deadline.checked_duration_since(now) {
            Some(rem) => rem,
            None => {
                result.error = Some("TIMEOUT");
                return Ok(result);
            }
        };
        if remaining < std::time::Duration::from_millis(34000) {
            result.error = Some("TIMEOUT");
            return Ok(result);
        }

        let cap = match execute_fixed_cleanup_command(
            request.home,
            FixedCleanupCmdRole::Remove,
            request.context,
            request.cid,
            &local_cancel,
        ) {
            Ok(c) => c,
            Err(err) => {
                result.error = Some(err);
                return Ok(result);
            }
        };

        result.remove = Some(cap);

        let now_after = std::time::Instant::now();
        let remaining_after = match deadline.checked_duration_since(now_after) {
            Some(rem) => rem,
            None => {
                result.error = Some("TIMEOUT");
                return Ok(result);
            }
        };
        if remaining_after < std::time::Duration::from_millis(1000) {
            result.error = Some("TIMEOUT");
            return Ok(result);
        }

        let c_ref = match &result.remove {
            Some(c) => c,
            None => {
                result.error = Some(INVALID_NATIVE_SCOPE);
                return Ok(result);
            }
        };

        if let Err(err) = check_capture_bounds(c_ref) {
            result.error = Some(err);
            return Ok(result);
        }
        if let Err(err) = check_cleanup_capture_base(c_ref) {
            result.error = Some(err);
            return Ok(result);
        }
        if c_ref.exit_code.is_none() {
            result.error = Some(INVALID_NATIVE_SCOPE);
            return Ok(result);
        }
    }

    // Call 3: Exists (Reserve: 25750ms)
    {
        let now = std::time::Instant::now();
        let remaining = match deadline.checked_duration_since(now) {
            Some(rem) => rem,
            None => {
                result.error = Some("TIMEOUT");
                return Ok(result);
            }
        };
        if remaining < std::time::Duration::from_millis(25750) {
            result.error = Some("TIMEOUT");
            return Ok(result);
        }

        let cap = match execute_fixed_cleanup_command(
            request.home,
            FixedCleanupCmdRole::Exists,
            request.context,
            request.cid,
            &local_cancel,
        ) {
            Ok(c) => c,
            Err(err) => {
                result.error = Some(err);
                return Ok(result);
            }
        };

        result.exists = Some(cap);

        let now_after = std::time::Instant::now();
        let remaining_after = match deadline.checked_duration_since(now_after) {
            Some(rem) => rem,
            None => {
                result.error = Some("TIMEOUT");
                return Ok(result);
            }
        };
        if remaining_after < std::time::Duration::from_millis(1000) {
            result.error = Some("TIMEOUT");
            return Ok(result);
        }

        let c_ref = match &result.exists {
            Some(c) => c,
            None => {
                result.error = Some(INVALID_NATIVE_SCOPE);
                return Ok(result);
            }
        };

        if let Err(err) = check_capture_bounds(c_ref) {
            result.error = Some(err);
            return Ok(result);
        }
        if let Err(err) = check_cleanup_capture_base(c_ref) {
            result.error = Some(err);
            return Ok(result);
        }
        if c_ref.exit_code.is_none() {
            result.error = Some(INVALID_NATIVE_SCOPE);
            return Ok(result);
        }
    }

    // Call 4: CgroupAbsent (Reserve: 17500ms)
    {
        let now = std::time::Instant::now();
        let remaining = match deadline.checked_duration_since(now) {
            Some(rem) => rem,
            None => {
                result.error = Some("TIMEOUT");
                return Ok(result);
            }
        };
        if remaining < std::time::Duration::from_millis(17500) {
            result.error = Some("TIMEOUT");
            return Ok(result);
        }

        let cap = match execute_fixed_cleanup_command(
            request.home,
            FixedCleanupCmdRole::CgroupAbsent(&cgroup_target),
            request.context,
            request.cid,
            &local_cancel,
        ) {
            Ok(c) => c,
            Err(err) => {
                result.error = Some(err);
                return Ok(result);
            }
        };

        result.cgroup_absent = Some(cap);

        let now_after = std::time::Instant::now();
        let remaining_after = match deadline.checked_duration_since(now_after) {
            Some(rem) => rem,
            None => {
                result.error = Some("TIMEOUT");
                return Ok(result);
            }
        };
        if remaining_after < std::time::Duration::from_millis(1000) {
            result.error = Some("TIMEOUT");
            return Ok(result);
        }

        let c_ref = match &result.cgroup_absent {
            Some(c) => c,
            None => {
                result.error = Some(INVALID_NATIVE_SCOPE);
                return Ok(result);
            }
        };

        if let Err(err) = check_capture_bounds(c_ref) {
            result.error = Some(err);
            return Ok(result);
        }
        if let Err(err) = check_cleanup_capture_base(c_ref) {
            result.error = Some(err);
            return Ok(result);
        }
        if c_ref.exit_code.is_none() {
            result.error = Some(INVALID_NATIVE_SCOPE);
            return Ok(result);
        }
    }

    // Call 5: BootId after (Reserve: 9250ms)
    {
        let now = std::time::Instant::now();
        let remaining = match deadline.checked_duration_since(now) {
            Some(rem) => rem,
            None => {
                result.error = Some("TIMEOUT");
                return Ok(result);
            }
        };
        if remaining < std::time::Duration::from_millis(9250) {
            result.error = Some("TIMEOUT");
            return Ok(result);
        }

        let cap = match guest_probe(request.home, GuestRole::BootId, &local_cancel) {
            Ok(c) => c,
            Err(err) => {
                result.error = Some(err);
                return Ok(result);
            }
        };

        result.boot_after = Some(cap);

        let now_after = std::time::Instant::now();
        let remaining_after = match deadline.checked_duration_since(now_after) {
            Some(rem) => rem,
            None => {
                result.error = Some("TIMEOUT");
                return Ok(result);
            }
        };
        if remaining_after < std::time::Duration::from_millis(1000) {
            result.error = Some("TIMEOUT");
            return Ok(result);
        }

        let c_ref = match &result.boot_after {
            Some(c) => c,
            None => {
                result.error = Some(INVALID_NATIVE_SCOPE);
                return Ok(result);
            }
        };

        if let Err(err) = check_capture_bounds(c_ref) {
            result.error = Some(err);
            return Ok(result);
        }
        if c_ref.stdout.len() > 37 {
            result.error = Some(NATIVE_ATTACH_BOUNDS);
            return Ok(result);
        }
        if let Err(err) = check_cleanup_capture_base(c_ref) {
            result.error = Some(err);
            return Ok(result);
        }
        if c_ref.exit_code.is_none() {
            result.error = Some(INVALID_NATIVE_SCOPE);
            return Ok(result);
        }
    }

    // Post-capture validation
    let (rem_ref, ex_ref, cg_ref, ba_ref) = match (
        &result.remove,
        &result.exists,
        &result.cgroup_absent,
        &result.boot_after,
    ) {
        (Some(r), Some(e), Some(c), Some(b)) => (r, e, c, b),
        _ => {
            result.error = Some(INVALID_NATIVE_SCOPE);
            return Ok(result);
        }
    };

    if let Err(err) = native_scope_cleanup_validate(scope, rem_ref, ex_ref, cg_ref, ba_ref) {
        result.error = Some(err);
        return Ok(result);
    }

    // Recheck the initial retained fresh_host, stored, connected, and host snapshots
    let fh = match &result.fresh_host {
        Some(h) => h,
        None => {
            result.error = Some(STALE_NATIVE_ATTACH);
            return Ok(result);
        }
    };
    if fh.verify_current().is_err() {
        result.error = Some(STALE_NATIVE_ATTACH);
        return Ok(result);
    }
    if request.stored.verify_current().is_err() {
        result.error = Some(STALE_NATIVE_ATTACH);
        return Ok(result);
    }
    if request.connected.verify_current().is_err() {
        result.error = Some(STALE_NATIVE_ATTACH);
        return Ok(result);
    }
    if request.host.verify_current().is_err() {
        result.error = Some(STALE_NATIVE_ATTACH);
        return Ok(result);
    }

    let final_now = std::time::Instant::now();
    let final_remaining = match deadline.checked_duration_since(final_now) {
        Some(rem) => rem,
        None => {
            result.error = Some("TIMEOUT");
            return Ok(result);
        }
    };
    if final_remaining < std::time::Duration::from_millis(1000) {
        result.error = Some("TIMEOUT");
        return Ok(result);
    }

    result.cleanup_verified = true;
    result.error = None;

    Ok(result)
}
