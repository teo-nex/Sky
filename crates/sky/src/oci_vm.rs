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
    }
    else {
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
    root: crate::native_fs::Root,
    snapshot: crate::native_fs::FileSnapshot,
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

    if home_len < 1 || home_len > 4096 || stage_len < 1 || stage_len > 4096 || tag_len < 1 || tag_len > 36 {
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

    Ok(StoredSnapshot {
        root,
        snapshot,
    })
}



pub const CONNECTION_BOUNDS: &str = "CONNECTION_BOUNDS";
pub const INVALID_CONNECTION: &str = "INVALID_CONNECTION";
pub const CONNECTION_FAILED: &str = "CONNECTION_FAILED";
pub const STALE_CONNECTION: &str = "STALE_CONNECTION";

pub struct ConnectionExpected<'a> {
    pub ssh_port: u16,
    pub host_uid: u32,
    pub identity_path: &'a str,
}

pub fn validate_named_connection(raw: &[u8], expected: &ConnectionExpected<'_>) -> Result<(), &'static str> {
    if raw.is_empty() || raw.len() > 16384 || expected.identity_path.is_empty() || expected.identity_path.len() > 4096 {
        return Err(CONNECTION_BOUNDS);
    }

    if expected.ssh_port == 0 || expected.host_uid == 0 || expected.host_uid > 2147483647 {
        return Err(INVALID_CONNECTION);
    }
    if !crate::oci_probe::valid_home(std::path::Path::new(expected.identity_path)) {
        return Err(INVALID_CONNECTION);
    }

    let text = match std::str::from_utf8(raw) {
        Ok(t) => t,
        Err(_) => return Err(INVALID_CONNECTION),
    };
    let parsed = match crate::json::parse(text) {
        Ok(p) => p,
        Err(_) => return Err(INVALID_CONNECTION),
    };

    let conn_obj = match parsed.get("Connection") {
        Some(val) => match val.as_object() {
            Some(_) => val,
            None => return Err(INVALID_CONNECTION),
        },
        None => return Err(INVALID_CONNECTION),
    };

    let conns_obj = match conn_obj.get("Connections") {
        Some(val) => match val.as_object() {
            Some(_) => val,
            None => return Err(INVALID_CONNECTION),
        },
        None => return Err(INVALID_CONNECTION),
    };

    let target_val = match conns_obj.get("sky-m3b") {
        Some(val) => val,
        None => return Err(INVALID_CONNECTION),
    };

    let entries = match target_val.as_object() {
        Some(map) => map,
        None => return Err(INVALID_CONNECTION),
    };

    if entries.len() != 3 {
        return Err(INVALID_CONNECTION);
    }

    let mut uri_opt: Option<&str> = None;
    let mut identity_opt: Option<&str> = None;
    let mut is_machine_opt: Option<bool> = None;

    for (k, v) in entries {
        if k == "URI" {
            if uri_opt.is_some() {
                return Err(INVALID_CONNECTION);
            }
            match v.as_str() {
                Some(s) => uri_opt = Some(s),
                None => return Err(INVALID_CONNECTION),
            }
        } else if k == "Identity" {
            if identity_opt.is_some() {
                return Err(INVALID_CONNECTION);
            }
            match v.as_str() {
                Some(s) => identity_opt = Some(s),
                None => return Err(INVALID_CONNECTION),
            }
        } else if k == "IsMachine" {
            if is_machine_opt.is_some() {
                return Err(INVALID_CONNECTION);
            }
            match v.as_bool() {
                Some(b) => is_machine_opt = Some(b),
                None => return Err(INVALID_CONNECTION),
            }
        } else {
            return Err(INVALID_CONNECTION);
        }
    }

    let uri = match uri_opt {
        Some(u) => u,
        None => return Err(INVALID_CONNECTION),
    };
    let identity = match identity_opt {
        Some(i) => i,
        None => return Err(INVALID_CONNECTION),
    };
    let is_machine = match is_machine_opt {
        Some(m) => m,
        None => return Err(INVALID_CONNECTION),
    };

    if !is_machine {
        return Err(INVALID_CONNECTION);
    }
    if identity != expected.identity_path {
        return Err(INVALID_CONNECTION);
    }

    let expected_uri = format!(
        "ssh://core@127.0.0.1:{}/run/user/{}/podman/podman.sock",
        expected.ssh_port,
        expected.host_uid
    );
    if uri != expected_uri {
        return Err(INVALID_CONNECTION);
    }

    Ok(())
}

pub struct ConnectedSnapshot {
    stored: StoredSnapshot,
    connection: crate::native_fs::FileSnapshot,
}

impl ConnectedSnapshot {
    pub fn verify_current(&self) -> Result<(), &'static str> {
        if self.stored.verify_current().is_err() {
            return Err(STALE_CONNECTION);
        }
        let current = match self.stored.root.read_oci_connections() {
            Ok(Some(snap)) => snap,
            _ => return Err(STALE_CONNECTION),
        };
        if (current.mode & 0o022) != 0 {
            return Err(STALE_CONNECTION);
        }
        if current != self.connection {
            return Err(STALE_CONNECTION);
        }
        Ok(())
    }

    pub fn execution_authority(&self) -> bool {
        false
    }
}

pub fn read_connected_constraints(
    home: &std::path::Path,
    expected: &Expected<'_>,
) -> Result<ConnectedSnapshot, &'static str> {
    let home_len = home.as_os_str().len();
    let stage_len = expected.host_stage.len();
    let tag_len = expected.share_tag.len();
    const SUFFIX: &str = "/.local/share/containers/podman/machine/machine";
    let suffix_len = SUFFIX.len();

    let full_identity_len = match home_len.checked_add(suffix_len) {
        Some(len) => len,
        None => return Err(CONFIG_BOUNDS),
    };

    if home_len == 0
        || home_len > 4096
        || stage_len == 0
        || stage_len > 4096
        || tag_len == 0
        || tag_len > 36
        || full_identity_len > 4096
    {
        return Err(CONFIG_BOUNDS);
    }

    let stored = read_stored_constraints(home, expected)?;

    let parsed = match crate::json::parse(match std::str::from_utf8(&stored.snapshot.bytes) {
        Ok(t) => t,
        Err(_) => return Err(INVALID_CONNECTION),
    }) {
        Ok(p) => p,
        Err(_) => return Err(INVALID_CONNECTION),
    };

    let ssh_obj = match parsed.get("SSH") {
        Some(s) => match s.as_object() {
            Some(_) => s,
            None => return Err(INVALID_CONNECTION),
        },
        None => return Err(INVALID_CONNECTION),
    };

    let id_path = match ssh_obj.get("IdentityPath") {
        Some(p) => match p.as_str() {
            Some(s) => s,
            None => return Err(INVALID_CONNECTION),
        },
        None => return Err(INVALID_CONNECTION),
    };

    let home_str = match home.to_str() {
        Some(s) => s,
        None => return Err(INVALID_CONNECTION),
    };

    let expected_identity = format!("{}{}", home_str, SUFFIX);
    if id_path != expected_identity {
        return Err(INVALID_CONNECTION);
    }

    let ssh_port_u64 = match ssh_obj.get("Port") {
        Some(p) => match p.as_u64() {
            Some(port) => port,
            None => return Err(INVALID_CONNECTION),
        },
        None => return Err(INVALID_CONNECTION),
    };
    let ssh_port = match u16::try_from(ssh_port_u64) {
        Ok(p) => p,
        Err(_) => return Err(INVALID_CONNECTION),
    };

    let conn_snapshot = match stored.root.read_oci_connections() {
        Ok(Some(snap)) => {
            if (snap.mode & 0o022) != 0 {
                return Err(CONNECTION_FAILED);
            }
            snap
        }
        _ => return Err(CONNECTION_FAILED),
    };

    let conn_expected = ConnectionExpected {
        ssh_port,
        host_uid: expected.host_uid,
        identity_path: &expected_identity,
    };

    validate_named_connection(&conn_snapshot.bytes, &conn_expected)?;

    let result = ConnectedSnapshot {
        stored,
        connection: conn_snapshot,
    };

    result.verify_current()?;
    Ok(result)
}


pub const GUEST_BOUNDS: &str = "GUEST_BOUNDS";
pub const INVALID_GUEST: &str = "INVALID_GUEST";

pub struct GuestExpected<'a> {
    pub share_tag: &'a str,
    pub guest_uid: u32,
    pub guest_gid: u32,
}

pub struct GuestSnapshot {
    boot_id: [u8; 36],
    share_tag: [u8; 36],
    guest_uid: u32,
    guest_gid: u32,
    stage_dev: u64,
    stage_ino: u64,
}

impl GuestSnapshot {
    pub fn same_boundary(&self, other: &Self) -> bool {
        self.boot_id == other.boot_id
            && self.share_tag == other.share_tag
            && self.guest_uid == other.guest_uid
            && self.guest_gid == other.guest_gid
            && self.stage_dev == other.stage_dev
            && self.stage_ino == other.stage_ino
    }

    pub fn execution_authority(&self) -> bool {
        false
    }
}

fn guest_is_ascii_printable_no_space(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    for b in s.as_bytes() {
        if *b < 0x21 || *b > 0x7E {
            return false;
        }
    }
    true
}

fn guest_parse_canonical_u64(s: &str) -> Option<u64> {
    if s.is_empty() {
        return None;
    }
    let bytes = s.as_bytes();
    if bytes.len() > 1 && bytes[0] == b'0' {
        return None;
    }
    for b in bytes {
        if !b.is_ascii_digit() {
            return None;
        }
    }
    s.parse::<u64>().ok()
}

fn guest_parse_canonical_u32(s: &str) -> Option<u32> {
    let val = guest_parse_canonical_u64(s)?;
    if val > u32::MAX as u64 {
        None
    } else {
        Some(val as u32)
    }
}

fn guest_strip_single_trailing_lf(bytes: &[u8]) -> Option<&[u8]> {
    if bytes.contains(&b'\r') || bytes.contains(&0) {
        return None;
    }
    let s = if let Some(stripped) = bytes.strip_suffix(b"\n") {
        stripped
    } else {
        bytes
    };
    if s.contains(&b'\n') {
        return None;
    }
    Some(s)
}

fn guest_validate_boot_id(bytes: &[u8]) -> Option<[u8; 36]> {
    let s = guest_strip_single_trailing_lf(bytes)?;
    if s.len() != 36 {
        return None;
    }
    let mut all_zero = true;
    for (i, &b) in s.iter().enumerate() {
        if i == 8 || i == 13 || i == 18 || i == 23 {
            if b != b'-' {
                return None;
            }
        } else {
            if !((b >= b'0' && b <= b'9') || (b >= b'a' && b <= b'f')) {
                return None;
            }
            if b != b'0' {
                all_zero = false;
            }
        }
    }
    if all_zero {
        return None;
    }
    let mut arr = [0u8; 36];
    arr.copy_from_slice(s);
    Some(arr)
}

fn guest_validate_stat(bytes: &[u8], exp_uid: u32, exp_gid: u32) -> Option<(u64, u64)> {
    if bytes.contains(&b'\r') || bytes.contains(&0) {
        return None;
    }
    let s = if let Some(stripped) = bytes.strip_suffix(b"\n") {
        stripped
    } else {
        bytes
    };
    let text = std::str::from_utf8(s).ok()?;
    let mut lines = text.split('\n');
    let line1 = lines.next()?;
    let line2 = lines.next()?;
    if lines.next().is_some() || line1.is_empty() || line1 != line2 {
        return None;
    }
    let mut parts = line1.split(':');
    let dev_s = parts.next()?;
    let ino_s = parts.next()?;
    let uid_s = parts.next()?;
    let gid_s = parts.next()?;
    let mode_s = parts.next()?;
    let type_s = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    if mode_s != "700" || type_s != "directory" {
        return None;
    }
    let dev = guest_parse_canonical_u64(dev_s)?;
    let ino = guest_parse_canonical_u64(ino_s)?;
    if dev == 0 || ino == 0 {
        return None;
    }
    let uid = guest_parse_canonical_u32(uid_s)?;
    let gid = guest_parse_canonical_u32(gid_s)?;
    if uid != exp_uid || gid != exp_gid {
        return None;
    }
    Some((dev, ino))
}

fn guest_validate_path(path: &str) -> bool {
    if !path.starts_with('/') || path.contains('\\') {
        return false;
    }
    for c in path.chars() {
        if c.is_control() {
            return false;
        }
    }
    if path == "/" {
        return true;
    }
    if path.ends_with('/') {
        return false;
    }
    for comp in path[1..].split('/') {
        if comp.is_empty() || comp == "." || comp == ".." {
            return false;
        }
    }
    true
}

