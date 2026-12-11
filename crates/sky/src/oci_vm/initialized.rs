// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use super::spec::OciSpecSnapshot;

pub const OCI_INIT_BOUNDS: &str = "OCI_INIT_BOUNDS";
pub const INVALID_OCI_INIT: &str = "INVALID_OCI_INIT";

pub struct OciInitExpected<'a> {
    pub cid: &'a str,
    pub nonce: &'a str,
    pub contract_digest: &'a str,
    pub revision: &'a str,
    pub check_id: &'a str,
    pub image: &'a str,
    pub platform_digest: &'a str,
    pub timeout_seconds: u64,
    pub argv: &'a [&'a str],
}

pub struct OciInitSnapshot {
    pub(super) image_stdout_digest: [u8; 32],
    pub(super) container_stdout_digest: [u8; 32],
    pub(super) spec_stdout_digest: [u8; 32],
    pub(super) cid_bytes: [u8; 64],
    pub(super) nonce_bytes: [u8; 32],
}

impl OciInitSnapshot {
    pub fn execution_authority(&self) -> bool {
        false
    }

    pub fn same_boundary(&self, other: &Self) -> bool {
        self.image_stdout_digest == other.image_stdout_digest
            && self.container_stdout_digest == other.container_stdout_digest
            && self.spec_stdout_digest == other.spec_stdout_digest
            && self.cid_bytes == other.cid_bytes
            && self.nonce_bytes == other.nonce_bytes
    }
}

fn is_lower_hex(s: &str) -> bool {
    for b in s.as_bytes() {
        if !matches!(b, b'0'..=b'9' | b'a'..=b'f') {
            return false;
        }
    }
    true
}

fn is_ascii_alnum_dash(s: &str) -> bool {
    for b in s.as_bytes() {
        if !matches!(b, b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' | b'_' | b'.' | b'-') {
            return false;
        }
    }
    true
}

fn is_printable_ascii(s: &str) -> bool {
    for b in s.as_bytes() {
        if *b < 0x20 || *b > 0x7e {
            return false;
        }
    }
    true
}

fn validate_capture(cap: &crate::oci_probe::Capture) -> Result<(), &'static str> {
    if cap.status != crate::oci_probe::CaptureStatus::Completed {
        return Err(INVALID_OCI_INIT);
    }
    if cap.exit_code != Some(0) {
        return Err(INVALID_OCI_INIT);
    }
    if !cap.child_reaped || !cap.pipes_closed || !cap.output_complete {
        return Err(INVALID_OCI_INIT);
    }
    if cap.unreaped_child.is_some() {
        return Err(INVALID_OCI_INIT);
    }
    if cap.signals_before_reap != 0 || cap.signals_after_reap != 0 {
        return Err(INVALID_OCI_INIT);
    }
    if cap.scope_cleanup_verified {
        return Err(INVALID_OCI_INIT);
    }
    if !cap.stderr.is_empty() {
        return Err(INVALID_OCI_INIT);
    }
    if !cap.wall_seconds.is_finite() || cap.wall_seconds < 0.0 || cap.wall_seconds > 10.0 {
        return Err(INVALID_OCI_INIT);
    }
    Ok(())
}

fn get_first_object<'a>(
    val: &'a crate::json::JsonValue,
) -> Result<&'a [(String, crate::json::JsonValue)], &'static str> {
    let arr = match val.as_array() {
        Some(v) => v.as_slice(),
        None => return Err(INVALID_OCI_INIT),
    };
    if arr.len() != 1 {
        return Err(INVALID_OCI_INIT);
    }
    match arr[0].as_object() {
        Some(obj) => Ok(obj.as_slice()),
        None => Err(INVALID_OCI_INIT),
    }
}

fn find_key<'a>(
    obj: &'a [(String, crate::json::JsonValue)],
    key: &str,
) -> Option<&'a crate::json::JsonValue> {
    for (k, v) in obj {
        if k.as_str() == key {
            return Some(v);
        }
    }
    None
}

fn req_str<'a>(
    obj: &'a [(String, crate::json::JsonValue)],
    key: &str,
) -> Result<&'a str, &'static str> {
    match find_key(obj, key) {
        Some(val) => match val.as_str() {
            Some(s) => Ok(s),
            None => Err(INVALID_OCI_INIT),
        },
        None => Err(INVALID_OCI_INIT),
    }
}

fn req_bool(obj: &[(String, crate::json::JsonValue)], key: &str) -> Result<bool, &'static str> {
    match find_key(obj, key) {
        Some(val) => match val.as_bool() {
            Some(b) => Ok(b),
            None => Err(INVALID_OCI_INIT),
        },
        None => Err(INVALID_OCI_INIT),
    }
}

