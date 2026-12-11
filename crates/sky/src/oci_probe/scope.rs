// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use super::attach::{
    INVALID_NATIVE_ATTACH, NATIVE_ATTACH_BOUNDS, STALE_NATIVE_ATTACH, UNSUPPORTED_PLATFORM,
    check_argv_bounds, check_boot_uuid, check_capture_bounds, check_capture_metadata,
    check_context_bounds,
};
use super::cleanup::{
    FixedCleanupCmdRole, INVALID_NATIVE_SCOPE, NativeCleanupCapture, check_cleanup_capture_base,
    execute_fixed_cleanup_command,
};
use super::{Capture, GuestRole, guest_probe, valid_home};

pub(crate) struct NativeCreatedScopeRequest<'a> {
    pub(crate) home: &'a std::path::Path,
    pub(crate) context: &'a crate::oci_roles::Context<'a>,
    pub(crate) argv: &'a [&'a str],
    pub(crate) create_capture: &'a Capture,
    pub(crate) boot_capture: &'a Capture,
    pub(crate) stored: &'a crate::oci_vm::StoredSnapshot,
    pub(crate) connected: &'a crate::oci_vm::ConnectedSnapshot,
    pub(crate) host: &'a crate::oci_vm::HostSnapshot,
}

pub(crate) struct NativeCreatedScopeBinding {
    pub(super) cid: String,
    pub(super) nonce: String,
    pub(super) cgroup_path: String,
    pub(super) boot_uuid: String,
    pub(super) boundary_digest: [u8; 32],
    pub(super) create_digest: [u8; 32],
}

impl NativeCreatedScopeBinding {
    pub(crate) fn cid(&self) -> &str {
        &self.cid
    }
}

pub(crate) struct NativeCreatedCleanupPreflight {
    pub(super) fresh_host: crate::oci_vm::HostSnapshot,
    cgroup_target: String,
}

pub(super) fn compute_boundary_digest(
    home: &std::path::Path,
    context: &crate::oci_roles::Context<'_>,
    argv: &[&str],
) -> Result<[u8; 32], &'static str> {
    let mut buf = Vec::with_capacity(1024);
    buf.extend_from_slice(b"SKY_CREATED_SCOPE_V1");

    let home_bytes = home
        .as_os_str()
        .to_str()
        .ok_or(NATIVE_ATTACH_BOUNDS)?
        .as_bytes();
    buf.extend_from_slice(&(home_bytes.len() as u64).to_le_bytes());
    buf.extend_from_slice(home_bytes);

    let str_fields: [&str; 13] = [
        context.podman,
        context.machine,
        context.connection,
        context.image,
        context.platform_digest,
        context.host_stage,
        context.configured_stage,
        context.canonical_stage,
        context.share_tag,
        context.nonce,
        context.contract_digest,
        context.revision,
        context.check_id,
    ];

    for s in str_fields {
        let b = s.as_bytes();
        buf.extend_from_slice(&(b.len() as u64).to_le_bytes());
        buf.extend_from_slice(b);
    }

    let u32_fields: [u32; 5] = [
        context.host_uid,
        context.host_gid,
        context.guest_uid,
        context.guest_gid,
        context.container_gid,
    ];

    for val in u32_fields {
        buf.extend_from_slice(&val.to_le_bytes());
    }

    buf.extend_from_slice(&context.timeout_seconds.to_le_bytes());

    buf.extend_from_slice(&(argv.len() as u64).to_le_bytes());
    for arg in argv {
        let b = arg.as_bytes();
        buf.extend_from_slice(&(b.len() as u64).to_le_bytes());
        buf.extend_from_slice(b);
    }

    Ok(crate::sha256::digest(&buf))
}