fn guest_is_disallowed_mountpoint(mp: &str) -> bool {
    let prefixes = ["/Users", "/private", "/var/folders"];
    for &p in &prefixes {
        if mp == p || (mp.starts_with(p) && mp.as_bytes().get(p.len()) == Some(&b'/')) {
            return true;
        }
    }
    false
}

fn guest_validate_mountinfo(bytes: &[u8], expected_tag: &str) -> bool {
    if bytes.is_empty() || bytes.contains(&b'\r') || bytes.contains(&b'\t') || bytes.contains(&0) {
        return false;
    }
    let text = if let Some(stripped) = bytes.strip_suffix(b"\n") {
        match std::str::from_utf8(stripped) {
            Ok(s) => s,
            Err(_) => return false,
        }
    } else {
        match std::str::from_utf8(bytes) {
            Ok(s) => s,
            Err(_) => return false,
        }
    };
    if text.is_empty() {
        return false;
    }

    let mut virtiofs_count = 0usize;

    for line in text.split('\n') {
        if line.is_empty() || line.starts_with(' ') || line.ends_with(' ') || line.contains("  ") {
            return false;
        }
        for c in line.chars() {
            if c.is_control() {
                return false;
            }
        }
        let mut dash_count = 0usize;
        for field in line.split(' ') {
            if field == "-" {
                dash_count += 1;
            }
        }
        if dash_count != 1 {
            return false;
        }

        let mut line_fields = line.split(' ');
        let mount_id = match line_fields.next() { Some(f) => f, None => return false };
        let parent_id = match line_fields.next() { Some(f) => f, None => return false };
        let maj_min = match line_fields.next() { Some(f) => f, None => return false };
        let root = match line_fields.next() { Some(f) => f, None => return false };
        let mount_point = match line_fields.next() { Some(f) => f, None => return false };
        let mount_opts = match line_fields.next() { Some(f) => f, None => return false };

        let m_id = match guest_parse_canonical_u64(mount_id) { Some(v) => v, None => return false };
        let p_id = match guest_parse_canonical_u64(parent_id) { Some(v) => v, None => return false };
        if m_id == 0 || p_id == 0 {
            return false;
        }

        let mut mm_parts = maj_min.split(':');
        let maj_str = match mm_parts.next() { Some(s) => s, None => return false };
        let min_str = match mm_parts.next() { Some(s) => s, None => return false };
        if mm_parts.next().is_some() {
            return false;
        }
        if guest_parse_canonical_u64(maj_str).is_none() || guest_parse_canonical_u64(min_str).is_none() {
            return false;
        }

        if !guest_validate_path(root) || !guest_validate_path(mount_point) {
            return false;
        }
        if guest_is_disallowed_mountpoint(mount_point) {
            return false;
        }

        if !guest_is_ascii_printable_no_space(mount_opts) {
            return false;
        }

        let mut opt_count = 0usize;
        let mut found_separator = false;
        for token in line_fields.by_ref() {
            if token == "-" {
                found_separator = true;
                break;
            }
            if !guest_is_ascii_printable_no_space(token) {
                return false;
            }
            opt_count += 1;
            if opt_count > 64 {
                return false;
            }
        }
        if !found_separator {
            return false;
        }

        let fstype = match line_fields.next() { Some(f) => f, None => return false };
        let source = match line_fields.next() { Some(f) => f, None => return false };
        let super_opts = match line_fields.next() { Some(f) => f, None => return false };
        if line_fields.next().is_some() {
            return false;
        }

        if !guest_is_ascii_printable_no_space(fstype)
            || !guest_is_ascii_printable_no_space(source)
            || !guest_is_ascii_printable_no_space(super_opts)
        {
            return false;
        }

        if fstype == "9p" {
            return false;
        }

        if fstype == "virtiofs" {
            virtiofs_count += 1;
            if mount_point != "/var/home/core/sky-stage" || source != expected_tag {
                return false;
            }
        }
    }

    virtiofs_count == 1
}

pub fn validate_guest_constraints(
    observations: &[crate::oci_probe::Capture],
    expected: &GuestExpected<'_>,
) -> Result<GuestSnapshot, &'static str> {
    if observations.len() != 11 {
        return Err(GUEST_BOUNDS);
    }
    let tag_len = expected.share_tag.as_bytes().len();
    if tag_len < 1 || tag_len > 64 {
        return Err(GUEST_BOUNDS);
    }
    for obs in observations {
        if obs.stdout.len() > 65536 || obs.stderr.len() > 65536 {
            return Err(GUEST_BOUNDS);
        }
    }

    let m_bytes = &observations[9].stdout;
    let mut phys_lines = 0usize;
    for &b in m_bytes {
        if b == b'\n' {
            phys_lines += 1;
        }
    }
    if !m_bytes.is_empty() && m_bytes[m_bytes.len() - 1] != b'\n' {
        phys_lines += 1;
    }
    if phys_lines > 512 {
        return Err(GUEST_BOUNDS);
    }

    let mut line_start = 0usize;
    for i in 0..m_bytes.len() {
        if m_bytes[i] == b'\n' {
            let line = &m_bytes[line_start..i];
            line_start = i + 1;
            let field_count = line.split(|&b| b == b' ').count();
            if field_count > 128 {
                return Err(GUEST_BOUNDS);
            }
        }
    }
    if line_start < m_bytes.len() {
        let line = &m_bytes[line_start..];
        let field_count = line.split(|&b| b == b' ').count();
        if field_count > 128 {
            return Err(GUEST_BOUNDS);
        }
    }

    if expected.share_tag.len() != 36 {
        return Err(INVALID_GUEST);
    }
    let mut tag_arr = [0u8; 36];
    for (i, &b) in expected.share_tag.as_bytes().iter().enumerate() {
        if !((b >= b'0' && b <= b'9') || (b >= b'a' && b <= b'f')) {
            return Err(INVALID_GUEST);
        }
        tag_arr[i] = b;
    }

    if expected.guest_uid < 1 || expected.guest_uid > 2147483647 {
        return Err(INVALID_GUEST);
    }
    if expected.guest_gid < 1 || expected.guest_gid > 2147483647 {
        return Err(INVALID_GUEST);
    }

    for obs in observations {
        if obs.status != crate::oci_probe::CaptureStatus::Completed {
            return Err(INVALID_GUEST);
        }
        if obs.exit_code != Some(0) {
            return Err(INVALID_GUEST);
        }
        if !obs.child_reaped || !obs.pipes_closed || !obs.output_complete {
            return Err(INVALID_GUEST);
        }
        if obs.unreaped_child.is_some() {
            return Err(INVALID_GUEST);
        }
        if obs.signals_before_reap != 0 || obs.signals_after_reap != 0 {
            return Err(INVALID_GUEST);
        }
        if obs.scope_cleanup_verified {
            return Err(INVALID_GUEST);
        }
        if !obs.wall_seconds.is_finite() || obs.wall_seconds < 0.0 || obs.wall_seconds > 10.0 {
            return Err(INVALID_GUEST);
        }
        if !obs.stderr.is_empty() {
            return Err(INVALID_GUEST);
        }
    }

    let boot_before = guest_validate_boot_id(&observations[0].stdout).ok_or(INVALID_GUEST)?;
    let boot_after = guest_validate_boot_id(&observations[10].stdout).ok_or(INVALID_GUEST)?;
    if boot_before != boot_after {
        return Err(INVALID_GUEST);
    }

    let uid_raw = guest_strip_single_trailing_lf(&observations[1].stdout).ok_or(INVALID_GUEST)?;
    let uid_str = std::str::from_utf8(uid_raw).map_err(|_| INVALID_GUEST)?;
    let uid_val = guest_parse_canonical_u32(uid_str).ok_or(INVALID_GUEST)?;
    if uid_val != expected.guest_uid {
        return Err(INVALID_GUEST);
    }

    let gid_raw = guest_strip_single_trailing_lf(&observations[2].stdout).ok_or(INVALID_GUEST)?;
    let gid_str = std::str::from_utf8(gid_raw).map_err(|_| INVALID_GUEST)?;
    let gid_val = guest_parse_canonical_u32(gid_str).ok_or(INVALID_GUEST)?;
    if gid_val != expected.guest_gid {
        return Err(INVALID_GUEST);
    }

    let findmnt_raw = guest_strip_single_trailing_lf(&observations[3].stdout).ok_or(INVALID_GUEST)?;
    let findmnt_str = std::str::from_utf8(findmnt_raw).map_err(|_| INVALID_GUEST)?;
    let mut findmnt_tokens = findmnt_str.split(' ');
    let f_tok1 = findmnt_tokens.next().ok_or(INVALID_GUEST)?;
    let f_tok2 = findmnt_tokens.next().ok_or(INVALID_GUEST)?;
    let f_tok3 = findmnt_tokens.next().ok_or(INVALID_GUEST)?;
    if findmnt_tokens.next().is_some() {
        return Err(INVALID_GUEST);
    }
    if f_tok1 != expected.share_tag || f_tok2 != "/var/home/core/sky-stage" || f_tok3 != "virtiofs" {
        return Err(INVALID_GUEST);
    }

    let readlink_raw = guest_strip_single_trailing_lf(&observations[4].stdout).ok_or(INVALID_GUEST)?;
    let readlink_str = std::str::from_utf8(readlink_raw).map_err(|_| INVALID_GUEST)?;
    if readlink_str != "/var/home/core/sky-stage" {
        return Err(INVALID_GUEST);
    }

    let (stage_dev, stage_ino) =
        guest_validate_stat(&observations[5].stdout, expected.guest_uid, expected.guest_gid)
            .ok_or(INVALID_GUEST)?;

    if !observations[6].stdout.is_empty() {
        return Err(INVALID_GUEST);
    }
    if !observations[7].stdout.is_empty() {
        return Err(INVALID_GUEST);
    }
    if !observations[8].stdout.is_empty() {
        return Err(INVALID_GUEST);
    }

    if !guest_validate_mountinfo(&observations[9].stdout, expected.share_tag) {
        return Err(INVALID_GUEST);
    }

    Ok(GuestSnapshot {
        boot_id: boot_before,
        share_tag: tag_arr,
        guest_uid: expected.guest_uid,
        guest_gid: expected.guest_gid,
        stage_dev,
        stage_ino,
    })
}


pub const HOST_BOUNDS: &str = "HOST_BOUNDS";
pub const INVALID_HOST: &str = "INVALID_HOST";
pub const HOST_FAILED: &str = "HOST_FAILED";
pub const STALE_HOST: &str = "STALE_HOST";

pub struct HostExpected<'a> {
    pub host_stage: &'a std::path::Path,
    pub share_tag: &'a str,
    pub host_uid: u32,
    pub host_gid: u32,
}

pub struct HostSnapshot {
    #[cfg(target_os = "macos")]
    connected: ConnectedSnapshot,
    #[cfg(target_os = "macos")]
    stage: crate::native_fs::StageSnapshot,
    #[cfg(target_os = "macos")]
    identity: crate::native_fs::IdentitySnapshot,
    #[cfg(not(target_os = "macos"))]
    _marker: (),
}

impl HostSnapshot {
    pub fn verify_current(&self) -> Result<(), &'static str> {
        #[cfg(target_os = "macos")]
        {
            self.connected.verify_current().map_err(|_| STALE_HOST)?;
            self.stage.verify_current().map_err(|_| STALE_HOST)?;
            self.identity.verify_current().map_err(|_| STALE_HOST)?;
            self.connected.verify_current().map_err(|_| STALE_HOST)?;
            self.stage.verify_current().map_err(|_| STALE_HOST)?;
            self.identity.verify_current().map_err(|_| STALE_HOST)?;
            Ok(())
        }
        #[cfg(not(target_os = "macos"))]
        {
            Err(STALE_HOST)
        }
    }

    pub fn execution_authority(&self) -> bool {
        false
    }
}

fn host_contains_backslash(p: &std::path::Path) -> bool {
    p.as_os_str().as_encoded_bytes().iter().any(|&b| b == b'\\')
}

