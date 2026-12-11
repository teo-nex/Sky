// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use super::attach::{
    CANCELLED, INVALID_NATIVE_ATTACH, NATIVE_ATTACH_BOUNDS, NATIVE_ATTACH_INSPECTION_SLOTS,
    NativeAttachCapture, NativeAttachRequest, STALE_NATIVE_ATTACH, UNSUPPORTED_PLATFORM,
    check_boot_uuid, native_attach_barrier_collect_with_budget,
    native_attach_barrier_validate_with_budget, native_attach_preflight_with_budget,
};
use super::{Capture, CaptureStatus, capture::collect_gated_child_with_budget, podman_command};
#[cfg(unix)]
use super::{capture::collect_child, guest_command, valid_home};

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
    let nonce: &str = request.context.nonce;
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
        let _ = (home, context, cid, local_cancel);
        if let FixedCleanupCmdRole::CgroupAbsent(target) = cmd_role {
            let _ = target;
        }
        return Err("INVALID_PROBE");
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        let home_len = home.as_os_str().as_encoded_bytes().len();
        if !(1..=4096).contains(&home_len) {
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
