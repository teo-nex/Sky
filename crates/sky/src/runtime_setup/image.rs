// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use super::{MACHINE_NAME, PODMAN_PATH, run_command_with_budget};
use crate::json::{self, JsonValue};
use std::path::Path;
use std::time::Duration;

pub(super) struct Image {
    pub schema_version: u32,
    pub reference: &'static str,
}

enum ImageOperation {
    Inspect,
    Pull,
}

fn image_command_args(image: &str, operation: ImageOperation) -> [&str; 6] {
    match operation {
        ImageOperation::Inspect => [
            "--remote",
            "--connection",
            MACHINE_NAME,
            "image",
            "inspect",
            image,
        ],
        ImageOperation::Pull => [
            "--remote",
            "--connection",
            MACHINE_NAME,
            "pull",
            "--quiet",
            image,
        ],
    }
}

pub(super) fn ensure(
    home: &Path,
    language: &str,
    allow_download: bool,
) -> Result<Image, &'static str> {
    let (schema_version, image_ref) = match language {
        "python" => (
            2u32,
            "docker.io/library/python@sha256:26730869004e2b9c4b9ad09cab8625e81d256d1ce97e72df5520e806b1709f92",
        ),
        "node" => (
            3u32,
            "docker.io/library/node@sha256:38a36422dc7de80f3ced964270f23b3b17f73af816728d21a5fbbf84bf8be46f",
        ),
        "rust" => (
            1u32,
            "docker.io/library/rust@sha256:64232e656c058f4468e8d024e990acff04f0fd5a5c0a88a574dc37773d7325c9",
        ),
        _ => unreachable!(),
    };

    let run = |op, seconds| {
        run_command_with_budget(
            PODMAN_PATH,
            &image_command_args(image_ref, op),
            home,
            Duration::from_secs(seconds),
        )
        .ok()
        .filter(|cap| cap.exit_code == Some(0))
    };
    if run(ImageOperation::Inspect, 55).is_none() {
        if !allow_download {
            return Err("DOWNLOAD_NOT_ALLOWED");
        }
        run(ImageOperation::Pull, 600).ok_or("IMAGE_PULL_FAILED")?;
    }
    let cap = run(ImageOperation::Inspect, 55).ok_or("IMAGE_INSPECT_FAILED")?;
    validate(&cap.stdout, image_ref)?;
    Ok(Image {
        schema_version,
        reference: image_ref,
    })
}

fn validate(bytes: &[u8], image_ref: &str) -> Result<(), &'static str> {
    const INVALID: &str = "IMAGE_INSPECT_FAILED";
    let value =
        json::parse(std::str::from_utf8(bytes).map_err(|_| INVALID)?).map_err(|_| INVALID)?;
    let [image] = value.as_array().ok_or(INVALID)?.as_slice() else {
        return Err(INVALID);
    };
    if image.get("Os").and_then(JsonValue::as_str) != Some("linux")
        || image.get("Architecture").and_then(JsonValue::as_str) != Some("arm64")
    {
        return Err("IMAGE_ARCHITECTURE_MISMATCH");
    }
    if !image
        .get("RepoDigests")
        .and_then(JsonValue::as_array)
        .is_some_and(|digests| {
            digests
                .iter()
                .any(|digest| digest.as_str() == Some(image_ref))
        })
    {
        return Err("IMAGE_DIGEST_MISMATCH");
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::{ImageOperation, image_command_args};

    #[test]
    fn image_inspection_binds_the_named_remote_connection() {
        assert_eq!(
            image_command_args("synthetic-image@sha256:fixture", ImageOperation::Inspect),
            [
                "--remote",
                "--connection",
                "sky-m3b",
                "image",
                "inspect",
                "synthetic-image@sha256:fixture"
            ]
        );
    }

    #[test]
    fn image_pull_binds_the_named_remote_connection() {
        assert_eq!(
            image_command_args("synthetic-image@sha256:fixture", ImageOperation::Pull),
            [
                "--remote",
                "--connection",
                "sky-m3b",
                "pull",
                "--quiet",
                "synthetic-image@sha256:fixture"
            ]
        );
    }

    #[test]
    fn requires_a_single_arm_image_with_exact_digest() {
        let good = br#"[{"Os":"linux","Architecture":"arm64","RepoDigests":["other","expected"]}]"#;
        assert_eq!(super::validate(good, "expected"), Ok(()));
        assert_eq!(
            super::validate(good, "expect"),
            Err("IMAGE_DIGEST_MISMATCH")
        );
        assert_eq!(
            super::validate(b"[{}]", "expected"),
            Err("IMAGE_ARCHITECTURE_MISMATCH")
        );
        for malformed in [b"invalid".as_slice(), b"[]", b"[{},{}]"] {
            assert_eq!(
                super::validate(malformed, "expected"),
                Err("IMAGE_INSPECT_FAILED")
            );
        }
    }
}
