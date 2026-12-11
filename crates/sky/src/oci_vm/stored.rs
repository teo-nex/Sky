// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

pub const CONFIG_BOUNDS: &str = "CONFIG_BOUNDS";
pub const INVALID_CONFIG: &str = "INVALID_CONFIG";

pub struct Expected<'a> {
    pub host_stage: &'a str,
    pub share_tag: &'a str,
    pub host_uid: u32,
}

fn is_exact_36_lowercase_hex(tag: &str) -> bool {
    let bytes = tag.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    let mut idx = 0;
    while idx < 36 {
        let b = bytes[idx];
        let is_digit = b >= b'0' && b <= b'9';
        let is_lower_hex = b >= b'a' && b <= b'f';
        if !is_digit && !is_lower_hex {
            return false;
        }
        idx += 1;
    }
    true
}

fn check_str_eq(val: Option<&crate::json::JsonValue>, expected: &str) -> Result<(), &'static str> {
    match val {
        Some(v) => match v.as_str() {
            Some(s) if s == expected => Ok(()),
            _ => Err(INVALID_CONFIG),
        },
        None => Err(INVALID_CONFIG),
    }
}

fn check_u64_eq(val: Option<&crate::json::JsonValue>, expected: u64) -> Result<(), &'static str> {
    match val {
        Some(v) => match v.as_u64() {
            Some(num) if num == expected => Ok(()),
            _ => Err(INVALID_CONFIG),
        },
        None => Err(INVALID_CONFIG),
    }
}

fn check_bool_eq(val: Option<&crate::json::JsonValue>, expected: bool) -> Result<(), &'static str> {
    match val {
        Some(v) => match v.as_bool() {
            Some(b) if b == expected => Ok(()),
            _ => Err(INVALID_CONFIG),
        },
        None => Err(INVALID_CONFIG),
    }
}

fn check_null(val: Option<&crate::json::JsonValue>) -> Result<(), &'static str> {
    match val {
        Some(crate::json::JsonValue::Null) => Ok(()),
        _ => Err(INVALID_CONFIG),
    }
}

fn validate_mount_item(
    mount: &crate::json::JsonValue,
    expected: &Expected<'_>,
) -> Result<(), &'static str> {
    let obj = match mount.as_object() {
        Some(o) => o,
        None => return Err(INVALID_CONFIG),
    };

    if obj.len() != 7 {
        return Err(INVALID_CONFIG);
    }

    let mut has_original_input = false;
    let mut has_read_only = false;
    let mut has_source = false;
    let mut has_tag = false;
    let mut has_target = false;
    let mut has_type = false;
    let mut has_vsock_number = false;

    let mut idx = 0;
    while idx < obj.len() {
        let (k, v) = &obj[idx];
        match k.as_str() {
            "OriginalInput" => {
                if has_original_input {
                    return Err(INVALID_CONFIG);
                }
                has_original_input = true;
                match v.as_str() {
                    Some("") => {}
                    _ => return Err(INVALID_CONFIG),
                }
            }
            "ReadOnly" => {
                if has_read_only {
                    return Err(INVALID_CONFIG);
                }
                has_read_only = true;
                match v.as_bool() {
                    Some(false) => {}
                    _ => return Err(INVALID_CONFIG),
                }
            }
            "Source" => {
                if has_source {
                    return Err(INVALID_CONFIG);
                }
                has_source = true;
                match v.as_str() {
                    Some(s) if s == expected.host_stage => {}
                    _ => return Err(INVALID_CONFIG),
                }
            }
            "Tag" => {
                if has_tag {
                    return Err(INVALID_CONFIG);
                }
                has_tag = true;
                match v.as_str() {
                    Some(s) if s == expected.share_tag => {}
                    _ => return Err(INVALID_CONFIG),
                }
            }
            "Target" => {
                if has_target {
                    return Err(INVALID_CONFIG);
                }
                has_target = true;
                match v.as_str() {
                    Some("/home/core/sky-stage") => {}
                    _ => return Err(INVALID_CONFIG),
                }
            }
            "Type" => {
                if has_type {
                    return Err(INVALID_CONFIG);
                }
                has_type = true;
                match v.as_str() {
                    Some("virtiofs") => {}
                    _ => return Err(INVALID_CONFIG),
                }
            }
            "VSockNumber" => {
                if has_vsock_number {
                    return Err(INVALID_CONFIG);
                }
                has_vsock_number = true;
                match v {
                    crate::json::JsonValue::Null => {}
                    _ => return Err(INVALID_CONFIG),
                }
            }
            _ => return Err(INVALID_CONFIG),
        }
        idx += 1;
    }

    if has_original_input
        && has_read_only
        && has_source
        && has_tag
        && has_target
        && has_type
        && has_vsock_number
    {
        Ok(())
    } else {
        Err(INVALID_CONFIG)
    }
}