fn host_is_valid_share_tag(tag: &str) -> bool {
    let bytes = tag.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    bytes.iter().all(|&b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub fn read_host_constraints(
    home: &std::path::Path,
    expected: &HostExpected<'_>,
) -> Result<HostSnapshot, &'static str> {
    let home_enc_len = home.as_os_str().as_encoded_bytes().len();
    if home_enc_len < 1 || home_enc_len > 4096 {
        return Err(HOST_BOUNDS);
    }

    let stage_enc_len = expected.host_stage.as_os_str().as_encoded_bytes().len();
    if stage_enc_len < 1 || stage_enc_len > 4096 {
        return Err(HOST_BOUNDS);
    }

    let tag_enc_len = expected.share_tag.len();
    if tag_enc_len < 1 || tag_enc_len > 36 {
        return Err(HOST_BOUNDS);
    }

    let machine_literal_len = "/.local/share/containers/podman/machine/machine".len();
    if home_enc_len.checked_add(machine_literal_len).map_or(true, |sum| sum > 4096) {
        return Err(HOST_BOUNDS);
    }

    if host_contains_backslash(home) || host_contains_backslash(expected.host_stage) {
        return Err(INVALID_HOST);
    }

    if !crate::oci_probe::valid_home(home) || !crate::oci_probe::valid_home(expected.host_stage) {
        return Err(INVALID_HOST);
    }

    let stage_str = match expected.host_stage.to_str() {
        Some(s) => s,
        None => return Err(INVALID_HOST),
    };

    if !host_is_valid_share_tag(expected.share_tag) {
        return Err(INVALID_HOST);
    }

    if expected.host_uid < 1 || expected.host_uid > 2147483647 {
        return Err(INVALID_HOST);
    }
    if expected.host_gid < 1 || expected.host_gid > 2147483647 {
        return Err(INVALID_HOST);
    }

    #[cfg(target_os = "macos")]
    {
        let conn_expected = Expected {
            host_stage: stage_str,
            share_tag: expected.share_tag,
            host_uid: expected.host_uid,
        };
        let connected = read_connected_constraints(home, &conn_expected).map_err(|_| HOST_FAILED)?;

        let stage_exp = crate::native_fs::StageExpected {
            host_stage: expected.host_stage,
            host_uid: expected.host_uid,
            host_gid: expected.host_gid,
        };
        let stage = crate::native_fs::read_stage_constraints(&stage_exp).map_err(|_| HOST_FAILED)?;

        let id_exp = crate::native_fs::IdentityExpected {
            home,
            host_uid: expected.host_uid,
            host_gid: expected.host_gid,
        };
        let identity = crate::native_fs::read_identity_constraints(&id_exp).map_err(|_| HOST_FAILED)?;

        connected.verify_current().map_err(|_| HOST_FAILED)?;
        stage.verify_current().map_err(|_| HOST_FAILED)?;
        identity.verify_current().map_err(|_| HOST_FAILED)?;

        connected.verify_current().map_err(|_| HOST_FAILED)?;
        stage.verify_current().map_err(|_| HOST_FAILED)?;
        identity.verify_current().map_err(|_| HOST_FAILED)?;

        Ok(HostSnapshot {
            connected,
            stage,
            identity,
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = stage_str;
        Err(HOST_FAILED)
    }
}


pub const OCI_SPEC_BOUNDS: &str = "OCI_SPEC_BOUNDS";
pub const INVALID_OCI_SPEC: &str = "INVALID_OCI_SPEC";

pub struct OciSpecExpected<'a> {
    pub cid: &'a str,
    pub nonce: &'a str,
    pub seccomp_digest: &'a str,
    pub argv: &'a [&'a str],
}

pub struct OciSpecSnapshot {
    stdout_digest: [u8; 32],
    cid_bytes: [u8; 64],
    nonce_bytes: [u8; 32],
}

impl OciSpecSnapshot {
    pub fn execution_authority(&self) -> bool {
        false
    }
    pub fn same_boundary(&self, other: &Self) -> bool {
        self.stdout_digest == other.stdout_digest
            && self.cid_bytes == other.cid_bytes
            && self.nonce_bytes == other.nonce_bytes
    }
}

fn oci_spec_is_hex_lower(s: &str) -> bool {
    s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn oci_spec_valid_argv_str(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| (0x20..=0x7e).contains(&b))
}

fn oci_spec_has_only_keys(obj: &[(String, crate::json::JsonValue)], allowed: &[&str]) -> bool {
    for (k, _) in obj {
        if !allowed.contains(&k.as_str()) {
            return false;
        }
    }
    true
}

fn oci_spec_get_opt_field<'a>(
    obj: &'a [(String, crate::json::JsonValue)],
    key: &str,
) -> Option<&'a crate::json::JsonValue> {
    for (k, v) in obj {
        if k == key {
            return Some(v);
        }
    }
    None
}

fn oci_spec_check_mapping(
    arr: &[crate::json::JsonValue],
    expected: [(u64, u64, u64); 3],
) -> bool {
    if arr.len() != 3 {
        return false;
    }
    for (idx, item) in arr.iter().enumerate() {
        let Some(obj) = item.as_object() else {
            return false;
        };
        if obj.len() != 3 || !oci_spec_has_only_keys(obj, &["containerID", "hostID", "size"]) {
            return false;
        }
        let (c, h, s) = expected[idx];
        let cid = oci_spec_get_opt_field(obj, "containerID").and_then(|v| v.as_u64());
        let hid = oci_spec_get_opt_field(obj, "hostID").and_then(|v| v.as_u64());
        let sz = oci_spec_get_opt_field(obj, "size").and_then(|v| v.as_u64());
        if cid != Some(c) || hid != Some(h) || sz != Some(s) {
            return false;
        }
    }
    true
}

struct OciMountRule<'a> {
    destination: &'a str,
    typ: &'a str,
    source: &'a str,
    req_opts: &'a [&'a str],
    allowed_opts: &'a [&'a str],
}