fn req_u64(obj: &[(String, crate::json::JsonValue)], key: &str) -> Result<u64, &'static str> {
    match find_key(obj, key) {
        Some(val) => match val.as_u64() {
            Some(n) => Ok(n),
            None => Err(INVALID_OCI_INIT),
        },
        None => Err(INVALID_OCI_INIT),
    }
}

fn req_obj<'a>(
    obj: &'a [(String, crate::json::JsonValue)],
    key: &str,
) -> Result<&'a [(String, crate::json::JsonValue)], &'static str> {
    match find_key(obj, key) {
        Some(val) => match val.as_object() {
            Some(o) => Ok(o.as_slice()),
            None => Err(INVALID_OCI_INIT),
        },
        None => Err(INVALID_OCI_INIT),
    }
}

fn req_arr<'a>(
    obj: &'a [(String, crate::json::JsonValue)],
    key: &str,
) -> Result<&'a [crate::json::JsonValue], &'static str> {
    match find_key(obj, key) {
        Some(val) => match val.as_array() {
            Some(a) => Ok(a.as_slice()),
            None => Err(INVALID_OCI_INIT),
        },
        None => Err(INVALID_OCI_INIT),
    }
}

fn check_empty_array(val: Option<&crate::json::JsonValue>) -> Result<(), &'static str> {
    match val {
        Some(v) => match v.as_array() {
            Some(a) if a.is_empty() => Ok(()),
            _ => Err(INVALID_OCI_INIT),
        },
        None => Err(INVALID_OCI_INIT),
    }
}

fn check_null_or_empty_array(val: Option<&crate::json::JsonValue>) -> Result<(), &'static str> {
    match val {
        Some(crate::json::JsonValue::Null) => Ok(()),
        Some(v) => match v.as_array() {
            Some(a) if a.is_empty() => Ok(()),
            _ => Err(INVALID_OCI_INIT),
        },
        None => Err(INVALID_OCI_INIT),
    }
}

fn check_null_or_empty_obj(val: Option<&crate::json::JsonValue>) -> Result<(), &'static str> {
    match val {
        Some(crate::json::JsonValue::Null) => Ok(()),
        Some(v) => match v.as_object() {
            Some(o) if o.is_empty() => Ok(()),
            _ => Err(INVALID_OCI_INIT),
        },
        None => Err(INVALID_OCI_INIT),
    }
}

fn check_empty_obj(val: Option<&crate::json::JsonValue>) -> Result<(), &'static str> {
    match val {
        Some(v) => match v.as_object() {
            Some(o) if o.is_empty() => Ok(()),
            _ => Err(INVALID_OCI_INIT),
        },
        None => Err(INVALID_OCI_INIT),
    }
}

fn validate_image_obj(
    img: &[(String, crate::json::JsonValue)],
    e: &OciInitExpected<'_>,
) -> Result<&'static str, &'static str> {
    let id = req_str(img, "Id")?;
    if id.len() != 64 || !is_lower_hex(id) {
        return Err(INVALID_OCI_INIT);
    }
    let digest = req_str(img, "Digest")?;
    let expected_repo_prefix = match e.argv.first().copied() {
        Some("/usr/local/cargo/bin/cargo") | Some("/usr/local/cargo/bin/rustc") => {
            "docker.io/library/rust@"
        }
        Some("/usr/local/bin/python3") => "docker.io/library/python@",
        Some("/usr/local/bin/node") => "docker.io/library/node@",
        _ => return Err(INVALID_OCI_INIT),
    };
    let expected_digest = match e.image.strip_prefix(expected_repo_prefix) {
        Some(d) => d,
        None => return Err(INVALID_OCI_INIT),
    };
    if digest != expected_digest {
        return Err(INVALID_OCI_INIT);
    }
    if req_str(img, "Os")? != "linux" {
        return Err(INVALID_OCI_INIT);
    }
    if req_str(img, "Architecture")? != "arm64" {
        return Err(INVALID_OCI_INIT);
    }

    let repo_digests_arr = req_arr(img, "RepoDigests")?;
    if repo_digests_arr.is_empty() || repo_digests_arr.len() > 64 {
        return Err(INVALID_OCI_INIT);
    }

    let mut has_image = false;
    let mut has_platform = false;
    for (i, item) in repo_digests_arr.iter().enumerate() {
        let s = match item.as_str() {
            Some(s) if !s.is_empty() && s.len() <= 256 => s,
            _ => return Err(INVALID_OCI_INIT),
        };
        for prev in &repo_digests_arr[..i] {
            if let Some(prev_s) = prev.as_str() {
                if prev_s == s {
                    return Err(INVALID_OCI_INIT);
                }
            }
        }
        if s == e.image {
            has_image = true;
        }
        if let Some(rest) = s.strip_prefix(expected_repo_prefix) {
            if rest == e.platform_digest {
                has_platform = true;
            }
        }
    }

    if !has_image || !has_platform {
        return Err(INVALID_OCI_INIT);
    }

    Ok(INVALID_OCI_INIT)
}