pub fn validate_stored_constraints(
    raw: &[u8],
    expected: &Expected<'_>,
) -> Result<(), &'static str> {
    // Stage 1: Resource guards first, before UTF8/parse/paths/chars/traversal/formatting/allocation.
    if raw.is_empty() || raw.len() > 16384 {
        return Err(CONFIG_BOUNDS);
    }
    if expected.host_stage.is_empty() || expected.host_stage.len() > 4096 {
        return Err(CONFIG_BOUNDS);
    }
    if expected.share_tag.is_empty() || expected.share_tag.len() > 36 {
        return Err(CONFIG_BOUNDS);
    }

    // Stage 2: Domain validation after resource bounds.
    if !crate::oci_probe::valid_home(std::path::Path::new(expected.host_stage)) {
        return Err(INVALID_CONFIG);
    }
    if !is_exact_36_lowercase_hex(expected.share_tag) {
        return Err(INVALID_CONFIG);
    }
    if expected.host_uid < 1 || expected.host_uid > 2147483647 {
        return Err(INVALID_CONFIG);
    }

    // Stage 3: UTF-8 conversion and parse.
    let s = match std::str::from_utf8(raw) {
        Ok(valid_str) => valid_str,
        Err(_) => return Err(INVALID_CONFIG),
    };
    let root = match crate::json::parse(s) {
        Ok(val) => val,
        Err(_) => return Err(INVALID_CONFIG),
    };

    // Stage 4: Root must be a JSON object.
    if root.as_object().is_none() {
        return Err(INVALID_CONFIG);
    }

    // Root scalar / null constraints
    check_str_eq(root.get("Name"), "sky-m3b")?;
    check_u64_eq(root.get("Version"), 1)?;
    check_u64_eq(root.get("Swap"), 0)?;
    check_bool_eq(root.get("Starting"), false)?;
    check_bool_eq(root.get("Rosetta"), false)?;
    check_bool_eq(root.get("ImportNativeCA"), false)?;
    check_null(root.get("Ansible"))?;

    // HostUser object validation
    let host_user = match root.get("HostUser") {
        Some(val) if val.as_object().is_some() => val,
        _ => return Err(INVALID_CONFIG),
    };
    check_bool_eq(host_user.get("Rootful"), false)?;
    check_u64_eq(host_user.get("UID"), expected.host_uid as u64)?;
    check_bool_eq(host_user.get("HostUserModified"), false)?;

    // Resources object validation
    let resources = match root.get("Resources") {
        Some(val) if val.as_object().is_some() => val,
        _ => return Err(INVALID_CONFIG),
    };
    check_u64_eq(resources.get("CPUs"), 2)?;
    check_u64_eq(resources.get("Memory"), 3072)?;
    check_u64_eq(resources.get("DiskSize"), 12)?;
    match resources.get("USBs") {
        Some(val) => match val.as_array() {
            Some(arr) if arr.is_empty() => {}
            _ => return Err(INVALID_CONFIG),
        },
        None => return Err(INVALID_CONFIG),
    }

    // SSH object validation
    let ssh = match root.get("SSH") {
        Some(val) if val.as_object().is_some() => val,
        _ => return Err(INVALID_CONFIG),
    };
    check_str_eq(ssh.get("RemoteUsername"), "core")?;
    match ssh.get("Port") {
        Some(val) => match val.as_u64() {
            Some(port) if port >= 1 && port <= 65535 => {}
            _ => return Err(INVALID_CONFIG),
        },
        None => return Err(INVALID_CONFIG),
    }

    // Mounts array validation: exactly one item
    let mounts = match root.get("Mounts") {
        Some(val) => match val.as_array() {
            Some(arr) if arr.len() == 1 => arr,
            _ => return Err(INVALID_CONFIG),
        },
        None => return Err(INVALID_CONFIG),
    };

    validate_mount_item(&mounts[0], expected)?;

    Ok(())
}

pub const STORED_FAILED: &str = "STORED_FAILED";
pub const STALE_CONFIG: &str = "STALE_CONFIG";

pub struct StoredSnapshot {
    pub(super) root: crate::native_fs::Root,
    pub(super) snapshot: crate::native_fs::FileSnapshot,
}

impl StoredSnapshot {
    pub fn verify_current(&self) -> Result<(), &'static str> {
        let current = match self.root.read_oci_machine_config() {
            Ok(Some(s)) => s,
            _ => return Err(STALE_CONFIG),
        };
        if current.mode & 0o022 != 0 {
            return Err(STALE_CONFIG);
        }
        if self.snapshot != current {
            return Err(STALE_CONFIG);
        }
        Ok(())
    }

    pub fn execution_authority(&self) -> bool {
        false
    }
}

pub fn read_stored_constraints(
    home: &std::path::Path,
    expected: &Expected<'_>,
) -> Result<StoredSnapshot, &'static str> {
    let home_len = home.as_os_str().as_encoded_bytes().len();
    let stage_len = expected.host_stage.len();
    let tag_len = expected.share_tag.len();

    if home_len < 1
        || home_len > 4096
        || stage_len < 1
        || stage_len > 4096
        || tag_len < 1
        || tag_len > 36
    {
        return Err(CONFIG_BOUNDS);
    }

    if !crate::oci_probe::valid_home(home) {
        return Err(INVALID_CONFIG);
    }
    if !crate::oci_probe::valid_home(std::path::Path::new(expected.host_stage)) {
        return Err(INVALID_CONFIG);
    }
    if !is_exact_36_lowercase_hex(expected.share_tag) {
        return Err(INVALID_CONFIG);
    }
    if expected.host_uid < 1 || expected.host_uid > 2147483647 {
        return Err(INVALID_CONFIG);
    }

    let root = match crate::native_fs::Root::open(home) {
        Ok(r) => r,
        Err(_) => return Err(STORED_FAILED),
    };

    let snapshot = match root.read_oci_machine_config() {
        Ok(Some(s)) => s,
        _ => return Err(STORED_FAILED),
    };

    if snapshot.mode & 0o022 != 0 {
        return Err(STORED_FAILED);
    }

    validate_stored_constraints(&snapshot.bytes, expected)?;

    Ok(StoredSnapshot { root, snapshot })
}