fn oci_spec_validate_mount(
    mount_val: &crate::json::JsonValue,
    rules: &[OciMountRule<'_>],
    seen_dest: &mut [bool; 16],
) -> bool {
    let Some(obj) = mount_val.as_object() else {
        return false;
    };
    if !oci_spec_has_only_keys(obj, &["destination", "type", "source", "options"]) {
        return false;
    }
    let Some(dst) = oci_spec_get_opt_field(obj, "destination").and_then(|v| v.as_str()) else {
        return false;
    };
    let Some(typ) = oci_spec_get_opt_field(obj, "type").and_then(|v| v.as_str()) else {
        return false;
    };
    let Some(src) = oci_spec_get_opt_field(obj, "source").and_then(|v| v.as_str()) else {
        return false;
    };
    let Some(opts_arr) = oci_spec_get_opt_field(obj, "options").and_then(|v| v.as_array()) else {
        return false;
    };
    if opts_arr.is_empty() || opts_arr.len() > 16 {
        return false;
    }

    let mut rule_idx = None;
    for (i, r) in rules.iter().enumerate() {
        if r.destination == dst {
            rule_idx = Some(i);
            break;
        }
    }
    let Some(idx) = rule_idx else {
        return false;
    };
    if seen_dest[idx] {
        return false;
    }
    let rule = &rules[idx];
    if rule.typ != typ || rule.source != src {
        return false;
    }

    let mut opt_strs: [&str; 16] = [""; 16];
    for (j, opt_v) in opts_arr.iter().enumerate() {
        let Some(s) = opt_v.as_str() else {
            return false;
        };
        if s.is_empty() || s.len() > 128 {
            return false;
        }
        if !rule.allowed_opts.contains(&s) {
            return false;
        }
        opt_strs[j] = s;
    }
    let opt_slice = &opt_strs[..opts_arr.len()];
    for req in rule.req_opts {
        if !opt_slice.contains(req) {
            return false;
        }
    }

    seen_dest[idx] = true;
    true
}

pub fn validate_oci_spec(
    capture: &crate::oci_probe::Capture,
    expected: &OciSpecExpected<'_>,
) -> Result<OciSpecSnapshot, &'static str> {
    let stdout_len = capture.stdout.len();
    if stdout_len < 1 || stdout_len > 65536 {
        return Err(OCI_SPEC_BOUNDS);
    }
    let stderr_len = capture.stderr.len();
    if stderr_len > 65536 {
        return Err(OCI_SPEC_BOUNDS);
    }
    let cid_len = expected.cid.len();
    if cid_len < 1 || cid_len > 64 {
        return Err(OCI_SPEC_BOUNDS);
    }
    let nonce_len = expected.nonce.len();
    if nonce_len < 1 || nonce_len > 32 {
        return Err(OCI_SPEC_BOUNDS);
    }
    let sec_len = expected.seccomp_digest.len();
    if sec_len < 1 || sec_len > 64 {
        return Err(OCI_SPEC_BOUNDS);
    }
    let argv_len = expected.argv.len();
    if argv_len < 1 || argv_len > 32 {
        return Err(OCI_SPEC_BOUNDS);
    }
    let mut total_argv_len: usize = 0;
    for arg in expected.argv {
        let blen = arg.len();
        if blen < 1 || blen > 1024 {
            return Err(OCI_SPEC_BOUNDS);
        }
        let Some(sum) = total_argv_len.checked_add(blen) else {
            return Err(OCI_SPEC_BOUNDS);
        };
        if sum > 8192 {
            return Err(OCI_SPEC_BOUNDS);
        }
        total_argv_len = sum;
    }

    if cid_len != 64 || !oci_spec_is_hex_lower(expected.cid) {
        return Err(INVALID_OCI_SPEC);
    }
    if nonce_len != 32 || !oci_spec_is_hex_lower(expected.nonce) {
        return Err(INVALID_OCI_SPEC);
    }
    if sec_len != 64 || !oci_spec_is_hex_lower(expected.seccomp_digest) {
        return Err(INVALID_OCI_SPEC);
    }
    if expected.argv[0] != "/usr/local/cargo/bin/cargo"
        && expected.argv[0] != "/usr/local/cargo/bin/rustc"
        && expected.argv[0] != "/usr/local/bin/python3"
        && expected.argv[0] != "/usr/local/bin/node"
    {
        return Err(INVALID_OCI_SPEC);
    }
    if expected.argv[0] == "/usr/local/bin/python3" || expected.argv[0] == "/usr/local/bin/node" {
        for arg in expected.argv {
            if arg.is_empty() || arg.chars().any(|c| c.is_control()) {
                return Err(INVALID_OCI_SPEC);
            }
        }
    } else {
        for arg in expected.argv {
            if !oci_spec_valid_argv_str(arg) {
                return Err(INVALID_OCI_SPEC);
            }
        }
    }

    if capture.status != crate::oci_probe::CaptureStatus::Completed
        || capture.exit_code != Some(0)
        || !capture.child_reaped
        || !capture.pipes_closed
        || !capture.output_complete
        || capture.unreaped_child.is_some()
        || capture.signals_before_reap != 0
        || capture.signals_after_reap != 0
        || !capture.stderr.is_empty()
        || capture.scope_cleanup_verified
        || !capture.wall_seconds.is_finite()
        || capture.wall_seconds < 0.0
        || capture.wall_seconds > 10.0
    {
        return Err(INVALID_OCI_SPEC);
    }

    let Ok(stdout_str) = std::str::from_utf8(&capture.stdout) else {
        return Err(INVALID_OCI_SPEC);
    };
    let Ok(root_json) = crate::json::parse(stdout_str) else {
        return Err(INVALID_OCI_SPEC);
    };
    let Some(root_obj) = root_json.as_object() else {
        return Err(INVALID_OCI_SPEC);
    };

    let Some(oci_ver) = oci_spec_get_opt_field(root_obj, "ociVersion").and_then(|v| v.as_str()) else {
        return Err(INVALID_OCI_SPEC);
    };
    if oci_ver != "1.3.0" {
        return Err(INVALID_OCI_SPEC);
    }

    let Some(root_fs) = oci_spec_get_opt_field(root_obj, "root").and_then(|v| v.as_object()) else {
        return Err(INVALID_OCI_SPEC);
    };
    if oci_spec_get_opt_field(root_fs, "readonly").and_then(|v| v.as_bool()) != Some(true) {
        return Err(INVALID_OCI_SPEC);
    }
    let Some(root_path) = oci_spec_get_opt_field(root_fs, "path").and_then(|v| v.as_str()) else {
        return Err(INVALID_OCI_SPEC);
    };
    let prefix = "/var/home/core/.local/share/containers/storage/overlay/";
    let suffix = "/merged";
    let Some(mid) = root_path.strip_prefix(prefix).and_then(|s| s.strip_suffix(suffix)) else {
        return Err(INVALID_OCI_SPEC);
    };
    if mid.len() != 64 || !oci_spec_is_hex_lower(mid) {
        return Err(INVALID_OCI_SPEC);
    }

    if let Some(hooks_val) = oci_spec_get_opt_field(root_obj, "hooks") {
        match hooks_val {
            crate::json::JsonValue::Null => {}
            crate::json::JsonValue::Object(entries) => {
                if !entries.is_empty() {
                    return Err(INVALID_OCI_SPEC);
                }
            }
            _ => return Err(INVALID_OCI_SPEC),
        }
    }

    let cid_12 = &expected.cid[..12];
    if let Some(hn_val) = oci_spec_get_opt_field(root_obj, "hostname") {
        let Some(hn_str) = hn_val.as_str() else {
            return Err(INVALID_OCI_SPEC);
        };
        if hn_str != cid_12 {
            return Err(INVALID_OCI_SPEC);
        }
    }

    let Some(proc_obj) = oci_spec_get_opt_field(root_obj, "process").and_then(|v| v.as_object()) else {
        return Err(INVALID_OCI_SPEC);
    };
    if let Some(t_val) = oci_spec_get_opt_field(proc_obj, "terminal") {
        if t_val.as_bool() != Some(false) {
            return Err(INVALID_OCI_SPEC);
        }
    }
    if oci_spec_get_opt_field(proc_obj, "noNewPrivileges").and_then(|v| v.as_bool()) != Some(true) {
        return Err(INVALID_OCI_SPEC);
    }
    if oci_spec_get_opt_field(proc_obj, "cwd").and_then(|v| v.as_str()) != Some("/work") {
        return Err(INVALID_OCI_SPEC);
    }

    let Some(user_obj) = oci_spec_get_opt_field(proc_obj, "user").and_then(|v| v.as_object()) else {
        return Err(INVALID_OCI_SPEC);
    };
    if oci_spec_get_opt_field(user_obj, "uid").and_then(|v| v.as_u64()) != Some(501)
        || oci_spec_get_opt_field(user_obj, "gid").and_then(|v| v.as_u64()) != Some(501)
    {
        return Err(INVALID_OCI_SPEC);
    }
    if let Some(umask_val) = oci_spec_get_opt_field(user_obj, "umask") {
        if umask_val.as_u64() != Some(18) {
            return Err(INVALID_OCI_SPEC);
        }
    }
    let Some(add_gids) = oci_spec_get_opt_field(user_obj, "additionalGids").and_then(|v| v.as_array()) else {
        return Err(INVALID_OCI_SPEC);
    };
    if add_gids.len() != 2 {
        return Err(INVALID_OCI_SPEC);
    }
    let (Some(g0), Some(g1)) = (add_gids[0].as_u64(), add_gids[1].as_u64()) else {
        return Err(INVALID_OCI_SPEC);
    };
    if !((g0 == 501 && g1 == 1000) || (g0 == 1000 && g1 == 501)) {
        return Err(INVALID_OCI_SPEC);
    }

    let Some(caps_obj) = oci_spec_get_opt_field(proc_obj, "capabilities").and_then(|v| v.as_object()) else {
        return Err(INVALID_OCI_SPEC);
    };
    if !oci_spec_has_only_keys(
        caps_obj,
        &["bounding", "effective", "inheritable", "permitted", "ambient"],
    ) {
        return Err(INVALID_OCI_SPEC);
    }
    for (_, cap_v) in caps_obj {
        let Some(arr) = cap_v.as_array() else {
            return Err(INVALID_OCI_SPEC);
        };
        if !arr.is_empty() {
            return Err(INVALID_OCI_SPEC);
        }
    }

    let gate_lit = "set -eu\nIFS= read -r SKY_GATE_TOKEN\ntest \"$SKY_GATE_TOKEN\" = \"$1\" || exit 125\nshift\nexec \"$@\"\n";
    let Some(args_arr) = oci_spec_get_opt_field(proc_obj, "args").and_then(|v| v.as_array()) else {
        return Err(INVALID_OCI_SPEC);
    };
    if args_arr.len() != 5 + expected.argv.len() {
        return Err(INVALID_OCI_SPEC);
    }
    let fixed_prefix = ["/bin/sh", "-c", gate_lit, "--", expected.nonce];
    for (i, &exp_s) in fixed_prefix.iter().enumerate() {
        if args_arr[i].as_str() != Some(exp_s) {
            return Err(INVALID_OCI_SPEC);
        }
    }
    for (i, &exp_s) in expected.argv.iter().enumerate() {
        if args_arr[5 + i].as_str() != Some(exp_s) {
            return Err(INVALID_OCI_SPEC);
        }
    }

    let Some(env_arr) = oci_spec_get_opt_field(proc_obj, "env").and_then(|v| v.as_array()) else {
        return Err(INVALID_OCI_SPEC);
    };
    if env_arr.len() != 9 {
        return Err(INVALID_OCI_SPEC);
    }
    let exp_hostname = format!("HOSTNAME={}", cid_12);
    let exp_envs = [
        "TMPDIR=/tmp",
        "LANG=C.UTF-8",
        "HOME=/scratch/home",
        "CARGO_HOME=/scratch/cargo",
        "CARGO_TARGET_DIR=/scratch/target",
        "CARGO_NET_OFFLINE=true",
        "RUSTUP_HOME=/usr/local/rustup",
        "PATH=/usr/local/cargo/bin:/usr/local/bin:/usr/bin:/bin",
        exp_hostname.as_str(),
    ];
    let mut env_seen = [false; 9];
    for item in env_arr {
        let Some(s) = item.as_str() else {
            return Err(INVALID_OCI_SPEC);
        };
        let mut found = false;
        for (i, &exp_e) in exp_envs.iter().enumerate() {
            if s == exp_e {
                if env_seen[i] {
                    return Err(INVALID_OCI_SPEC);
                }
                env_seen[i] = true;
                found = true;
                break;
            }
        }
        if !found {
            return Err(INVALID_OCI_SPEC);
        }
    }

    let Some(linux_obj) = oci_spec_get_opt_field(root_obj, "linux").and_then(|v| v.as_object()) else {
        return Err(INVALID_OCI_SPEC);
    };
    let Some(res_obj) = oci_spec_get_opt_field(linux_obj, "resources").and_then(|v| v.as_object()) else {
        return Err(INVALID_OCI_SPEC);
    };
    let Some(mem_obj) = oci_spec_get_opt_field(res_obj, "memory").and_then(|v| v.as_object()) else {
        return Err(INVALID_OCI_SPEC);
    };
    if oci_spec_get_opt_field(mem_obj, "limit").and_then(|v| v.as_u64()) != Some(536870912)
        || oci_spec_get_opt_field(mem_obj, "swap").and_then(|v| v.as_u64()) != Some(536870912)
    {
        return Err(INVALID_OCI_SPEC);
    }
    let Some(cpu_obj) = oci_spec_get_opt_field(res_obj, "cpu").and_then(|v| v.as_object()) else {
        return Err(INVALID_OCI_SPEC);
    };
    if oci_spec_get_opt_field(cpu_obj, "quota").and_then(|v| v.as_u64()) != Some(100000)
        || oci_spec_get_opt_field(cpu_obj, "period").and_then(|v| v.as_u64()) != Some(100000)
    {
        return Err(INVALID_OCI_SPEC);
    }
    let Some(pids_obj) = oci_spec_get_opt_field(res_obj, "pids").and_then(|v| v.as_object()) else {
        return Err(INVALID_OCI_SPEC);
    };
    if oci_spec_get_opt_field(pids_obj, "limit").and_then(|v| v.as_u64()) != Some(128) {
        return Err(INVALID_OCI_SPEC);
    }
    if let Some(rdev) = oci_spec_get_opt_field(res_obj, "devices") {
        let Some(arr) = rdev.as_array() else {
            return Err(INVALID_OCI_SPEC);
        };
        if !arr.is_empty() {
            return Err(INVALID_OCI_SPEC);
        }
    }
    if let Some(ldev) = oci_spec_get_opt_field(linux_obj, "devices") {
        let Some(arr) = ldev.as_array() else {
            return Err(INVALID_OCI_SPEC);
        };
        if !arr.is_empty() {
            return Err(INVALID_OCI_SPEC);
        }
    }
    if let Some(sysctl) = oci_spec_get_opt_field(linux_obj, "sysctl") {
        let Some(obj) = sysctl.as_object() else {
            return Err(INVALID_OCI_SPEC);
        };
        if !obj.is_empty() {
            return Err(INVALID_OCI_SPEC);
        }
    }
    if let Some(prop) = oci_spec_get_opt_field(linux_obj, "rootfsPropagation") {
        if prop.as_str() != Some("rprivate") {
            return Err(INVALID_OCI_SPEC);
        }
    }

    let Some(ns_arr) = oci_spec_get_opt_field(linux_obj, "namespaces").and_then(|v| v.as_array()) else {
        return Err(INVALID_OCI_SPEC);
    };
    if ns_arr.len() != 7 {
        return Err(INVALID_OCI_SPEC);
    }
    let exp_ns = ["pid", "network", "ipc", "uts", "mount", "user", "cgroup"];
    let mut ns_seen = [false; 7];
    for ns_item in ns_arr {
        let Some(ns_obj) = ns_item.as_object() else {
            return Err(INVALID_OCI_SPEC);
        };
        if !oci_spec_has_only_keys(ns_obj, &["type", "path"]) {
            return Err(INVALID_OCI_SPEC);
        }
        let Some(typ) = oci_spec_get_opt_field(ns_obj, "type").and_then(|v| v.as_str()) else {
            return Err(INVALID_OCI_SPEC);
        };
        if let Some(path_val) = oci_spec_get_opt_field(ns_obj, "path") {
            if path_val.as_str() != Some("") {
                return Err(INVALID_OCI_SPEC);
            }
        }
        let mut found = false;
        for (i, &t) in exp_ns.iter().enumerate() {
            if typ == t {
                if ns_seen[i] {
                    return Err(INVALID_OCI_SPEC);
                }
                ns_seen[i] = true;
                found = true;
                break;
            }
        }
        if !found {
            return Err(INVALID_OCI_SPEC);
        }
    }

    let Some(uid_arr) = oci_spec_get_opt_field(linux_obj, "uidMappings").and_then(|v| v.as_array()) else {
        return Err(INVALID_OCI_SPEC);
    };
    if !oci_spec_check_mapping(uid_arr, [(0, 1, 501), (501, 0, 1), (502, 502, 999499)]) {
        return Err(INVALID_OCI_SPEC);
    }
    let Some(gid_arr) = oci_spec_get_opt_field(linux_obj, "gidMappings").and_then(|v| v.as_array()) else {
        return Err(INVALID_OCI_SPEC);
    };
    if !oci_spec_check_mapping(gid_arr, [(0, 1, 1000), (1000, 0, 1), (1001, 1001, 999000)]) {
        return Err(INVALID_OCI_SPEC);
    }

    let Some(seccomp_val) = oci_spec_get_opt_field(linux_obj, "seccomp") else {
        return Err(INVALID_OCI_SPEC);
    };
    let Some(seccomp_obj) = seccomp_val.as_object() else {
        return Err(INVALID_OCI_SPEC);
    };
    if oci_spec_get_opt_field(seccomp_obj, "defaultAction").and_then(|v| v.as_str()) != Some("SCMP_ACT_ERRNO") {
        return Err(INVALID_OCI_SPEC);
    }
    let Some(errno_ret) = oci_spec_get_opt_field(seccomp_obj, "defaultErrnoRet").and_then(|v| v.as_u64()) else {
        return Err(INVALID_OCI_SPEC);
    };
    if !(1..=4095).contains(&errno_ret) {
        return Err(INVALID_OCI_SPEC);
    }
    let Some(archs) = oci_spec_get_opt_field(seccomp_obj, "architectures").and_then(|v| v.as_array()) else {
        return Err(INVALID_OCI_SPEC);
    };
    if archs.len() != 2
        || archs[0].as_str() != Some("SCMP_ARCH_AARCH64")
        || archs[1].as_str() != Some("SCMP_ARCH_ARM")
    {
        return Err(INVALID_OCI_SPEC);
    }
    let Some(syscalls) = oci_spec_get_opt_field(seccomp_obj, "syscalls").and_then(|v| v.as_array()) else {
        return Err(INVALID_OCI_SPEC);
    };
    if syscalls.is_empty() || syscalls.len() > 64 {
        return Err(INVALID_OCI_SPEC);
    }
    for rule in syscalls {
        let Some(rule_obj) = rule.as_object() else {
            return Err(INVALID_OCI_SPEC);
        };
        let Some(names) = oci_spec_get_opt_field(rule_obj, "names").and_then(|v| v.as_array()) else {
            return Err(INVALID_OCI_SPEC);
        };
        if names.is_empty() || names.len() > 512 {
            return Err(INVALID_OCI_SPEC);
        }
        for n in names {
            let Some(n_str) = n.as_str() else {
                return Err(INVALID_OCI_SPEC);
            };
            if n_str.is_empty() || n_str.len() > 64 {
                return Err(INVALID_OCI_SPEC);
            }
        }
        if let Some(args_val) = oci_spec_get_opt_field(rule_obj, "args") {
            let Some(arr) = args_val.as_array() else {
                return Err(INVALID_OCI_SPEC);
            };
            if arr.len() > 16 {
                return Err(INVALID_OCI_SPEC);
            }
        }
    }
    let canonical_seccomp = crate::json::stringify(seccomp_val);
    if canonical_seccomp.len() > 65536 {
        return Err(INVALID_OCI_SPEC);
    }
    if crate::sha256::hex(canonical_seccomp.as_bytes()) != expected.seccomp_digest {
        return Err(INVALID_OCI_SPEC);
    }

    let Some(mounts_arr) = oci_spec_get_opt_field(root_obj, "mounts").and_then(|v| v.as_array()) else {
        return Err(INVALID_OCI_SPEC);
    };
    if mounts_arr.len() != 16 {
        return Err(INVALID_OCI_SPEC);
    }

    let work_src = format!("/var/home/core/sky-stage/run-{}/work", expected.nonce);
    let host_hn = format!("/run/user/501/containers/overlay-containers/{}/userdata/hostname", expected.cid);
    let host_hosts = format!("/run/user/501/containers/overlay-containers/{}/userdata/hosts", expected.cid);
    let host_shm = format!("/var/home/core/.local/share/containers/storage/overlay-containers/{}/userdata/shm", expected.cid);
    let host_passwd = format!("/var/home/core/.local/share/containers/storage/overlay-containers/{}/userdata/passwd", expected.cid);
    let host_group = format!("/var/home/core/.local/share/containers/storage/overlay-containers/{}/userdata/group", expected.cid);
    let host_cenv = format!("/run/user/501/containers/overlay-containers/{}/userdata/.containerenv", expected.cid);

    let bind_six_opts: &[&str] = &["bind", "rprivate", "ro", "nosuid", "noexec", "nodev"];
    let tmp_opts: &[&str] = &["rw", "nosuid", "nodev", "size=16777216", "rprivate"];
    let scratch_opts: &[&str] = &["rw", "nosuid", "nodev", "size=268435456", "mode=1777", "rprivate"];
    let work_opts: &[&str] = &["ro", "rprivate", "rbind"];
    let proc_opts: &[&str] = &["nosuid", "noexec", "nodev"];
    let dev_opts: &[&str] = &["nosuid", "strictatime", "mode=755", "size=65536k", "ro"];
    let sys_opts: &[&str] = &["nosuid", "noexec", "nodev", "ro"];
    let secrets_opts: &[&str] = &["ro", "nosuid", "nodev", "noexec", "size=65536", "mode=0555", "rprivate"];
    let pts_opts: &[&str] = &["nosuid", "noexec", "newinstance", "ptmxmode=0666", "mode=0620", "gid=5"];
    let mqueue_opts: &[&str] = &["nosuid", "noexec", "nodev"];
    let cgroup_opts: &[&str] = &["rprivate", "nosuid", "noexec", "nodev", "relatime", "ro"];

    let mount_rules = [
        OciMountRule { destination: "/tmp", typ: "tmpfs", source: "tmpfs", req_opts: tmp_opts, allowed_opts: tmp_opts },
        OciMountRule { destination: "/scratch", typ: "tmpfs", source: "tmpfs", req_opts: scratch_opts, allowed_opts: scratch_opts },
        OciMountRule { destination: "/work", typ: "bind", source: &work_src, req_opts: work_opts, allowed_opts: work_opts },
        OciMountRule { destination: "/proc", typ: "proc", source: "proc", req_opts: proc_opts, allowed_opts: proc_opts },
        OciMountRule { destination: "/dev", typ: "tmpfs", source: "tmpfs", req_opts: dev_opts, allowed_opts: dev_opts },
        OciMountRule { destination: "/sys", typ: "sysfs", source: "sysfs", req_opts: sys_opts, allowed_opts: sys_opts },
        OciMountRule { destination: "/run/secrets", typ: "tmpfs", source: "tmpfs", req_opts: secrets_opts, allowed_opts: secrets_opts },
        OciMountRule { destination: "/dev/pts", typ: "devpts", source: "devpts", req_opts: pts_opts, allowed_opts: pts_opts },
        OciMountRule { destination: "/dev/mqueue", typ: "mqueue", source: "mqueue", req_opts: mqueue_opts, allowed_opts: mqueue_opts },
        OciMountRule { destination: "/sys/fs/cgroup", typ: "cgroup", source: "cgroup", req_opts: cgroup_opts, allowed_opts: cgroup_opts },
        OciMountRule { destination: "/etc/hostname", typ: "bind", source: &host_hn, req_opts: bind_six_opts, allowed_opts: bind_six_opts },
        OciMountRule { destination: "/etc/hosts", typ: "bind", source: &host_hosts, req_opts: bind_six_opts, allowed_opts: bind_six_opts },
        OciMountRule { destination: "/dev/shm", typ: "bind", source: &host_shm, req_opts: bind_six_opts, allowed_opts: bind_six_opts },
        OciMountRule { destination: "/etc/passwd", typ: "bind", source: &host_passwd, req_opts: bind_six_opts, allowed_opts: bind_six_opts },
        OciMountRule { destination: "/etc/group", typ: "bind", source: &host_group, req_opts: bind_six_opts, allowed_opts: bind_six_opts },
        OciMountRule { destination: "/run/.containerenv", typ: "bind", source: &host_cenv, req_opts: bind_six_opts, allowed_opts: bind_six_opts },
    ];

    let mut seen_dest = [false; 16];
    for m in mounts_arr {
        if !oci_spec_validate_mount(m, &mount_rules, &mut seen_dest) {
            return Err(INVALID_OCI_SPEC);
        }
    }
    if !seen_dest.iter().all(|&b| b) {
        return Err(INVALID_OCI_SPEC);
    }

    let Some(masked_arr) = oci_spec_get_opt_field(linux_obj, "maskedPaths").and_then(|v| v.as_array()) else {
        return Err(INVALID_OCI_SPEC);
    };
    if masked_arr.is_empty() || masked_arr.len() > 32 {
        return Err(INVALID_OCI_SPEC);
    }
    let exp_masked = [
        "/proc/acpi",
        "/proc/kcore",
        "/proc/keys",
        "/proc/latency_stats",
        "/proc/sched_debug",
        "/proc/scsi",
        "/proc/timer_list",
        "/proc/timer_stats",
        "/sys/devices/virtual/powercap",
        "/sys/firmware",
        "/sys/fs/selinux",
        "/proc/interrupts",
    ];
    let mut masked_seen = [false; 12];
    for item in masked_arr {
        let Some(s) = item.as_str() else {
            return Err(INVALID_OCI_SPEC);
        };
        let mut found = false;
        for (i, &exp_p) in exp_masked.iter().enumerate() {
            if s == exp_p {
                masked_seen[i] = true;
                found = true;
                break;
            }
        }
        if !found {
            return Err(INVALID_OCI_SPEC);
        }
    }
    if !masked_seen.iter().all(|&b| b) {
        return Err(INVALID_OCI_SPEC);
    }

    let Some(ro_arr) = oci_spec_get_opt_field(linux_obj, "readonlyPaths").and_then(|v| v.as_array()) else {
        return Err(INVALID_OCI_SPEC);
    };
    if ro_arr.len() != 6 {
        return Err(INVALID_OCI_SPEC);
    }
    let exp_ro = [
        "/proc/asound",
        "/proc/bus",
        "/proc/fs",
        "/proc/irq",
        "/proc/sys",
        "/proc/sysrq-trigger",
    ];
    let mut ro_seen = [false; 6];
    for item in ro_arr {
        let Some(s) = item.as_str() else {
            return Err(INVALID_OCI_SPEC);
        };
        let mut found = false;
        for (i, &exp_p) in exp_ro.iter().enumerate() {
            if s == exp_p {
                if ro_seen[i] {
                    return Err(INVALID_OCI_SPEC);
                }
                ro_seen[i] = true;
                found = true;
                break;
            }
        }
        if !found {
            return Err(INVALID_OCI_SPEC);
        }
    }
    if !ro_seen.iter().all(|&b| b) {
        return Err(INVALID_OCI_SPEC);
    }

    let stdout_digest = crate::sha256::digest(&capture.stdout);
    let mut cid_bytes = [0u8; 64];
    cid_bytes.copy_from_slice(expected.cid.as_bytes());
    let mut nonce_bytes = [0u8; 32];
    nonce_bytes.copy_from_slice(expected.nonce.as_bytes());

    Ok(OciSpecSnapshot {
        stdout_digest,
        cid_bytes,
        nonce_bytes,
    })
}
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
    image_stdout_digest: [u8; 32],
    container_stdout_digest: [u8; 32],
    spec_stdout_digest: [u8; 32],
    cid_bytes: [u8; 64],
    nonce_bytes: [u8; 32],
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

