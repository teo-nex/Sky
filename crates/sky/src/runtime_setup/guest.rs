// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use super::{GuestRole, checked_guest_probe};
use std::path::Path;
use std::sync::atomic::AtomicBool;

pub(super) const STAGE: &str = "/var/home/core/sky-stage";
pub(super) struct Identity {
    pub uid: u32,
    pub gid: u32,
}

pub(super) fn verify(
    home: &Path,
    current_uid: u32,
    share_tag: &str,
) -> Result<Identity, &'static str> {
    let cancel = AtomicBool::new(false);
    verify_with(current_uid, share_tag, |role| {
        checked_guest_probe(home, role, &cancel).map(|cap| cap.stdout)
    })
}

fn verify_with(
    current_uid: u32,
    share_tag: &str,
    mut probe: impl FnMut(GuestRole) -> Result<Vec<u8>, &'static str>,
) -> Result<Identity, &'static str> {
    let number = |bytes: &[u8]| std::str::from_utf8(bytes).ok()?.trim().parse::<u32>().ok();
    let uid = number(&probe(GuestRole::UserUid)?)
        .filter(|&uid| uid == current_uid)
        .ok_or("GUEST_UID_MISMATCH")?;
    let gid = number(&probe(GuestRole::UserGid)?)
        .filter(|&gid| gid > 0)
        .ok_or("GUEST_GID_INVALID")?;
    if std::str::from_utf8(&probe(GuestRole::CanonicalStage)?)
        .unwrap_or_default()
        .trim()
        != STAGE
    {
        return Err("STAGE_CANONICAL_MISMATCH");
    }
    let mounts = probe(GuestRole::VirtiofsMounts)?;
    if !std::str::from_utf8(&mounts)
        .unwrap_or_default()
        .lines()
        .any(|line| {
            let mut fields = line.split_whitespace();
            fields.next() == Some(share_tag) && fields.next() == Some(STAGE)
        })
    {
        return Err("SHARE_TAG_MISMATCH");
    }
    for role in [
        GuestRole::NoUsers,
        GuestRole::NoPrivate,
        GuestRole::NoVarFolders,
    ] {
        probe(role).map_err(|_| "GUEST_SECURITY_CHECK_FAILED")?;
    }
    Ok(Identity { uid, gid })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_first_invalid_response_and_stops_probing() {
        for (i, code) in [
            "GUEST_UID_MISMATCH",
            "GUEST_GID_INVALID",
            "STAGE_CANONICAL_MISMATCH",
            "SHARE_TAG_MISMATCH",
            "GUEST_SECURITY_CHECK_FAILED",
        ]
        .iter()
        .enumerate()
        {
            let mut replies = ["502", "30", STAGE, "sky /var/home/core/sky-stage extra", ""]
                .into_iter()
                .enumerate();
            let result = verify_with(502, "sky", |_| {
                let (index, reply) = replies.next().unwrap();
                assert!(index <= i);
                if index == i && i == 4 {
                    return Err("GUEST_PROBE_FAILED");
                }
                Ok(if index == i {
                    b"0".to_vec()
                } else {
                    reply.as_bytes().to_vec()
                })
            });
            assert_eq!(result.err(), Some(*code));
        }
    }

    #[test]
    fn identity_is_returned_only_after_all_checks() {
        let mut checks = 0;
        let id = verify_with(502, "sky", |role| {
            checks += 1;
            Ok(match role {
                GuestRole::UserUid => "502\n",
                GuestRole::UserGid => "30",
                GuestRole::CanonicalStage => STAGE,
                GuestRole::VirtiofsMounts => {
                    "other /var/home/core/sky-stage\nsky /var/home/core/sky-stage extra"
                }
                _ => "",
            }
            .as_bytes()
            .to_vec())
        })
        .unwrap();
        assert_eq!((id.uid, id.gid, checks), (502, 30, 7));
    }
}