const OCI_INIT_GATE_SCRIPT: &str = "set -eu\nIFS= read -r SKY_GATE_TOKEN\ntest \"$SKY_GATE_TOKEN\" = \"$1\" || exit 125\nshift\nexec \"$@\"\n";

pub fn validate_initialized_container(
    image: &crate::oci_probe::Capture,
    container: &crate::oci_probe::Capture,
    spec: &OciSpecSnapshot,
    e: &OciInitExpected<'_>,
) -> Result<OciInitSnapshot, &'static str> {
    validate_with_limit(image, container, spec, e, 60)
}
pub fn validate_initialized_container_with_budget(
    image: &crate::oci_probe::Capture,
    container: &crate::oci_probe::Capture,
    spec: &OciSpecSnapshot,
    e: &OciInitExpected<'_>,
) -> Result<OciInitSnapshot, &'static str> {
    validate_with_limit(image, container, spec, e, 3600)
}
fn validate_with_limit(
    image: &crate::oci_probe::Capture,
    container: &crate::oci_probe::Capture,
    spec: &OciSpecSnapshot,
    e: &OciInitExpected<'_>,
    maximum_seconds: u64,
) -> Result<OciInitSnapshot, &'static str> {
    validate_inputs(image, container, spec, e, maximum_seconds)?;
    let img_str = match std::str::from_utf8(&image.stdout) {
        Ok(s) => s,
        Err(_) => return Err(INVALID_OCI_INIT),
    };
    let cnt_str = match std::str::from_utf8(&container.stdout) {
        Ok(s) => s,
        Err(_) => return Err(INVALID_OCI_INIT),
    };

    let img_json = match crate::json::parse(img_str) {
        Ok(j) => j,
        Err(_) => return Err(INVALID_OCI_INIT),
    };
    let cnt_json = match crate::json::parse(cnt_str) {
        Ok(j) => j,
        Err(_) => return Err(INVALID_OCI_INIT),
    };

    let img_obj = get_first_object(&img_json)?;
    let cnt_obj = get_first_object(&cnt_json)?;

    validate_image_obj(img_obj, e)?;
    let image_id = req_str(img_obj, "Id")?;

    validate_identity(cnt_obj, e, image_id)?;
    validate_initial_state(cnt_obj)?;
    validate_command(cnt_obj, e)?;
    validate_host_config(cnt_obj, e)?;
    validate_mounts(cnt_obj, e)?;
    let mut cid_bytes = [0u8; 64];
    cid_bytes.copy_from_slice(&spec.cid_bytes);
    let mut nonce_bytes = [0u8; 32];
    nonce_bytes.copy_from_slice(&spec.nonce_bytes);

    Ok(OciInitSnapshot {
        image_stdout_digest: crate::sha256::digest(&image.stdout),
        container_stdout_digest: crate::sha256::digest(&container.stdout),
        spec_stdout_digest: spec.stdout_digest,
        cid_bytes,
        nonce_bytes,
    })
}
fn validate_inputs(
    image: &crate::oci_probe::Capture,
    container: &crate::oci_probe::Capture,
    spec: &OciSpecSnapshot,
    e: &OciInitExpected<'_>,
    maximum_seconds: u64,
) -> Result<(), &'static str> {
    if image.stdout.is_empty() || image.stdout.len() > 65536 {
        return Err(OCI_INIT_BOUNDS);
    }
    if image.stderr.len() > 65536 {
        return Err(OCI_INIT_BOUNDS);
    }
    if container.stdout.is_empty() || container.stdout.len() > 65536 {
        return Err(OCI_INIT_BOUNDS);
    }
    if container.stderr.len() > 65536 {
        return Err(OCI_INIT_BOUNDS);
    }

    if e.cid.is_empty() || e.cid.len() > 64 {
        return Err(OCI_INIT_BOUNDS);
    }
    if e.nonce.is_empty() || e.nonce.len() > 32 {
        return Err(OCI_INIT_BOUNDS);
    }
    if e.contract_digest.is_empty() || e.contract_digest.len() > 64 {
        return Err(OCI_INIT_BOUNDS);
    }
    if e.revision.is_empty() || e.revision.len() > 64 {
        return Err(OCI_INIT_BOUNDS);
    }
    if e.check_id.is_empty() || e.check_id.len() > 64 {
        return Err(OCI_INIT_BOUNDS);
    }
    if e.image.is_empty() || e.image.len() > 128 {
        return Err(OCI_INIT_BOUNDS);
    }
    if e.platform_digest.is_empty() || e.platform_digest.len() > 71 {
        return Err(OCI_INIT_BOUNDS);
    }

    if e.argv.is_empty() || e.argv.len() > 32 {
        return Err(OCI_INIT_BOUNDS);
    }
    let mut agg_len: usize = 0;
    for arg in e.argv {
        if arg.is_empty() || arg.len() > 1024 {
            return Err(OCI_INIT_BOUNDS);
        }
        agg_len = match agg_len.checked_add(arg.len()) {
            Some(sum) => sum,
            None => return Err(OCI_INIT_BOUNDS),
        };
        if agg_len > 8192 {
            return Err(OCI_INIT_BOUNDS);
        }
    }

    if e.cid.len() != 64 || !is_lower_hex(e.cid) {
        return Err(INVALID_OCI_INIT);
    }
    if e.contract_digest.len() != 64 || !is_lower_hex(e.contract_digest) {
        return Err(INVALID_OCI_INIT);
    }
    if e.revision.len() != 64 || !is_lower_hex(e.revision) {
        return Err(INVALID_OCI_INIT);
    }
    if e.nonce.len() != 32 || !is_lower_hex(e.nonce) {
        return Err(INVALID_OCI_INIT);
    }
    if !is_ascii_alnum_dash(e.check_id) {
        return Err(INVALID_OCI_INIT);
    }

    let expected_image_prefix = match e.argv[0] {
        "/usr/local/cargo/bin/cargo" | "/usr/local/cargo/bin/rustc" => {
            "docker.io/library/rust@sha256:"
        }
        "/usr/local/bin/python3" => "docker.io/library/python@sha256:",
        "/usr/local/bin/node" => "docker.io/library/node@sha256:",
        _ => return Err(INVALID_OCI_INIT),
    };
    let img_hex = match e.image.strip_prefix(expected_image_prefix) {
        Some(h) => h,
        None => return Err(INVALID_OCI_INIT),
    };
    if img_hex.len() != 64 || !is_lower_hex(img_hex) {
        return Err(INVALID_OCI_INIT);
    }

    let sha_prefix = "sha256:";
    let platform_hex = match e.platform_digest.strip_prefix(sha_prefix) {
        Some(h) => h,
        None => return Err(INVALID_OCI_INIT),
    };
    if platform_hex.len() != 64 || !is_lower_hex(platform_hex) {
        return Err(INVALID_OCI_INIT);
    }

    if e.timeout_seconds < 1 || e.timeout_seconds > maximum_seconds {
        return Err(INVALID_OCI_INIT);
    }

    let first_arg = e.argv[0];
    if first_arg != "/usr/local/cargo/bin/cargo"
        && first_arg != "/usr/local/cargo/bin/rustc"
        && first_arg != "/usr/local/bin/python3"
        && first_arg != "/usr/local/bin/node"
    {
        return Err(INVALID_OCI_INIT);
    }
    if first_arg == "/usr/local/bin/python3" || first_arg == "/usr/local/bin/node" {
        for arg in e.argv {
            if arg.is_empty() || arg.chars().any(|c| c.is_control()) {
                return Err(INVALID_OCI_INIT);
            }
        }
    } else {
        for arg in e.argv {
            if !is_printable_ascii(arg) {
                return Err(INVALID_OCI_INIT);
            }
        }
    }

    if spec.cid_bytes.as_slice() != e.cid.as_bytes() {
        return Err(INVALID_OCI_INIT);
    }
    if spec.nonce_bytes.as_slice() != e.nonce.as_bytes() {
        return Err(INVALID_OCI_INIT);
    }

    validate_capture(image)?;
    validate_capture(container)?;

    Ok(())
}
type Object<'a> = &'a [(String, crate::json::JsonValue)];
fn validate_identity(
    cnt_obj: Object<'_>,
    e: &OciInitExpected<'_>,
    image_id: &str,
) -> Result<(), &'static str> {
    if req_str(cnt_obj, "Id")? != e.cid {
        return Err(INVALID_OCI_INIT);
    }

    let cnt_name = req_str(cnt_obj, "Name")?;
    let name_prefix = "sky-m3b-native-";
    let name_nonce = match cnt_name.strip_prefix(name_prefix) {
        Some(n) => n,
        None => return Err(INVALID_OCI_INIT),
    };
    if name_nonce != e.nonce {
        return Err(INVALID_OCI_INIT);
    }

    if req_str(cnt_obj, "Image")? != image_id {
        return Err(INVALID_OCI_INIT);
    }
    if req_str(cnt_obj, "ImageDigest")? != e.platform_digest {
        return Err(INVALID_OCI_INIT);
    }
    if req_str(cnt_obj, "ImageName")? != e.image {
        return Err(INVALID_OCI_INIT);
    }

    if req_u64(cnt_obj, "RestartCount")? != 0 {
        return Err(INVALID_OCI_INIT);
    }
    if req_bool(cnt_obj, "IsInfra")? {
        return Err(INVALID_OCI_INIT);
    }
    if req_bool(cnt_obj, "IsService")? {
        return Err(INVALID_OCI_INIT);
    }
    if !req_str(cnt_obj, "Pod")?.is_empty() {
        return Err(INVALID_OCI_INIT);
    }
    if !req_str(cnt_obj, "Namespace")?.is_empty() {
        return Err(INVALID_OCI_INIT);
    }
    check_empty_array(find_key(cnt_obj, "Dependencies"))?;
    check_empty_array(find_key(cnt_obj, "ExecIDs"))?;
    check_null_or_empty_array(find_key(cnt_obj, "BoundingCaps"))?;
    check_null_or_empty_array(find_key(cnt_obj, "EffectiveCaps"))?;

    let config_path = req_str(cnt_obj, "OCIConfigPath")?;
    let p1 = "/var/home/core/.local/share/containers/storage/overlay-containers/";
    let p2 = "/userdata/config.json";
    let config_cid = match config_path
        .strip_prefix(p1)
        .and_then(|r| r.strip_suffix(p2))
    {
        Some(c) => c,
        None => return Err(INVALID_OCI_INIT),
    };
    if config_cid != e.cid {
        return Err(INVALID_OCI_INIT);
    }

    Ok(())
}
fn validate_initial_state(cnt_obj: Object<'_>) -> Result<(), &'static str> {
    let state = req_obj(cnt_obj, "State")?;
    if req_str(state, "Status")? != "initialized" {
        return Err(INVALID_OCI_INIT);
    }
    if req_bool(state, "Running")? {
        return Err(INVALID_OCI_INIT);
    }
    if req_bool(state, "Paused")? {
        return Err(INVALID_OCI_INIT);
    }
    if req_bool(state, "Restarting")? {
        return Err(INVALID_OCI_INIT);
    }
    if req_bool(state, "OOMKilled")? {
        return Err(INVALID_OCI_INIT);
    }
    if req_bool(state, "Dead")? {
        return Err(INVALID_OCI_INIT);
    }
    if req_u64(state, "ExitCode")? != 0 {
        return Err(INVALID_OCI_INIT);
    }
    if !req_str(state, "Error")?.is_empty() {
        return Err(INVALID_OCI_INIT);
    }
    if req_str(state, "StartedAt")? != "0001-01-01T00:00:00Z" {
        return Err(INVALID_OCI_INIT);
    }
    if req_str(state, "FinishedAt")? != "0001-01-01T00:00:00Z" {
        return Err(INVALID_OCI_INIT);
    }
    if req_str(state, "OciVersion")? != "1.3.0" {
        return Err(INVALID_OCI_INIT);
    }
    let pid = req_u64(state, "Pid")?;
    if pid == 0 || pid > u32::MAX as u64 {
        return Err(INVALID_OCI_INIT);
    }
    let conmon_pid = req_u64(state, "ConmonPid")?;
    if conmon_pid == 0 || conmon_pid > u32::MAX as u64 {
        return Err(INVALID_OCI_INIT);
    }

    Ok(())
}
fn validate_command(cnt_obj: Object<'_>, e: &OciInitExpected<'_>) -> Result<(), &'static str> {
    let config = req_obj(cnt_obj, "Config")?;
    if req_str(config, "Image")? != e.image {
        return Err(INVALID_OCI_INIT);
    }
    if req_str(config, "User")? != "501:501" {
        return Err(INVALID_OCI_INIT);
    }
    if req_str(config, "WorkingDir")? != "/work" {
        return Err(INVALID_OCI_INIT);
    }
    if req_str(config, "Umask")? != "0022" {
        return Err(INVALID_OCI_INIT);
    }
    if req_u64(config, "Timeout")? != e.timeout_seconds {
        return Err(INVALID_OCI_INIT);
    }
    if req_bool(config, "Tty")? {
        return Err(INVALID_OCI_INIT);
    }
    if !req_bool(config, "OpenStdin")? {
        return Err(INVALID_OCI_INIT);
    }
    if req_bool(config, "StdinOnce")? {
        return Err(INVALID_OCI_INIT);
    }
    if req_bool(config, "AttachStdin")? {
        return Err(INVALID_OCI_INIT);
    }
    if req_bool(config, "AttachStdout")? {
        return Err(INVALID_OCI_INIT);
    }
    if req_bool(config, "AttachStderr")? {
        return Err(INVALID_OCI_INIT);
    }

    let ep = req_arr(config, "Entrypoint")?;
    if ep.len() != 1 || ep[0].as_str() != Some("/bin/sh") {
        return Err(INVALID_OCI_INIT);
    }

    let cmd = req_arr(config, "Cmd")?;
    if cmd.len() != 4 + e.argv.len() {
        return Err(INVALID_OCI_INIT);
    }
    if cmd[0].as_str() != Some("-c") {
        return Err(INVALID_OCI_INIT);
    }
    if cmd[1].as_str() != Some(OCI_INIT_GATE_SCRIPT) {
        return Err(INVALID_OCI_INIT);
    }
    if cmd[2].as_str() != Some("--") {
        return Err(INVALID_OCI_INIT);
    }
    if cmd[3].as_str() != Some(e.nonce) {
        return Err(INVALID_OCI_INIT);
    }
    for (i, expected_arg) in e.argv.iter().enumerate() {
        if cmd[4 + i].as_str() != Some(*expected_arg) {
            return Err(INVALID_OCI_INIT);
        }
    }

    let hc = req_obj(config, "Healthcheck")?;
    let hc_test = req_arr(hc, "Test")?;
    if hc_test.len() != 1 || hc_test[0].as_str() != Some("NONE") {
        return Err(INVALID_OCI_INIT);
    }

    check_null_or_empty_obj(find_key(config, "Volumes"))?;
    check_null_or_empty_array(find_key(config, "OnBuild"))?;

    let labels = req_obj(config, "Labels")?;
    if labels.is_empty() || labels.len() > 64 {
        return Err(INVALID_OCI_INIT);
    }
    let mut has_owner = false;
    let mut has_nonce = false;
    let mut has_contract = false;
    let mut has_rev = false;
    let mut has_check = false;
    for (k, v) in labels {
        if k.is_empty() || k.len() > 128 {
            return Err(INVALID_OCI_INIT);
        }
        let val_str = match v.as_str() {
            Some(s) if s.len() <= 1024 => s,
            _ => return Err(INVALID_OCI_INIT),
        };
        match k.as_str() {
            "sky.m3b.owner" => {
                if val_str != "sky-native-v1" {
                    return Err(INVALID_OCI_INIT);
                }
                has_owner = true;
            }
            "sky.m3b.nonce" => {
                if val_str != e.nonce {
                    return Err(INVALID_OCI_INIT);
                }
                has_nonce = true;
            }
            "sky.m3b.contract" => {
                if val_str != e.contract_digest {
                    return Err(INVALID_OCI_INIT);
                }
                has_contract = true;
            }
            "sky.m3b.revision" => {
                if val_str != e.revision {
                    return Err(INVALID_OCI_INIT);
                }
                has_rev = true;
            }
            "sky.m3b.check" => {
                if val_str != e.check_id {
                    return Err(INVALID_OCI_INIT);
                }
                has_check = true;
            }
            _ => {}
        }
    }
    if !has_owner || !has_nonce || !has_contract || !has_rev || !has_check {
        return Err(INVALID_OCI_INIT);
    }

    let env = req_arr(config, "Env")?;
    if env.len() != 9 {
        return Err(INVALID_OCI_INIT);
    }
    for (i, item) in env.iter().enumerate() {
        let s = match item.as_str() {
            Some(s) => s,
            None => return Err(INVALID_OCI_INIT),
        };
        for prev in &env[..i] {
            if let Some(prev_s) = prev.as_str() {
                if prev_s == s {
                    return Err(INVALID_OCI_INIT);
                }
            }
        }
    }
    let mut has_h = false;
    let mut has_ch = false;
    let mut has_ctd = false;
    let mut has_cno = false;
    let mut has_rh = false;
    let mut has_p = false;
    let mut has_t = false;
    let mut has_l = false;
    let mut has_host = false;
    let expected_host = &e.cid[..12];
    for item in env {
        let s = item.as_str().unwrap_or("");
        match s {
            "HOME=/scratch/home" => has_h = true,
            "CARGO_HOME=/scratch/cargo" => has_ch = true,
            "CARGO_TARGET_DIR=/scratch/target" => has_ctd = true,
            "CARGO_NET_OFFLINE=true" => has_cno = true,
            "RUSTUP_HOME=/usr/local/rustup" => has_rh = true,
            "PATH=/usr/local/cargo/bin:/usr/local/bin:/usr/bin:/bin" => has_p = true,
            "TMPDIR=/tmp" => has_t = true,
            "LANG=C.UTF-8" => has_l = true,
            _ => {
                if let Some(h) = s.strip_prefix("HOSTNAME=") {
                    if h == expected_host {
                        has_host = true;
                    }
                }
            }
        }
    }
    if !has_h
        || !has_ch
        || !has_ctd
        || !has_cno
        || !has_rh
        || !has_p
        || !has_t
        || !has_l
        || !has_host
    {
        return Err(INVALID_OCI_INIT);
    }

    Ok(())
}
fn validate_host_config(cnt_obj: Object<'_>, e: &OciInitExpected<'_>) -> Result<(), &'static str> {
    let hc_cfg = req_obj(cnt_obj, "HostConfig")?;
    if req_str(hc_cfg, "NetworkMode")? != "none" {
        return Err(INVALID_OCI_INIT);
    }
    if !req_bool(hc_cfg, "ReadonlyRootfs")? {
        return Err(INVALID_OCI_INIT);
    }
    if req_bool(hc_cfg, "Privileged")? {
        return Err(INVALID_OCI_INIT);
    }
    if req_bool(hc_cfg, "AutoRemove")? {
        return Err(INVALID_OCI_INIT);
    }
    if req_bool(hc_cfg, "AutoRemoveImage")? {
        return Err(INVALID_OCI_INIT);
    }
    if req_bool(hc_cfg, "PublishAllPorts")? {
        return Err(INVALID_OCI_INIT);
    }
    check_empty_array(find_key(hc_cfg, "CapAdd"))?;

    let sec_opt = req_arr(hc_cfg, "SecurityOpt")?;
    if sec_opt.len() != 1 || sec_opt[0].as_str() != Some("no-new-privileges") {
        return Err(INVALID_OCI_INIT);
    }

    if req_str(hc_cfg, "PidMode")? != "private" {
        return Err(INVALID_OCI_INIT);
    }
    if req_str(hc_cfg, "IpcMode")? != "private" {
        return Err(INVALID_OCI_INIT);
    }
    if req_str(hc_cfg, "UTSMode")? != "private" {
        return Err(INVALID_OCI_INIT);
    }
    if req_str(hc_cfg, "CgroupMode")? != "private" {
        return Err(INVALID_OCI_INIT);
    }
    if req_str(hc_cfg, "UsernsMode")? != "private" {
        return Err(INVALID_OCI_INIT);
    }
    if req_str(hc_cfg, "CgroupManager")? != "systemd" {
        return Err(INVALID_OCI_INIT);
    }
    if req_str(hc_cfg, "Cgroups")? != "default" {
        return Err(INVALID_OCI_INIT);
    }
    if req_str(hc_cfg, "CgroupParent")? != "user.slice" {
        return Err(INVALID_OCI_INIT);
    }
    if req_u64(hc_cfg, "Memory")? != 536870912 {
        return Err(INVALID_OCI_INIT);
    }
    if req_u64(hc_cfg, "MemorySwap")? != 536870912 {
        return Err(INVALID_OCI_INIT);
    }
    if req_u64(hc_cfg, "PidsLimit")? != 128 {
        return Err(INVALID_OCI_INIT);
    }
    if req_u64(hc_cfg, "CpuPeriod")? != 100000 {
        return Err(INVALID_OCI_INIT);
    }
    if req_u64(hc_cfg, "CpuQuota")? != 100000 {
        return Err(INVALID_OCI_INIT);
    }

    let rp = req_obj(hc_cfg, "RestartPolicy")?;
    if req_str(rp, "Name")? != "no" {
        return Err(INVALID_OCI_INIT);
    }
    if req_u64(rp, "MaximumRetryCount")? != 0 {
        return Err(INVALID_OCI_INIT);
    }

    let log_cfg = req_obj(hc_cfg, "LogConfig")?;
    if req_str(log_cfg, "Type")? != "none" {
        return Err(INVALID_OCI_INIT);
    }

    check_empty_array(find_key(hc_cfg, "Devices"))?;
    check_empty_obj(find_key(hc_cfg, "PortBindings"))?;
    check_null_or_empty_array(find_key(hc_cfg, "VolumesFrom"))?;

    let id_maps = req_obj(hc_cfg, "IDMappings")?;
    let uid_map = req_arr(id_maps, "UidMap")?;
    if uid_map.len() != 3
        || uid_map[0].as_str() != Some("0:1:501")
        || uid_map[1].as_str() != Some("501:0:1")
        || uid_map[2].as_str() != Some("502:502:999499")
    {
        return Err(INVALID_OCI_INIT);
    }
    let gid_map = req_arr(id_maps, "GidMap")?;
    if gid_map.len() != 3
        || gid_map[0].as_str() != Some("0:1:1000")
        || gid_map[1].as_str() != Some("1000:0:1")
        || gid_map[2].as_str() != Some("1001:1001:999000")
    {
        return Err(INVALID_OCI_INIT);
    }

    let binds = req_arr(hc_cfg, "Binds")?;
    if binds.len() != 1 {
        return Err(INVALID_OCI_INIT);
    }
    let b0 = match binds[0].as_str() {
        Some(s) => s,
        None => return Err(INVALID_OCI_INIT),
    };
    let bp1 = "/var/home/core/sky-stage/run-";
    let bp2 = "/work:/work:ro,rprivate,rbind";
    let bind_nonce = match b0.strip_prefix(bp1).and_then(|r| r.strip_suffix(bp2)) {
        Some(n) => n,
        None => return Err(INVALID_OCI_INIT),
    };
    if bind_nonce != e.nonce {
        return Err(INVALID_OCI_INIT);
    }

    let tmpfs = req_obj(hc_cfg, "Tmpfs")?;
    if tmpfs.len() != 3 {
        return Err(INVALID_OCI_INIT);
    }
    for (k, v) in tmpfs {
        let val_str = match v.as_str() {
            Some(s) => s,
            None => return Err(INVALID_OCI_INIT),
        };
        match k.as_str() {
            "/tmp" => {
                if val_str != "rw,nosuid,nodev,size=16777216,rprivate" {
                    return Err(INVALID_OCI_INIT);
                }
            }
            "/scratch" => {
                if val_str != "rw,nosuid,nodev,size=268435456,mode=1777,rprivate" {
                    return Err(INVALID_OCI_INIT);
                }
            }
            "/run/secrets" => {
                if val_str != "ro,nosuid,nodev,noexec,size=65536,mode=0555,rprivate" {
                    return Err(INVALID_OCI_INIT);
                }
            }
            _ => return Err(INVALID_OCI_INIT),
        }
    }

    Ok(())
}
fn validate_mounts(cnt_obj: Object<'_>, e: &OciInitExpected<'_>) -> Result<(), &'static str> {
    let mounts = req_arr(cnt_obj, "Mounts")?;
    if mounts.len() != 1 {
        return Err(INVALID_OCI_INIT);
    }
    let m0 = match mounts[0].as_object() {
        Some(o) => o.as_slice(),
        None => return Err(INVALID_OCI_INIT),
    };
    for (k, _) in m0 {
        match k.as_str() {
            "Type" | "Source" | "Destination" | "Driver" | "Mode" | "Options" | "RW"
            | "Propagation" => {}
            _ => return Err(INVALID_OCI_INIT),
        }
    }
    if req_str(m0, "Type")? != "bind" {
        return Err(INVALID_OCI_INIT);
    }
    let m_source = req_str(m0, "Source")?;
    let mp1 = "/var/home/core/sky-stage/run-";
    let mp2 = "/work";
    let m_nonce = match m_source.strip_prefix(mp1).and_then(|r| r.strip_suffix(mp2)) {
        Some(n) => n,
        None => return Err(INVALID_OCI_INIT),
    };
    if m_nonce != e.nonce {
        return Err(INVALID_OCI_INIT);
    }
    if req_str(m0, "Destination")? != "/work" {
        return Err(INVALID_OCI_INIT);
    }
    if !req_str(m0, "Driver")?.is_empty() {
        return Err(INVALID_OCI_INIT);
    }
    if !req_str(m0, "Mode")?.is_empty() {
        return Err(INVALID_OCI_INIT);
    }
    let m_opts = req_arr(m0, "Options")?;
    if m_opts.len() != 1 || m_opts[0].as_str() != Some("rbind") {
        return Err(INVALID_OCI_INIT);
    }
    if req_bool(m0, "RW")? {
        return Err(INVALID_OCI_INIT);
    }
    if req_str(m0, "Propagation")? != "rprivate" {
        return Err(INVALID_OCI_INIT);
    }

    Ok(())
}
