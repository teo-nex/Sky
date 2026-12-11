// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use super::stored::{CONFIG_BOUNDS, Expected, StoredSnapshot, read_stored_constraints};

pub const CONNECTION_BOUNDS: &str = "CONNECTION_BOUNDS";
pub const INVALID_CONNECTION: &str = "INVALID_CONNECTION";
pub const CONNECTION_FAILED: &str = "CONNECTION_FAILED";
pub const STALE_CONNECTION: &str = "STALE_CONNECTION";

pub struct ConnectionExpected<'a> {
    pub ssh_port: u16,
    pub host_uid: u32,
    pub identity_path: &'a str,
}

pub fn validate_named_connection(
    raw: &[u8],
    expected: &ConnectionExpected<'_>,
) -> Result<(), &'static str> {
    if raw.is_empty()
        || raw.len() > 16384
        || expected.identity_path.is_empty()
        || expected.identity_path.len() > 4096
    {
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
        expected.ssh_port, expected.host_uid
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
