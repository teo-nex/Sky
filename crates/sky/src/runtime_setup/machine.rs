// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use super::{
    GUEST_STAGE_TARGET, Host, MACHINE_NAME, PODMAN_PATH, is_empty_dir, run_command_with_budget,
    stop_machine,
};
use crate::json::{self, JsonValue};
use crate::oci_vm::{Expected, read_connected_constraints};
use std::time::Duration;

pub(super) struct Machine {
    pub share_tag: String,
    pub stop_on_error: bool,
}

pub(super) fn connect(
    host: &Host,
    stage: &str,
    allow_download: bool,
) -> Result<Machine, &'static str> {
    let config = host
        .home
        .join(".config/containers/podman/machine/applehv/sky-m3b.json");
    let created = !config.exists();
    if created {
        create(host, stage, allow_download)?;
    }
    let snapshot = host
        .home_root
        .read_oci_machine_config()
        .ok()
        .flatten()
        .ok_or("CONFIG_MISMATCH")?;
    let share_tag =
        mount_tag(&snapshot.bytes, (!created).then_some(stage)).ok_or("CONFIG_MISMATCH")?;
    read_connected_constraints(
        &host.home,
        &Expected {
            host_stage: stage,
            share_tag: &share_tag,
            host_uid: host.uid,
        },
    )
    .map_err(|_| "CONFIG_MISMATCH")?;
    let started = start(&host.home, created)?;
    Ok(Machine {
        share_tag,
        stop_on_error: created || started,
    })
}

// Existing mounts must match the requested binding. A new machine just received
// its binding via --volume. Both paths also validate the connected constraints.
fn mount_tag(bytes: &[u8], existing_stage: Option<&str>) -> Option<String> {
    let config = json::parse(std::str::from_utf8(bytes).ok()?).ok()?;
    let [mount] = config.get("Mounts")?.as_array()?.as_slice() else {
        return None;
    };
    if let Some(stage) = existing_stage
        && (mount.get("Source")?.as_str()? != stage
            || mount.get("Target")?.as_str()? != GUEST_STAGE_TARGET)
    {
        return None;
    }
    Some(mount.get("Tag")?.as_str()?.to_owned())
}

fn create(host: &Host, stage_str: &str, allow_download: bool) -> Result<(), &'static str> {
    let home_path = &host.home;
    if !allow_download {
        return Err("DOWNLOAD_NOT_ALLOWED");
    }
    match is_empty_dir(&host.stage) {
        Ok(true) => {}
        _ => return Err("STAGE_NOT_EMPTY"),
    }
    if home_path
        .join(".podman/sky-m3b-ignition.sock")
        .as_os_str()
        .as_encoded_bytes()
        .len()
        > 103
    {
        return Err("RUNTIME_HOME_PATH_TOO_LONG");
    }

    let volume_arg = format!("{}:{}", stage_str, GUEST_STAGE_TARGET);
    let init_args = [
        "machine",
        "init",
        MACHINE_NAME,
        "--provider=applehv",
        "--cpus=2",
        "--memory=3072",
        "--disk-size=12",
        "--swap=0",
        "--rootful=false",
        "--import-native-ca=false",
        "--user-mode-networking=false",
        "--username=core",
        &format!("--volume={}", volume_arg),
    ];

    let cap =
        match run_command_with_budget(PODMAN_PATH, &init_args, home_path, Duration::from_secs(600))
        {
            Ok(c) => c,
            Err(_) => return Err("MACHINE_INIT_FAILED"),
        };
    if cap.exit_code != Some(0) {
        return Err("MACHINE_INIT_FAILED");
    }

    Ok(())
}

fn start(
    home_path: &std::path::Path,
    created_machine_in_this_run: bool,
) -> Result<bool, &'static str> {
    let inspect_res = run_command_with_budget(
        PODMAN_PATH,
        &["machine", "inspect", MACHINE_NAME],
        home_path,
        Duration::from_secs(55),
    );
    let inspect_cap = match inspect_res {
        Ok(c) if c.exit_code == Some(0) => c,
        _ => return Err("MACHINE_INSPECT_FAILED"),
    };
    let inspect_out = match std::str::from_utf8(&inspect_cap.stdout) {
        Ok(s) => s,
        Err(_) => return Err("MACHINE_INSPECT_FAILED"),
    };
    let inspect_json = match json::parse(inspect_out) {
        Ok(v) => v,
        Err(_) => return Err("MACHINE_INSPECT_FAILED"),
    };

    let inspect_obj = match inspect_json {
        JsonValue::Array(ref arr) if arr.len() == 1 => &arr[0],
        JsonValue::Object(_) => &inspect_json,
        _ => return Err("MACHINE_INSPECT_FAILED"),
    };
    let state_str = match inspect_obj.get("State").and_then(|v| v.as_str()) {
        Some(s) => s,
        None => return Err("MACHINE_INSPECT_FAILED"),
    };

    if state_str == "running" {
        Ok(false)
    } else if state_str == "stopped" {
        let start_timeout = if created_machine_in_this_run {
            Duration::from_secs(600)
        } else {
            Duration::from_secs(120)
        };
        let start_res = run_command_with_budget(
            PODMAN_PATH,
            &["machine", "start", MACHINE_NAME],
            home_path,
            start_timeout,
        );
        match start_res {
            Ok(c) if c.exit_code == Some(0) => Ok(true),
            _ => {
                if stop_machine(home_path).is_err() {
                    return Err("MACHINE_START_CLEANUP_FAILED");
                }
                Err("MACHINE_START_FAILED")
            }
        }
    } else {
        Err("MACHINE_INVALID_STATE")
    }
}

#[cfg(test)]
mod tests {
    use super::mount_tag;
    #[test]
    fn existing_machine_requires_exact_stage_binding() {
        let config =
            br#"{"Mounts":[{"Source":"/stage","Target":"/home/core/sky-stage","Tag":"sky"}]}"#;
        assert_eq!(mount_tag(config, Some("/stage")).as_deref(), Some("sky"));
        assert_eq!(mount_tag(config, Some("/other")), None);
        let tag_only = br#"{"Mounts":[{"Tag":"sky"}]}"#;
        assert_eq!(mount_tag(tag_only, Some("/stage")), None);
        assert_eq!(mount_tag(tag_only, None).as_deref(), Some("sky"));
    }
    #[test]
    fn multiple_or_malformed_mounts_are_rejected() {
        for bytes in [
            br#"{"Mounts":[{"Tag":"a"},{"Tag":"b"}]}"#.as_slice(),
            b"{}",
            b"bad",
        ] {
            assert_eq!(mount_tag(bytes, None), None);
        }
    }
}