pub(crate) fn native_created_scope_bind(
    request: &NativeCreatedScopeRequest<'_>,
    fresh_host: &crate::oci_vm::HostSnapshot,
) -> Result<NativeCreatedScopeBinding, &'static str> {
    if !cfg!(target_os = "linux") && !cfg!(target_os = "macos") {
        return Err(UNSUPPORTED_PLATFORM);
    }

    let home_str = request
        .home
        .as_os_str()
        .to_str()
        .ok_or(NATIVE_ATTACH_BOUNDS)?;
    if home_str.is_empty() || home_str.len() > 4096 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    check_context_bounds(request.context)?;
    check_argv_bounds(request.argv)?;
    check_capture_bounds(request.create_capture)?;
    check_capture_bounds(request.boot_capture)?;

    if request.boot_capture.stdout.len() > 37 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    if !valid_home(request.home) {
        return Err(INVALID_NATIVE_SCOPE);
    }

    let _plan = crate::oci_roles::plan_with_budget(
        request.context,
        crate::oci_roles::Role::Create { argv: request.argv },
    )?;

    check_capture_metadata(request.create_capture)?;
    check_capture_metadata(request.boot_capture)?;

    check_boot_uuid(&request.boot_capture.stdout)?;
    let boot_uuid_bytes = if request.boot_capture.stdout.len() == 37 {
        &request.boot_capture.stdout[..36]
    } else {
        &request.boot_capture.stdout[..]
    };
    let boot_uuid = std::str::from_utf8(boot_uuid_bytes)
        .map_err(|_| INVALID_NATIVE_ATTACH)?
        .to_string();

    if request.create_capture.stdout.len() != 65 {
        return Err(INVALID_NATIVE_ATTACH);
    }
    if request.create_capture.stdout[64] != b'\n' {
        return Err(INVALID_NATIVE_ATTACH);
    }
    for &b in &request.create_capture.stdout[..64] {
        if !matches!(b, b'0'..=b'9' | b'a'..=b'f') {
            return Err(INVALID_NATIVE_ATTACH);
        }
    }
    let cid = std::str::from_utf8(&request.create_capture.stdout[..64])
        .map_err(|_| INVALID_NATIVE_ATTACH)?
        .to_string();

    let cgroup_path = format!(
        "/user.slice/user-{}.slice/user@{}.service/user.slice/libpod-{}.scope",
        request.context.guest_uid, request.context.guest_uid, cid
    );

    let create_digest = crate::sha256::digest(&request.create_capture.stdout);
    let boundary_digest = compute_boundary_digest(request.home, request.context, request.argv)?;

    fresh_host.verify_current()?;
    request.stored.verify_current()?;
    request.connected.verify_current()?;
    request.host.verify_current()?;

    Ok(NativeCreatedScopeBinding {
        cid,
        nonce: request.context.nonce.to_string(),
        cgroup_path,
        boot_uuid,
        boundary_digest,
        create_digest,
    })
}

pub(crate) fn native_created_cleanup_preflight(
    request: &NativeCreatedScopeRequest<'_>,
    scope: &NativeCreatedScopeBinding,
) -> Result<NativeCreatedCleanupPreflight, &'static str> {
    if !cfg!(target_os = "linux") && !cfg!(target_os = "macos") {
        return Err(UNSUPPORTED_PLATFORM);
    }

    let home_str = request
        .home
        .as_os_str()
        .to_str()
        .ok_or(NATIVE_ATTACH_BOUNDS)?;
    if home_str.is_empty() || home_str.len() > 4096 {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    check_context_bounds(request.context)?;
    check_argv_bounds(request.argv)?;
    check_capture_bounds(request.create_capture)?;
    check_capture_bounds(request.boot_capture)?;

    if scope.cid.is_empty()
        || scope.cid.len() > 64
        || scope.nonce.is_empty()
        || scope.nonce.len() > 32
        || scope.cgroup_path.is_empty()
        || scope.cgroup_path.len() > 256
        || scope.boot_uuid.is_empty()
        || scope.boot_uuid.len() > 36
    {
        return Err(NATIVE_ATTACH_BOUNDS);
    }

    let recomputed = native_created_scope_bind(request, request.host)?;

    if recomputed.cid != scope.cid
        || recomputed.nonce != scope.nonce
        || recomputed.cgroup_path != scope.cgroup_path
        || recomputed.boot_uuid != scope.boot_uuid
        || recomputed.boundary_digest != scope.boundary_digest
        || recomputed.create_digest != scope.create_digest
    {
        return Err(INVALID_NATIVE_SCOPE);
    }

    let cgroup_target = format!("/sys/fs/cgroup{}", scope.cgroup_path);

    let host_expected = crate::oci_vm::HostExpected {
        host_stage: std::path::Path::new(request.context.host_stage),
        share_tag: request.context.share_tag,
        host_uid: request.context.host_uid,
        host_gid: request.context.host_gid,
    };

    let fresh_host = crate::oci_vm::read_host_constraints(request.home, &host_expected)?;

    fresh_host.verify_current()?;
    request.stored.verify_current()?;
    request.connected.verify_current()?;
    request.host.verify_current()?;

    Ok(NativeCreatedCleanupPreflight {
        fresh_host,
        cgroup_target,
    })
}

// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

pub(crate) fn native_created_scope_cleanup_validate(
    scope: &NativeCreatedScopeBinding,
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

pub(crate) fn native_created_scope_cleanup_collect(
    request: &NativeCreatedScopeRequest<'_>,
    scope: &NativeCreatedScopeBinding,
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

    let preflight = native_created_cleanup_preflight(request, scope)?;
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
            scope.cid.as_str(),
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
            scope.cid.as_str(),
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
            scope.cid.as_str(),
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

    if let Err(err) = native_created_scope_cleanup_validate(scope, rem_ref, ex_ref, cg_ref, ba_ref)
    {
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