fn oci_init_is_lower_hex(s: &str) -> bool {
    for b in s.as_bytes() {
        if !matches!(b, b'0'..=b'9' | b'a'..=b'f') {
            return false;
        }
    }
    true
}

fn oci_init_is_ascii_alnum_dash(s: &str) -> bool {
    for b in s.as_bytes() {
        if !matches!(b, b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' | b'_' | b'.' | b'-') {
            return false;
        }
    }
    true
}

fn oci_init_is_printable_ascii(s: &str) -> bool {
    for b in s.as_bytes() {
        if *b < 0x20 || *b > 0x7e {
            return false;
        }
    }
    true
}

fn oci_init_validate_capture(cap: &crate::oci_probe::Capture) -> Result<(), &'static str> {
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

fn oci_init_get_first_object<'a>(val: &'a crate::json::JsonValue) -> Result<&'a [(String, crate::json::JsonValue)], &'static str> {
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

fn oci_init_find_key<'a>(obj: &'a [(String, crate::json::JsonValue)], key: &str) -> Option<&'a crate::json::JsonValue> {
    for (k, v) in obj {
        if k.as_str() == key {
            return Some(v);
        }
    }
    None
}

fn oci_init_req_str<'a>(obj: &'a [(String, crate::json::JsonValue)], key: &str) -> Result<&'a str, &'static str> {
    match oci_init_find_key(obj, key) {
        Some(val) => match val.as_str() {
            Some(s) => Ok(s),
            None => Err(INVALID_OCI_INIT),
        },
        None => Err(INVALID_OCI_INIT),
    }
}

fn oci_init_req_bool(obj: &[(String, crate::json::JsonValue)], key: &str) -> Result<bool, &'static str> {
    match oci_init_find_key(obj, key) {
        Some(val) => match val.as_bool() {
            Some(b) => Ok(b),
            None => Err(INVALID_OCI_INIT),
        },
        None => Err(INVALID_OCI_INIT),
    }
}

fn oci_init_req_u64(obj: &[(String, crate::json::JsonValue)], key: &str) -> Result<u64, &'static str> {
    match oci_init_find_key(obj, key) {
        Some(val) => match val.as_u64() {
            Some(n) => Ok(n),
            None => Err(INVALID_OCI_INIT),
        },
        None => Err(INVALID_OCI_INIT),
    }
}

fn oci_init_req_obj<'a>(obj: &'a [(String, crate::json::JsonValue)], key: &str) -> Result<&'a [(String, crate::json::JsonValue)], &'static str> {
    match oci_init_find_key(obj, key) {
        Some(val) => match val.as_object() {
            Some(o) => Ok(o.as_slice()),
            None => Err(INVALID_OCI_INIT),
        },
        None => Err(INVALID_OCI_INIT),
    }
}

fn oci_init_req_arr<'a>(obj: &'a [(String, crate::json::JsonValue)], key: &str) -> Result<&'a [crate::json::JsonValue], &'static str> {
    match oci_init_find_key(obj, key) {
        Some(val) => match val.as_array() {
            Some(a) => Ok(a.as_slice()),
            None => Err(INVALID_OCI_INIT),
        },
        None => Err(INVALID_OCI_INIT),
    }
}

fn oci_init_check_empty_array(val: Option<&crate::json::JsonValue>) -> Result<(), &'static str> {
    match val {
        Some(v) => match v.as_array() {
            Some(a) if a.is_empty() => Ok(()),
            _ => Err(INVALID_OCI_INIT),
        },
        None => Err(INVALID_OCI_INIT),
    }
}

fn oci_init_check_null_or_empty_array(val: Option<&crate::json::JsonValue>) -> Result<(), &'static str> {
    match val {
        Some(crate::json::JsonValue::Null) => Ok(()),
        Some(v) => match v.as_array() {
            Some(a) if a.is_empty() => Ok(()),
            _ => Err(INVALID_OCI_INIT),
        },
        None => Err(INVALID_OCI_INIT),
    }
}

