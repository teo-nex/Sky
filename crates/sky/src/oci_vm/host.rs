// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

#[cfg(target_os = "macos")]
use super::connection::{ConnectedSnapshot, read_connected_constraints};
#[cfg(target_os = "macos")]
use super::stored::Expected;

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
    p.as_os_str().as_encoded_bytes().contains(&b'\\')
}

fn host_is_valid_share_tag(tag: &str) -> bool {
    let bytes = tag.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    bytes
        .iter()
        .all(|&b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub fn read_host_constraints(
    home: &std::path::Path,
    expected: &HostExpected<'_>,
) -> Result<HostSnapshot, &'static str> {
    let home_enc_len = home.as_os_str().as_encoded_bytes().len();
    if !(1..=4096).contains(&home_enc_len) {
        return Err(HOST_BOUNDS);
    }

    let stage_enc_len = expected.host_stage.as_os_str().as_encoded_bytes().len();
    if !(1..=4096).contains(&stage_enc_len) {
        return Err(HOST_BOUNDS);
    }

    let tag_enc_len = expected.share_tag.len();
    if !(1..=36).contains(&tag_enc_len) {
        return Err(HOST_BOUNDS);
    }

    let machine_literal_len = "/.local/share/containers/podman/machine/machine".len();
    if home_enc_len
        .checked_add(machine_literal_len)
        .is_none_or(|sum| sum > 4096)
    {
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
        let connected =
            read_connected_constraints(home, &conn_expected).map_err(|_| HOST_FAILED)?;

        let stage_exp = crate::native_fs::StageExpected {
            host_stage: expected.host_stage,
            host_uid: expected.host_uid,
            host_gid: expected.host_gid,
        };
        let stage =
            crate::native_fs::read_stage_constraints(&stage_exp).map_err(|_| HOST_FAILED)?;

        let id_exp = crate::native_fs::IdentityExpected {
            home,
            host_uid: expected.host_uid,
            host_gid: expected.host_gid,
        };
        let identity =
            crate::native_fs::read_identity_constraints(&id_exp).map_err(|_| HOST_FAILED)?;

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
