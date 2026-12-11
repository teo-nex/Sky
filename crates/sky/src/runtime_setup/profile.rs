// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use super::{GUEST_STAGE_TARGET, Host, MACHINE_NAME, PODMAN_PATH, guest, image::Image};
use crate::json::{self, JsonValue};
use crate::worker_tools::NativeProfile;

const SECCOMP_CANONICAL_DIGEST: &str =
    "4f4c3e4278b510d4512037aa14b0404c982221340fe7b6fe789538911b89d9a7";

pub(super) fn encode(
    host: &Host,
    stage_str: &str,
    share_tag: &str,
    identity: guest::Identity,
    image: Image,
    nonce_seed: String,
) -> String {
    let platform_digest = image.reference.split('@').nth(1).unwrap_or("invalid");
    let profile_obj = vec![
        (
            "schema_version".to_string(),
            JsonValue::Number(image.schema_version.to_string()),
        ),
        (
            "podman".to_string(),
            JsonValue::String(PODMAN_PATH.to_string()),
        ),
        (
            "machine".to_string(),
            JsonValue::String(MACHINE_NAME.to_string()),
        ),
        (
            "connection".to_string(),
            JsonValue::String(MACHINE_NAME.to_string()),
        ),
        (
            "image".to_string(),
            JsonValue::String(image.reference.to_string()),
        ),
        (
            "platform_digest".to_string(),
            JsonValue::String(platform_digest.to_string()),
        ),
        (
            "home".to_string(),
            JsonValue::String(host.home.to_string_lossy().into_owned()),
        ),
        (
            "host_stage".to_string(),
            JsonValue::String(stage_str.to_string()),
        ),
        (
            "configured_stage".to_string(),
            JsonValue::String(GUEST_STAGE_TARGET.to_string()),
        ),
        (
            "canonical_stage".to_string(),
            JsonValue::String(guest::STAGE.to_string()),
        ),
        (
            "share_tag".to_string(),
            JsonValue::String(share_tag.to_owned()),
        ),
        (
            "journal".to_string(),
            JsonValue::String(host.journal.to_string_lossy().into_owned()),
        ),
        (
            "host_uid".to_string(),
            JsonValue::Number(host.uid.to_string()),
        ),
        (
            "host_gid".to_string(),
            JsonValue::Number(host.gid.to_string()),
        ),
        (
            "guest_uid".to_string(),
            JsonValue::Number(identity.uid.to_string()),
        ),
        (
            "guest_gid".to_string(),
            JsonValue::Number(identity.gid.to_string()),
        ),
        (
            "container_gid".to_string(),
            JsonValue::Number(host.uid.to_string()),
        ),
        (
            "seccomp_digest".to_string(),
            JsonValue::String(SECCOMP_CANONICAL_DIGEST.to_string()),
        ),
        ("nonce_seed".to_string(), JsonValue::String(nonce_seed)),
        ("capacity".to_string(), JsonValue::Null),
    ];
    json::stringify(&JsonValue::Object(profile_obj))
}

pub(super) fn write(host: &Host, data: &str) -> Result<(), &'static str> {
    NativeProfile::parse(data).map_err(|_| "PROFILE_VALIDATION_FAILED")?;
    let name = host
        .output
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("OUTPUT_WRITE_FAILED")?;
    crate::contract::validate_path_syntax(name, true).map_err(|_| "OUTPUT_WRITE_FAILED")?;
    host.output_root
        .create(name, data.as_bytes(), 0o600)
        .map_err(|_| "OUTPUT_WRITE_FAILED")?;
    Ok(())
}