fn oci_init_check_null_or_empty_obj(val: Option<&crate::json::JsonValue>) -> Result<(), &'static str> {
    match val {
        Some(crate::json::JsonValue::Null) => Ok(()),
        Some(v) => match v.as_object() {
            Some(o) if o.is_empty() => Ok(()),
            _ => Err(INVALID_OCI_INIT),
        },
        None => Err(INVALID_OCI_INIT),
    }
}

fn oci_init_check_empty_obj(val: Option<&crate::json::JsonValue>) -> Result<(), &'static str> {
    match val {
        Some(v) => match v.as_object() {
            Some(o) if o.is_empty() => Ok(()),
            _ => Err(INVALID_OCI_INIT),
        },
        None => Err(INVALID_OCI_INIT),
    }
}

fn oci_init_validate_image_obj(img: &[(String, crate::json::JsonValue)], e: &OciInitExpected<'_>) -> Result<&'static str, &'static str> {
    let id = oci_init_req_str(img, "Id")?;
    if id.len() != 64 || !oci_init_is_lower_hex(id) {
        return Err(INVALID_OCI_INIT);
    }
    let digest = oci_init_req_str(img, "Digest")?;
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
    if oci_init_req_str(img, "Os")? != "linux" {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_str(img, "Architecture")? != "arm64" {
        return Err(INVALID_OCI_INIT);
    }

    let repo_digests_arr = oci_init_req_arr(img, "RepoDigests")?;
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

    if e.cid.len() != 64 || !oci_init_is_lower_hex(e.cid) {
        return Err(INVALID_OCI_INIT);
    }
    if e.contract_digest.len() != 64 || !oci_init_is_lower_hex(e.contract_digest) {
        return Err(INVALID_OCI_INIT);
    }
    if e.revision.len() != 64 || !oci_init_is_lower_hex(e.revision) {
        return Err(INVALID_OCI_INIT);
    }
    if e.nonce.len() != 32 || !oci_init_is_lower_hex(e.nonce) {
        return Err(INVALID_OCI_INIT);
    }
    if !oci_init_is_ascii_alnum_dash(e.check_id) {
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
    if img_hex.len() != 64 || !oci_init_is_lower_hex(img_hex) {
        return Err(INVALID_OCI_INIT);
    }

    let sha_prefix = "sha256:";
    let platform_hex = match e.platform_digest.strip_prefix(sha_prefix) {
        Some(h) => h,
        None => return Err(INVALID_OCI_INIT),
    };
    if platform_hex.len() != 64 || !oci_init_is_lower_hex(platform_hex) {
        return Err(INVALID_OCI_INIT);
    }

    if e.timeout_seconds < 1 || e.timeout_seconds > 60 {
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
            if !oci_init_is_printable_ascii(arg) {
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

    oci_init_validate_capture(image)?;
    oci_init_validate_capture(container)?;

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

    let img_obj = oci_init_get_first_object(&img_json)?;
    let cnt_obj = oci_init_get_first_object(&cnt_json)?;

    let _ = oci_init_validate_image_obj(img_obj, e)?;
    let image_id = oci_init_req_str(img_obj, "Id")?;

    if oci_init_req_str(cnt_obj, "Id")? != e.cid {
        return Err(INVALID_OCI_INIT);
    }

    let cnt_name = oci_init_req_str(cnt_obj, "Name")?;
    let name_prefix = "sky-m3b-native-";
    let name_nonce = match cnt_name.strip_prefix(name_prefix) {
        Some(n) => n,
        None => return Err(INVALID_OCI_INIT),
    };
    if name_nonce != e.nonce {
        return Err(INVALID_OCI_INIT);
    }

    if oci_init_req_str(cnt_obj, "Image")? != image_id {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_str(cnt_obj, "ImageDigest")? != e.platform_digest {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_str(cnt_obj, "ImageName")? != e.image {
        return Err(INVALID_OCI_INIT);
    }

    if oci_init_req_u64(cnt_obj, "RestartCount")? != 0 {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_bool(cnt_obj, "IsInfra")? {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_bool(cnt_obj, "IsService")? {
        return Err(INVALID_OCI_INIT);
    }
    if !oci_init_req_str(cnt_obj, "Pod")?.is_empty() {
        return Err(INVALID_OCI_INIT);
    }
    if !oci_init_req_str(cnt_obj, "Namespace")?.is_empty() {
        return Err(INVALID_OCI_INIT);
    }
    oci_init_check_empty_array(oci_init_find_key(cnt_obj, "Dependencies"))?;
    oci_init_check_empty_array(oci_init_find_key(cnt_obj, "ExecIDs"))?;
    oci_init_check_null_or_empty_array(oci_init_find_key(cnt_obj, "BoundingCaps"))?;
    oci_init_check_null_or_empty_array(oci_init_find_key(cnt_obj, "EffectiveCaps"))?;

    let config_path = oci_init_req_str(cnt_obj, "OCIConfigPath")?;
    let p1 = "/var/home/core/.local/share/containers/storage/overlay-containers/";
    let p2 = "/userdata/config.json";
    let config_cid = match config_path.strip_prefix(p1).and_then(|r| r.strip_suffix(p2)) {
        Some(c) => c,
        None => return Err(INVALID_OCI_INIT),
    };
    if config_cid != e.cid {
        return Err(INVALID_OCI_INIT);
    }

    let state = oci_init_req_obj(cnt_obj, "State")?;
    if oci_init_req_str(state, "Status")? != "initialized" {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_bool(state, "Running")? {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_bool(state, "Paused")? {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_bool(state, "Restarting")? {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_bool(state, "OOMKilled")? {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_bool(state, "Dead")? {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_u64(state, "ExitCode")? != 0 {
        return Err(INVALID_OCI_INIT);
    }
    if !oci_init_req_str(state, "Error")?.is_empty() {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_str(state, "StartedAt")? != "0001-01-01T00:00:00Z" {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_str(state, "FinishedAt")? != "0001-01-01T00:00:00Z" {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_str(state, "OciVersion")? != "1.3.0" {
        return Err(INVALID_OCI_INIT);
    }
    let pid = oci_init_req_u64(state, "Pid")?;
    if pid == 0 || pid > u32::MAX as u64 {
        return Err(INVALID_OCI_INIT);
    }
    let conmon_pid = oci_init_req_u64(state, "ConmonPid")?;
    if conmon_pid == 0 || conmon_pid > u32::MAX as u64 {
        return Err(INVALID_OCI_INIT);
    }

    let config = oci_init_req_obj(cnt_obj, "Config")?;
    if oci_init_req_str(config, "Image")? != e.image {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_str(config, "User")? != "501:501" {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_str(config, "WorkingDir")? != "/work" {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_str(config, "Umask")? != "0022" {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_u64(config, "Timeout")? != e.timeout_seconds {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_bool(config, "Tty")? {
        return Err(INVALID_OCI_INIT);
    }
    if !oci_init_req_bool(config, "OpenStdin")? {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_bool(config, "StdinOnce")? {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_bool(config, "AttachStdin")? {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_bool(config, "AttachStdout")? {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_bool(config, "AttachStderr")? {
        return Err(INVALID_OCI_INIT);
    }

    let ep = oci_init_req_arr(config, "Entrypoint")?;
    if ep.len() != 1 || ep[0].as_str() != Some("/bin/sh") {
        return Err(INVALID_OCI_INIT);
    }

    let cmd = oci_init_req_arr(config, "Cmd")?;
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

    let hc = oci_init_req_obj(config, "Healthcheck")?;
    let hc_test = oci_init_req_arr(hc, "Test")?;
    if hc_test.len() != 1 || hc_test[0].as_str() != Some("NONE") {
        return Err(INVALID_OCI_INIT);
    }

    oci_init_check_null_or_empty_obj(oci_init_find_key(config, "Volumes"))?;
    oci_init_check_null_or_empty_array(oci_init_find_key(config, "OnBuild"))?;

    let labels = oci_init_req_obj(config, "Labels")?;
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

    let env = oci_init_req_arr(config, "Env")?;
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
    if !has_h || !has_ch || !has_ctd || !has_cno || !has_rh || !has_p || !has_t || !has_l || !has_host {
        return Err(INVALID_OCI_INIT);
    }

    let hc_cfg = oci_init_req_obj(cnt_obj, "HostConfig")?;
    if oci_init_req_str(hc_cfg, "NetworkMode")? != "none" {
        return Err(INVALID_OCI_INIT);
    }
    if !oci_init_req_bool(hc_cfg, "ReadonlyRootfs")? {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_bool(hc_cfg, "Privileged")? {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_bool(hc_cfg, "AutoRemove")? {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_bool(hc_cfg, "AutoRemoveImage")? {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_bool(hc_cfg, "PublishAllPorts")? {
        return Err(INVALID_OCI_INIT);
    }
    oci_init_check_empty_array(oci_init_find_key(hc_cfg, "CapAdd"))?;

    let sec_opt = oci_init_req_arr(hc_cfg, "SecurityOpt")?;
    if sec_opt.len() != 1 || sec_opt[0].as_str() != Some("no-new-privileges") {
        return Err(INVALID_OCI_INIT);
    }

    if oci_init_req_str(hc_cfg, "PidMode")? != "private" {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_str(hc_cfg, "IpcMode")? != "private" {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_str(hc_cfg, "UTSMode")? != "private" {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_str(hc_cfg, "CgroupMode")? != "private" {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_str(hc_cfg, "UsernsMode")? != "private" {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_str(hc_cfg, "CgroupManager")? != "systemd" {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_str(hc_cfg, "Cgroups")? != "default" {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_str(hc_cfg, "CgroupParent")? != "user.slice" {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_u64(hc_cfg, "Memory")? != 536870912 {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_u64(hc_cfg, "MemorySwap")? != 536870912 {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_u64(hc_cfg, "PidsLimit")? != 128 {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_u64(hc_cfg, "CpuPeriod")? != 100000 {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_u64(hc_cfg, "CpuQuota")? != 100000 {
        return Err(INVALID_OCI_INIT);
    }

    let rp = oci_init_req_obj(hc_cfg, "RestartPolicy")?;
    if oci_init_req_str(rp, "Name")? != "no" {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_u64(rp, "MaximumRetryCount")? != 0 {
        return Err(INVALID_OCI_INIT);
    }

    let log_cfg = oci_init_req_obj(hc_cfg, "LogConfig")?;
    if oci_init_req_str(log_cfg, "Type")? != "none" {
        return Err(INVALID_OCI_INIT);
    }

    oci_init_check_empty_array(oci_init_find_key(hc_cfg, "Devices"))?;
    oci_init_check_empty_obj(oci_init_find_key(hc_cfg, "PortBindings"))?;
    oci_init_check_null_or_empty_array(oci_init_find_key(hc_cfg, "VolumesFrom"))?;

    let id_maps = oci_init_req_obj(hc_cfg, "IDMappings")?;
    let uid_map = oci_init_req_arr(id_maps, "UidMap")?;
    if uid_map.len() != 3
        || uid_map[0].as_str() != Some("0:1:501")
        || uid_map[1].as_str() != Some("501:0:1")
        || uid_map[2].as_str() != Some("502:502:999499")
    {
        return Err(INVALID_OCI_INIT);
    }
    let gid_map = oci_init_req_arr(id_maps, "GidMap")?;
    if gid_map.len() != 3
        || gid_map[0].as_str() != Some("0:1:1000")
        || gid_map[1].as_str() != Some("1000:0:1")
        || gid_map[2].as_str() != Some("1001:1001:999000")
    {
        return Err(INVALID_OCI_INIT);
    }

    let binds = oci_init_req_arr(hc_cfg, "Binds")?;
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

    let tmpfs = oci_init_req_obj(hc_cfg, "Tmpfs")?;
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

    let mounts = oci_init_req_arr(cnt_obj, "Mounts")?;
    if mounts.len() != 1 {
        return Err(INVALID_OCI_INIT);
    }
    let m0 = match mounts[0].as_object() {
        Some(o) => o.as_slice(),
        None => return Err(INVALID_OCI_INIT),
    };
    for (k, _) in m0 {
        match k.as_str() {
            "Type" | "Source" | "Destination" | "Driver" | "Mode" | "Options" | "RW" | "Propagation" => {}
            _ => return Err(INVALID_OCI_INIT),
        }
    }
    if oci_init_req_str(m0, "Type")? != "bind" {
        return Err(INVALID_OCI_INIT);
    }
    let m_source = oci_init_req_str(m0, "Source")?;
    let mp1 = "/var/home/core/sky-stage/run-";
    let mp2 = "/work";
    let m_nonce = match m_source.strip_prefix(mp1).and_then(|r| r.strip_suffix(mp2)) {
        Some(n) => n,
        None => return Err(INVALID_OCI_INIT),
    };
    if m_nonce != e.nonce {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_str(m0, "Destination")? != "/work" {
        return Err(INVALID_OCI_INIT);
    }
    if !oci_init_req_str(m0, "Driver")?.is_empty() {
        return Err(INVALID_OCI_INIT);
    }
    if !oci_init_req_str(m0, "Mode")?.is_empty() {
        return Err(INVALID_OCI_INIT);
    }
    let m_opts = oci_init_req_arr(m0, "Options")?;
    if m_opts.len() != 1 || m_opts[0].as_str() != Some("rbind") {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_bool(m0, "RW")? {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_str(m0, "Propagation")? != "rprivate" {
        return Err(INVALID_OCI_INIT);
    }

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

// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

pub const OCI_RUNNING_BOUNDS: &str = "OCI_RUNNING_BOUNDS";
pub const INVALID_OCI_RUNNING: &str = "INVALID_OCI_RUNNING";

pub struct OciRunningSnapshot {
    prestart_stdout_digest: [u8; 32],
    running_stdout_digest: [u8; 32],
    spec_stdout_digest: [u8; 32],
    cid_bytes: [u8; 64],
    nonce_bytes: [u8; 32],
    image_stdout_digest: [u8; 32],
}

impl OciRunningSnapshot {
    pub fn execution_authority(&self) -> bool {
        false
    }

    pub fn same_boundary(&self, other: &Self) -> bool {
        self.prestart_stdout_digest == other.prestart_stdout_digest
            && self.running_stdout_digest == other.running_stdout_digest
            && self.spec_stdout_digest == other.spec_stdout_digest
            && self.cid_bytes == other.cid_bytes
            && self.nonce_bytes == other.nonce_bytes
            && self.image_stdout_digest == other.image_stdout_digest
    }
}

fn oci_running_validate_capture_metadata(capture: &crate::oci_probe::Capture) -> bool {
    if capture.status != crate::oci_probe::CaptureStatus::Completed {
        return false;
    }
    if capture.exit_code != Some(0) {
        return false;
    }
    if !capture.child_reaped || !capture.pipes_closed || !capture.output_complete {
        return false;
    }
    if capture.unreaped_child.is_some() {
        return false;
    }
    if capture.signals_before_reap != 0 || capture.signals_after_reap != 0 {
        return false;
    }
    if capture.scope_cleanup_verified {
        return false;
    }
    if !capture.stderr.is_empty() {
        return false;
    }
    if !capture.wall_seconds.is_finite() || capture.wall_seconds < 0.0 || capture.wall_seconds > 10.0 {
        return false;
    }
    true
}

fn oci_running_validate_started_at(val: &crate::json::JsonValue) -> bool {
    let Some(s) = val.as_str() else {
        return false;
    };
    let bytes = s.as_bytes();
    let len = bytes.len();
    if !(1..=64).contains(&len) {
        return false;
    }
    if s == "0001-01-01T00:00:00Z" {
        return false;
    }
    for &b in bytes {
        if !(0x20..=0x7e).contains(&b) {
            return false;
        }
    }
    true
}

fn oci_running_validate_cgroup_path(val: &crate::json::JsonValue) -> bool {
    let Some(s) = val.as_str() else {
        return false;
    };
    let bytes = s.as_bytes();
    let len = bytes.len();
    if !(2..=1024).contains(&len) {
        return false;
    }
    for &b in bytes {
        if !(0x20..=0x7e).contains(&b) || b == b'\\' {
            return false;
        }
    }
    if bytes[0] != b'/' {
        return false;
    }
    let mut seg_start = 1;
    while seg_start < len {
        let seg_end = match bytes[seg_start..].iter().position(|&b| b == b'/') {
            Some(pos) => seg_start + pos,
            None => len,
        };
        let seg = &bytes[seg_start..seg_end];
        if seg.is_empty() || seg == b"." || seg == b".." {
            return false;
        }
        seg_start = seg_end + 1;
    }
    if bytes[len - 1] == b'/' {
        return false;
    }
    true
}

fn oci_running_validate_u32_range(val: &crate::json::JsonValue) -> bool {
    let Some(n) = val.as_u64() else {
        return false;
    };
    (1..=2147483647).contains(&n)
}

pub fn validate_running_container(
    initialized: &OciInitSnapshot,
    prestart: &crate::oci_probe::Capture,
    running: &crate::oci_probe::Capture,
    spec: &OciSpecSnapshot,
) -> Result<OciRunningSnapshot, &'static str> {
    let pre_stdout_len = prestart.stdout.len();
    let run_stdout_len = running.stdout.len();
    let pre_stderr_len = prestart.stderr.len();
    let run_stderr_len = running.stderr.len();

    if !(1..=65536).contains(&pre_stdout_len)
        || !(1..=65536).contains(&run_stdout_len)
        || pre_stderr_len > 65536
        || run_stderr_len > 65536
    {
        return Err(OCI_RUNNING_BOUNDS);
    }

    if !oci_running_validate_capture_metadata(prestart) || !oci_running_validate_capture_metadata(running) {
        return Err(INVALID_OCI_RUNNING);
    }

    let prestart_digest = crate::sha256::digest(&prestart.stdout);
    if prestart_digest != initialized.container_stdout_digest {
        return Err(INVALID_OCI_RUNNING);
    }
    if spec.stdout_digest != initialized.spec_stdout_digest
        || spec.cid_bytes != initialized.cid_bytes
        || spec.nonce_bytes != initialized.nonce_bytes
    {
        return Err(INVALID_OCI_RUNNING);
    }

    let prestart_str = match std::str::from_utf8(&prestart.stdout) {
        Ok(s) => s,
        Err(_) => return Err(INVALID_OCI_RUNNING),
    };
    let running_str = match std::str::from_utf8(&running.stdout) {
        Ok(s) => s,
        Err(_) => return Err(INVALID_OCI_RUNNING),
    };

    let prestart_json = match crate::json::parse(prestart_str) {
        Ok(v) => v,
        Err(_) => return Err(INVALID_OCI_RUNNING),
    };
    let running_json = match crate::json::parse(running_str) {
        Ok(v) => v,
        Err(_) => return Err(INVALID_OCI_RUNNING),
    };

    let (Some(pre_arr), Some(run_arr)) = (prestart_json.as_array(), running_json.as_array()) else {
        return Err(INVALID_OCI_RUNNING);
    };
    if pre_arr.len() != 1 || run_arr.len() != 1 {
        return Err(INVALID_OCI_RUNNING);
    }

    let (Some(pre_obj), Some(run_obj)) = (pre_arr[0].as_object(), run_arr[0].as_object()) else {
        return Err(INVALID_OCI_RUNNING);
    };
    let pre_klen = pre_obj.len();
    let run_klen = run_obj.len();
    if !(1..=128).contains(&pre_klen) || pre_klen != run_klen {
        return Err(INVALID_OCI_RUNNING);
    }

    let mut has_state = false;
    for (k, pre_v) in pre_obj.iter() {
        let k_str = k.as_str();
        if k_str == "State" {
            has_state = true;
        }
        let Some(run_v) = pre_arr[0].get(k_str).and_then(|_| run_obj.iter().find(|(rk, _)| rk == k).map(|(_, rv)| rv)) else {
            return Err(INVALID_OCI_RUNNING);
        };
        if k_str != "State" && pre_v != run_v {
            return Err(INVALID_OCI_RUNNING);
        }
    }
    if !has_state {
        return Err(INVALID_OCI_RUNNING);
    }

    for (rk, _) in run_obj.iter() {
        if !pre_obj.iter().any(|(pk, _)| pk == rk) {
            return Err(INVALID_OCI_RUNNING);
        }
    }

    let pre_state = match pre_arr[0].get("State").and_then(|v| v.as_object()) {
        Some(o) => o,
        None => return Err(INVALID_OCI_RUNNING),
    };
    let run_state = match run_arr[0].get("State").and_then(|v| v.as_object()) {
        Some(o) => o,
        None => return Err(INVALID_OCI_RUNNING),
    };
    let pre_state_len = pre_state.len();
    let run_state_len = run_state.len();
    if !(1..=32).contains(&pre_state_len) || !(1..=32).contains(&run_state_len) {
        return Err(INVALID_OCI_RUNNING);
    }

    let pre_has_cgroup = pre_state.iter().any(|(k, _)| k == "CgroupPath");
    let expected_run_len = if pre_has_cgroup { pre_state_len } else { pre_state_len + 1 };
    if run_state_len != expected_run_len {
        return Err(INVALID_OCI_RUNNING);
    }

    for (pk, _) in pre_state.iter() {
        if !run_state.iter().any(|(rk, _)| rk == pk) {
            return Err(INVALID_OCI_RUNNING);
        }
    }

    for (rk, _) in run_state.iter() {
        if rk == "CgroupPath" {
            continue;
        }
        if !pre_state.iter().any(|(pk, _)| pk == rk) {
            return Err(INVALID_OCI_RUNNING);
        }
    }

    for (pk, pv) in pre_state.iter() {
        let k = pk.as_str();
        if k == "Status"
            || k == "Running"
            || k == "Pid"
            || k == "ConmonPid"
            || k == "StartedAt"
            || k == "CgroupPath"
        {
            continue;
        }
        let Some((_, rv)) = run_state.iter().find(|(rk, _)| rk == pk) else {
            return Err(INVALID_OCI_RUNNING);
        };
        if pv != rv {
            return Err(INVALID_OCI_RUNNING);
        }
    }

    let run_state_val = &run_arr[0].get("State").unwrap();

    let Some(status) = run_state_val.get("Status").and_then(|v| v.as_str()) else {
        return Err(INVALID_OCI_RUNNING);
    };
    if status != "running" {
        return Err(INVALID_OCI_RUNNING);
    }

    let Some(running_flag) = run_state_val.get("Running").and_then(|v| v.as_bool()) else {
        return Err(INVALID_OCI_RUNNING);
    };
    if !running_flag {
        return Err(INVALID_OCI_RUNNING);
    }

    for &bool_key in &["Paused", "Restarting", "OOMKilled", "Dead"] {
        let Some(b) = run_state_val.get(bool_key).and_then(|v| v.as_bool()) else {
            return Err(INVALID_OCI_RUNNING);
        };
        if b {
            return Err(INVALID_OCI_RUNNING);
        }
    }

    let Some(exit_code) = run_state_val.get("ExitCode").and_then(|v| v.as_u64()) else {
        return Err(INVALID_OCI_RUNNING);
    };
    if exit_code != 0 {
        return Err(INVALID_OCI_RUNNING);
    }

    let Some(err_str) = run_state_val.get("Error").and_then(|v| v.as_str()) else {
        return Err(INVALID_OCI_RUNNING);
    };
    if !err_str.is_empty() {
        return Err(INVALID_OCI_RUNNING);
    }

    let Some(finished_at) = run_state_val.get("FinishedAt").and_then(|v| v.as_str()) else {
        return Err(INVALID_OCI_RUNNING);
    };
    if finished_at != "0001-01-01T00:00:00Z" {
        return Err(INVALID_OCI_RUNNING);
    }

    let (Some(pre_oci), Some(run_oci)) = (
        pre_arr[0].get("State").unwrap().get("OciVersion"),
        run_state_val.get("OciVersion"),
    ) else {
        return Err(INVALID_OCI_RUNNING);
    };
    if pre_oci != run_oci {
        return Err(INVALID_OCI_RUNNING);
    }

    let (Some(pid_val), Some(conmon_val)) = (run_state_val.get("Pid"), run_state_val.get("ConmonPid")) else {
        return Err(INVALID_OCI_RUNNING);
    };
    if !oci_running_validate_u32_range(pid_val) || !oci_running_validate_u32_range(conmon_val) {
        return Err(INVALID_OCI_RUNNING);
    }

    let Some(started_at_val) = run_state_val.get("StartedAt") else {
        return Err(INVALID_OCI_RUNNING);
    };
    if !oci_running_validate_started_at(started_at_val) {
        return Err(INVALID_OCI_RUNNING);
    }

    let Some(cgroup_val) = run_state_val.get("CgroupPath") else {
        return Err(INVALID_OCI_RUNNING);
    };
    if !oci_running_validate_cgroup_path(cgroup_val) {
        return Err(INVALID_OCI_RUNNING);
    }

    let running_digest = crate::sha256::digest(&running.stdout);

    Ok(OciRunningSnapshot {
        prestart_stdout_digest: prestart_digest,
        running_stdout_digest: running_digest,
        spec_stdout_digest: initialized.spec_stdout_digest,
        cid_bytes: initialized.cid_bytes,
        nonce_bytes: initialized.nonce_bytes,
        image_stdout_digest: initialized.image_stdout_digest,
    })
}

// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

pub fn validate_initialized_container_with_budget(
    image: &crate::oci_probe::Capture,
    container: &crate::oci_probe::Capture,
    spec: &OciSpecSnapshot,
    e: &OciInitExpected<'_>,
) -> Result<OciInitSnapshot, &'static str> {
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

    if e.cid.len() != 64 || !oci_init_is_lower_hex(e.cid) {
        return Err(INVALID_OCI_INIT);
    }
    if e.contract_digest.len() != 64 || !oci_init_is_lower_hex(e.contract_digest) {
        return Err(INVALID_OCI_INIT);
    }
    if e.revision.len() != 64 || !oci_init_is_lower_hex(e.revision) {
        return Err(INVALID_OCI_INIT);
    }
    if e.nonce.len() != 32 || !oci_init_is_lower_hex(e.nonce) {
        return Err(INVALID_OCI_INIT);
    }
    if !oci_init_is_ascii_alnum_dash(e.check_id) {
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
    if img_hex.len() != 64 || !oci_init_is_lower_hex(img_hex) {
        return Err(INVALID_OCI_INIT);
    }

    let sha_prefix = "sha256:";
    let platform_hex = match e.platform_digest.strip_prefix(sha_prefix) {
        Some(h) => h,
        None => return Err(INVALID_OCI_INIT),
    };
    if platform_hex.len() != 64 || !oci_init_is_lower_hex(platform_hex) {
        return Err(INVALID_OCI_INIT);
    }

    if e.timeout_seconds < 1 || e.timeout_seconds > 3600 {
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
            if !oci_init_is_printable_ascii(arg) {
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

    oci_init_validate_capture(image)?;
    oci_init_validate_capture(container)?;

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

    let img_obj = oci_init_get_first_object(&img_json)?;
    let cnt_obj = oci_init_get_first_object(&cnt_json)?;

    let _ = oci_init_validate_image_obj(img_obj, e)?;
    let image_id = oci_init_req_str(img_obj, "Id")?;

    if oci_init_req_str(cnt_obj, "Id")? != e.cid {
        return Err(INVALID_OCI_INIT);
    }

    let cnt_name = oci_init_req_str(cnt_obj, "Name")?;
    let name_prefix = "sky-m3b-native-";
    let name_nonce = match cnt_name.strip_prefix(name_prefix) {
        Some(n) => n,
        None => return Err(INVALID_OCI_INIT),
    };
    if name_nonce != e.nonce {
        return Err(INVALID_OCI_INIT);
    }

    if oci_init_req_str(cnt_obj, "Image")? != image_id {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_str(cnt_obj, "ImageDigest")? != e.platform_digest {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_str(cnt_obj, "ImageName")? != e.image {
        return Err(INVALID_OCI_INIT);
    }

    if oci_init_req_u64(cnt_obj, "RestartCount")? != 0 {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_bool(cnt_obj, "IsInfra")? {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_bool(cnt_obj, "IsService")? {
        return Err(INVALID_OCI_INIT);
    }
    if !oci_init_req_str(cnt_obj, "Pod")?.is_empty() {
        return Err(INVALID_OCI_INIT);
    }
    if !oci_init_req_str(cnt_obj, "Namespace")?.is_empty() {
        return Err(INVALID_OCI_INIT);
    }
    oci_init_check_empty_array(oci_init_find_key(cnt_obj, "Dependencies"))?;
    oci_init_check_empty_array(oci_init_find_key(cnt_obj, "ExecIDs"))?;
    oci_init_check_null_or_empty_array(oci_init_find_key(cnt_obj, "BoundingCaps"))?;
    oci_init_check_null_or_empty_array(oci_init_find_key(cnt_obj, "EffectiveCaps"))?;

    let config_path = oci_init_req_str(cnt_obj, "OCIConfigPath")?;
    let p1 = "/var/home/core/.local/share/containers/storage/overlay-containers/";
    let p2 = "/userdata/config.json";
    let config_cid = match config_path.strip_prefix(p1).and_then(|r| r.strip_suffix(p2)) {
        Some(c) => c,
        None => return Err(INVALID_OCI_INIT),
    };
    if config_cid != e.cid {
        return Err(INVALID_OCI_INIT);
    }

    let state = oci_init_req_obj(cnt_obj, "State")?;
    if oci_init_req_str(state, "Status")? != "initialized" {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_bool(state, "Running")? {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_bool(state, "Paused")? {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_bool(state, "Restarting")? {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_bool(state, "OOMKilled")? {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_bool(state, "Dead")? {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_u64(state, "ExitCode")? != 0 {
        return Err(INVALID_OCI_INIT);
    }
    if !oci_init_req_str(state, "Error")?.is_empty() {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_str(state, "StartedAt")? != "0001-01-01T00:00:00Z" {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_str(state, "FinishedAt")? != "0001-01-01T00:00:00Z" {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_str(state, "OciVersion")? != "1.3.0" {
        return Err(INVALID_OCI_INIT);
    }
    let pid = oci_init_req_u64(state, "Pid")?;
    if pid == 0 || pid > u32::MAX as u64 {
        return Err(INVALID_OCI_INIT);
    }
    let conmon_pid = oci_init_req_u64(state, "ConmonPid")?;
    if conmon_pid == 0 || conmon_pid > u32::MAX as u64 {
        return Err(INVALID_OCI_INIT);
    }

    let config = oci_init_req_obj(cnt_obj, "Config")?;
    if oci_init_req_str(config, "Image")? != e.image {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_str(config, "User")? != "501:501" {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_str(config, "WorkingDir")? != "/work" {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_str(config, "Umask")? != "0022" {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_u64(config, "Timeout")? != e.timeout_seconds {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_bool(config, "Tty")? {
        return Err(INVALID_OCI_INIT);
    }
    if !oci_init_req_bool(config, "OpenStdin")? {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_bool(config, "StdinOnce")? {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_bool(config, "AttachStdin")? {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_bool(config, "AttachStdout")? {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_bool(config, "AttachStderr")? {
        return Err(INVALID_OCI_INIT);
    }

    let ep = oci_init_req_arr(config, "Entrypoint")?;
    if ep.len() != 1 || ep[0].as_str() != Some("/bin/sh") {
        return Err(INVALID_OCI_INIT);
    }

    let cmd = oci_init_req_arr(config, "Cmd")?;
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

    let hc = oci_init_req_obj(config, "Healthcheck")?;
    let hc_test = oci_init_req_arr(hc, "Test")?;
    if hc_test.len() != 1 || hc_test[0].as_str() != Some("NONE") {
        return Err(INVALID_OCI_INIT);
    }

    oci_init_check_null_or_empty_obj(oci_init_find_key(config, "Volumes"))?;
    oci_init_check_null_or_empty_array(oci_init_find_key(config, "OnBuild"))?;

    let labels = oci_init_req_obj(config, "Labels")?;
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

    let env = oci_init_req_arr(config, "Env")?;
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
    if !has_h || !has_ch || !has_ctd || !has_cno || !has_rh || !has_p || !has_t || !has_l || !has_host {
        return Err(INVALID_OCI_INIT);
    }

    let hc_cfg = oci_init_req_obj(cnt_obj, "HostConfig")?;
    if oci_init_req_str(hc_cfg, "NetworkMode")? != "none" {
        return Err(INVALID_OCI_INIT);
    }
    if !oci_init_req_bool(hc_cfg, "ReadonlyRootfs")? {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_bool(hc_cfg, "Privileged")? {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_bool(hc_cfg, "AutoRemove")? {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_bool(hc_cfg, "AutoRemoveImage")? {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_bool(hc_cfg, "PublishAllPorts")? {
        return Err(INVALID_OCI_INIT);
    }
    oci_init_check_empty_array(oci_init_find_key(hc_cfg, "CapAdd"))?;

    let sec_opt = oci_init_req_arr(hc_cfg, "SecurityOpt")?;
    if sec_opt.len() != 1 || sec_opt[0].as_str() != Some("no-new-privileges") {
        return Err(INVALID_OCI_INIT);
    }

    if oci_init_req_str(hc_cfg, "PidMode")? != "private" {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_str(hc_cfg, "IpcMode")? != "private" {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_str(hc_cfg, "UTSMode")? != "private" {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_str(hc_cfg, "CgroupMode")? != "private" {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_str(hc_cfg, "UsernsMode")? != "private" {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_str(hc_cfg, "CgroupManager")? != "systemd" {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_str(hc_cfg, "Cgroups")? != "default" {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_str(hc_cfg, "CgroupParent")? != "user.slice" {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_u64(hc_cfg, "Memory")? != 536870912 {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_u64(hc_cfg, "MemorySwap")? != 536870912 {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_u64(hc_cfg, "PidsLimit")? != 128 {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_u64(hc_cfg, "CpuPeriod")? != 100000 {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_u64(hc_cfg, "CpuQuota")? != 100000 {
        return Err(INVALID_OCI_INIT);
    }

    let rp = oci_init_req_obj(hc_cfg, "RestartPolicy")?;
    if oci_init_req_str(rp, "Name")? != "no" {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_u64(rp, "MaximumRetryCount")? != 0 {
        return Err(INVALID_OCI_INIT);
    }

    let log_cfg = oci_init_req_obj(hc_cfg, "LogConfig")?;
    if oci_init_req_str(log_cfg, "Type")? != "none" {
        return Err(INVALID_OCI_INIT);
    }

    oci_init_check_empty_array(oci_init_find_key(hc_cfg, "Devices"))?;
    oci_init_check_empty_obj(oci_init_find_key(hc_cfg, "PortBindings"))?;
    oci_init_check_null_or_empty_array(oci_init_find_key(hc_cfg, "VolumesFrom"))?;

    let id_maps = oci_init_req_obj(hc_cfg, "IDMappings")?;
    let uid_map = oci_init_req_arr(id_maps, "UidMap")?;
    if uid_map.len() != 3
        || uid_map[0].as_str() != Some("0:1:501")
        || uid_map[1].as_str() != Some("501:0:1")
        || uid_map[2].as_str() != Some("502:502:999499")
    {
        return Err(INVALID_OCI_INIT);
    }
    let gid_map = oci_init_req_arr(id_maps, "GidMap")?;
    if gid_map.len() != 3
        || gid_map[0].as_str() != Some("0:1:1000")
        || gid_map[1].as_str() != Some("1000:0:1")
        || gid_map[2].as_str() != Some("1001:1001:999000")
    {
        return Err(INVALID_OCI_INIT);
    }

    let binds = oci_init_req_arr(hc_cfg, "Binds")?;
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

    let tmpfs = oci_init_req_obj(hc_cfg, "Tmpfs")?;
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

    let mounts = oci_init_req_arr(cnt_obj, "Mounts")?;
    if mounts.len() != 1 {
        return Err(INVALID_OCI_INIT);
    }
    let m0 = match mounts[0].as_object() {
        Some(o) => o.as_slice(),
        None => return Err(INVALID_OCI_INIT),
    };
    for (k, _) in m0 {
        match k.as_str() {
            "Type" | "Source" | "Destination" | "Driver" | "Mode" | "Options" | "RW" | "Propagation" => {}
            _ => return Err(INVALID_OCI_INIT),
        }
    }
    if oci_init_req_str(m0, "Type")? != "bind" {
        return Err(INVALID_OCI_INIT);
    }
    let m_source = oci_init_req_str(m0, "Source")?;
    let mp1 = "/var/home/core/sky-stage/run-";
    let mp2 = "/work";
    let m_nonce = match m_source.strip_prefix(mp1).and_then(|r| r.strip_suffix(mp2)) {
        Some(n) => n,
        None => return Err(INVALID_OCI_INIT),
    };
    if m_nonce != e.nonce {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_str(m0, "Destination")? != "/work" {
        return Err(INVALID_OCI_INIT);
    }
    if !oci_init_req_str(m0, "Driver")?.is_empty() {
        return Err(INVALID_OCI_INIT);
    }
    if !oci_init_req_str(m0, "Mode")?.is_empty() {
        return Err(INVALID_OCI_INIT);
    }
    let m_opts = oci_init_req_arr(m0, "Options")?;
    if m_opts.len() != 1 || m_opts[0].as_str() != Some("rbind") {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_bool(m0, "RW")? {
        return Err(INVALID_OCI_INIT);
    }
    if oci_init_req_str(m0, "Propagation")? != "rprivate" {
        return Err(INVALID_OCI_INIT);
    }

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
