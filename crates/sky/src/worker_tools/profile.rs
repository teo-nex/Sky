// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use super::{JsonValue, Path};

pub(crate) struct NativeProfile {
    pub(super) schema_version: u32,
    pub(super) podman: String,
    pub(super) machine: String,
    pub(super) connection: String,
    pub(super) image: String,
    pub(super) platform_digest: String,
    pub(super) home: std::path::PathBuf,
    pub(super) host_stage: std::path::PathBuf,
    pub(super) configured_stage: String,
    pub(super) canonical_stage: String,
    pub(super) share_tag: String,
    pub(super) journal: std::path::PathBuf,
    pub(super) host_uid: u32,
    pub(super) host_gid: u32,
    pub(super) guest_uid: u32,
    pub(super) guest_gid: u32,
    pub(super) container_gid: u32,
    pub(super) seccomp_digest: String,
    pub(super) nonce_seed: String,
    pub(super) capacity: usize,
    guest_multiplex: bool,
}

impl NativeProfile {
    pub(crate) fn validate_checks(
        &self,
        draft: &crate::sealed::Draft,
        policy: &crate::sealed::Policy,
    ) -> Result<(), &'static str> {
        crate::native_preflight::selected(draft, policy, &self.image)
    }

    pub(super) fn verification_digest(&self) -> String {
        let values = vec![
            self.schema_version.to_string(),
            self.podman.clone(),
            self.machine.clone(),
            self.connection.clone(),
            self.image.clone(),
            self.platform_digest.clone(),
            self.home.to_string_lossy().into_owned(),
            self.host_stage.to_string_lossy().into_owned(),
            self.configured_stage.clone(),
            self.canonical_stage.clone(),
            self.share_tag.clone(),
            self.host_uid.to_string(),
            self.host_gid.to_string(),
            self.guest_uid.to_string(),
            self.guest_gid.to_string(),
            self.container_gid.to_string(),
            self.seccomp_digest.clone(),
            self.capacity.to_string(),
            self.guest_multiplex.to_string(),
        ];
        crate::sha256::hex(
            crate::json::stringify(&JsonValue::Array(
                values.into_iter().map(JsonValue::String).collect(),
            ))
            .as_bytes(),
        )
    }

    pub(crate) fn parse(text: &str) -> Result<Self, String> {
        let err_msg = "invalid native profile".to_string();

        if text.len() > 16384 {
            return Err(err_msg);
        }

        let val = match crate::json::parse(text) {
            Ok(v) => v,
            Err(_) => return Err(err_msg),
        };

        let map = match val {
            crate::json::JsonValue::Object(m) => m,
            _ => return Err(err_msg),
        };

        let expected_keys = [
            "schema_version",
            "podman",
            "machine",
            "connection",
            "image",
            "platform_digest",
            "home",
            "host_stage",
            "configured_stage",
            "canonical_stage",
            "share_tag",
            "journal",
            "host_uid",
            "host_gid",
            "guest_uid",
            "guest_gid",
            "container_gid",
            "seccomp_digest",
            "nonce_seed",
            "capacity",
        ];

        let guest_multiplex = match map.iter().find(|(key, _)| key == "guest_transport") {
            None => false,
            Some((_, value)) => match value.as_str() {
                Some("podman") => false,
                Some("openssh-multiplex") if cfg!(target_os = "macos") => true,
                _ => return Err(err_msg),
            },
        };
        let optional = usize::from(map.iter().any(|(key, _)| key == "guest_transport"));
        if map.len() != 20 + optional {
            return Err(err_msg);
        }

        let mut seen = Vec::new();
        for (k, _) in &map {
            let mut found = k == "guest_transport";
            for exp in &expected_keys {
                if k.as_str() == *exp {
                    found = true;
                    break;
                }
            }
            if !found {
                return Err(err_msg);
            }
            for s in &seen {
                if *s == k.as_str() {
                    return Err(err_msg);
                }
            }
            seen.push(k.as_str());
        }

        let get_val = |key: &str| -> Result<&crate::json::JsonValue, String> {
            for (k, v) in &map {
                if k.as_str() == key {
                    return Ok(v);
                }
            }
            Err(err_msg.clone())
        };

        let parse_u32 = |key: &str| -> Result<u32, String> {
            let jv = get_val(key)?;
            match jv {
                crate::json::JsonValue::Number(num_str) => {
                    if num_str.is_empty() {
                        return Err(err_msg.clone());
                    }
                    let bytes = num_str.as_bytes();
                    for b in bytes {
                        if !b.is_ascii_digit() {
                            return Err(err_msg.clone());
                        }
                    }
                    if bytes.len() > 1 && bytes[0] == b'0' {
                        return Err(err_msg.clone());
                    }
                    match num_str.parse::<u32>() {
                        Ok(n) => Ok(n),
                        Err(_) => Err(err_msg.clone()),
                    }
                }
                _ => Err(err_msg.clone()),
            }
        };

        let parse_bounded_str = |key: &str, max_bytes: usize| -> Result<String, String> {
            let jv = get_val(key)?;
            match jv {
                crate::json::JsonValue::String(s) => {
                    if s.len() > max_bytes {
                        return Err(err_msg.clone());
                    }
                    for c in s.chars() {
                        let cp = c as u32;
                        if cp <= 0x1f || cp == 0x7f || (cp >= 0x80 && cp <= 0x9f) {
                            return Err(err_msg.clone());
                        }
                    }
                    Ok(s.clone())
                }
                _ => Err(err_msg.clone()),
            }
        };

        let parse_clean_path =
            |key: &str, max_bytes: usize, allow_root: bool| -> Result<std::path::PathBuf, String> {
                let s = parse_bounded_str(key, max_bytes)?;
                if !s.starts_with('/') {
                    return Err(err_msg.clone());
                }
                if s.contains('\\') {
                    return Err(err_msg.clone());
                }
                if !allow_root && s == "/" {
                    return Err(err_msg.clone());
                }
                if s.len() > 1 && s.ends_with('/') {
                    return Err(err_msg.clone());
                }
                for part in s.split('/') {
                    if part.is_empty() {
                        continue;
                    }
                    if part == "." || part == ".." {
                        return Err(err_msg.clone());
                    }
                    for c in part.chars() {
                        if c == '*' || c == '?' || c == '[' || c == ']' {
                            return Err(err_msg.clone());
                        }
                    }
                }
                let bytes = s.as_bytes();
                let mut i = 0;
                while i + 1 < bytes.len() {
                    if bytes[i] == b'/' && bytes[i + 1] == b'/' {
                        return Err(err_msg.clone());
                    }
                    i += 1;
                }
                Ok(std::path::PathBuf::from(s))
            };

        let schema_version = parse_u32("schema_version")?;
        if schema_version != 1 && schema_version != 2 && schema_version != 3 {
            return Err(err_msg.clone());
        }

        let capacity = if matches!(get_val("capacity")?, crate::json::JsonValue::Null) {
            0usize
        } else {
            let capacity_num = parse_u32("capacity")?;
            if capacity_num < 1 || capacity_num > 64 {
                return Err(err_msg.clone());
            }
            capacity_num as usize
        };

        let host_uid = parse_u32("host_uid")?;
        let host_gid = parse_u32("host_gid")?;
        let guest_uid = parse_u32("guest_uid")?;
        let guest_gid = parse_u32("guest_gid")?;
        let container_gid = parse_u32("container_gid")?;

        let home = parse_clean_path("home", 4096, false)?;
        let host_stage = parse_clean_path("host_stage", 4096, true)?;
        let journal = parse_clean_path("journal", 4096, false)?;

        let podman = parse_bounded_str("podman", 1024)?;
        let machine = parse_bounded_str("machine", 1024)?;
        let connection = parse_bounded_str("connection", 1024)?;
        let image = parse_bounded_str("image", 1024)?;
        let expected_image_prefix = match schema_version {
            1 => "docker.io/library/rust@sha256:",
            2 => "docker.io/library/python@sha256:",
            3 => "docker.io/library/node@sha256:",
            _ => return Err(err_msg.clone()),
        };
        let img_digest = match image.strip_prefix(expected_image_prefix) {
            Some(d) => d,
            None => return Err(err_msg.clone()),
        };
        if img_digest.len() != 64
            || !img_digest
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        {
            return Err(err_msg.clone());
        }
        let platform_digest = parse_bounded_str("platform_digest", 1024)?;
        let configured_stage = parse_bounded_str("configured_stage", 1024)?;
        let canonical_stage = parse_bounded_str("canonical_stage", 1024)?;
        let share_tag = parse_bounded_str("share_tag", 1024)?;

        let seccomp_digest = parse_bounded_str("seccomp_digest", 64)?;
        if seccomp_digest.len() != 64 {
            return Err(err_msg.clone());
        }
        for b in seccomp_digest.as_bytes() {
            let is_hex = (*b >= b'0' && *b <= b'9') || (*b >= b'a' && *b <= b'f');
            if !is_hex {
                return Err(err_msg.clone());
            }
        }

        let nonce_seed = parse_bounded_str("nonce_seed", 32)?;
        if nonce_seed.len() != 32 {
            return Err(err_msg.clone());
        }
        for b in nonce_seed.as_bytes() {
            let is_hex = (*b >= b'0' && *b <= b'9') || (*b >= b'a' && *b <= b'f');
            if !is_hex {
                return Err(err_msg.clone());
            }
        }

        let host_stage_str = match host_stage.to_str() {
            Some(s) => s,
            None => return Err(err_msg.clone()),
        };

        let dummy_hex = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let dummy_nonce = "0123456789abcdef0123456789abcdef";

        let dummy_ctx = crate::oci_roles::Context {
            podman: &podman,
            machine: &machine,
            connection: &connection,
            image: &image,
            platform_digest: &platform_digest,
            host_stage: host_stage_str,
            configured_stage: &configured_stage,
            canonical_stage: &canonical_stage,
            share_tag: &share_tag,
            host_uid,
            host_gid,
            guest_uid,
            guest_gid,
            container_gid,
            nonce: dummy_nonce,
            contract_digest: dummy_hex,
            revision: dummy_hex,
            check_id: "admission",
            timeout_seconds: 40,
        };

        if crate::oci_roles::plan_with_budget(&dummy_ctx, crate::oci_roles::Role::MachineState)
            .is_err()
        {
            return Err(err_msg);
        }

        Ok(NativeProfile {
            schema_version,
            podman,
            machine,
            connection,
            image,
            platform_digest,
            home,
            host_stage,
            configured_stage,
            canonical_stage,
            share_tag,
            journal,
            host_uid,
            host_gid,
            guest_uid,
            guest_gid,
            container_gid,
            seccomp_digest,
            nonce_seed,
            capacity,
            guest_multiplex,
        })
    }

    pub(crate) fn home(&self) -> &Path {
        &self.home
    }

    pub(crate) fn host_stage(&self) -> &Path {
        &self.host_stage
    }

    pub(crate) fn journal(&self) -> &Path {
        &self.journal
    }

    pub(crate) fn capacity(&self) -> usize {
        self.capacity
    }

    pub(crate) fn seccomp_digest(&self) -> &str {
        &self.seccomp_digest
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn guest_scope(
        &self,
    ) -> Result<Option<crate::guest_transport::Scope>, &'static str> {
        if self.guest_multiplex {
            crate::guest_transport::Scope::activate(&self.home, self.host_uid, self.host_gid)
                .map(Some)
        } else {
            Ok(None)
        }
    }
}

impl NativeProfile {
    pub(crate) fn artifact_phase_text(
        text: &str,
        contract_digest: &str,
        state_identity: &str,
    ) -> Result<String, String> {
        let original_profile = NativeProfile::parse(text)?;
        if contract_digest.len() != 64 || state_identity.len() != 64 {
            return Err("invalid hex digest length".to_string());
        }
        for b in contract_digest.as_bytes() {
            let is_lower_hex = (*b >= b'0' && *b <= b'9') || (*b >= b'a' && *b <= b'f');
            if !is_lower_hex {
                return Err("invalid contract_digest: must be 64 ASCII lowercase hex".to_string());
            }
        }
        for b in state_identity.as_bytes() {
            let is_lower_hex = (*b >= b'0' && *b <= b'9') || (*b >= b'a' && *b <= b'f');
            if !is_lower_hex {
                return Err("invalid state_identity: must be 64 ASCII lowercase hex".to_string());
            }
        }
        let mut seed_input = String::new();
        seed_input.push_str(&original_profile.nonce_seed);
        seed_input.push_str(":sky-native-artifact-v1:");
        seed_input.push_str(contract_digest);
        seed_input.push(':');
        seed_input.push_str(state_identity);
        let full_hash = crate::sha256::hex(seed_input.as_bytes());
        let derived_seed = &full_hash[..32];

        let val = match crate::json::parse(text) {
            Ok(v) => v,
            Err(_) => return Err("invalid profile json".to_string()),
        };
        let map = match val {
            crate::json::JsonValue::Object(m) => m,
            _ => return Err("expected json object".to_string()),
        };
        let mut new_map = Vec::new();
        for (k, v) in map {
            if k == "nonce_seed" {
                new_map.push((k, crate::json::JsonValue::String(derived_seed.to_string())));
            } else {
                new_map.push((k, v));
            }
        }
        let stringified = crate::json::stringify(&crate::json::JsonValue::Object(new_map));
        let _ = NativeProfile::parse(&stringified)?;
        Ok(stringified)
    }
}

#[cfg(test)]
mod native_profile_transport_tests {
    use super::NativeProfile;

    fn profile() -> String {
        format!(
            r#"{{"schema_version":3,"podman":"/opt/homebrew/bin/podman",
            "machine":"sky-m3b","connection":"sky-m3b",
            "image":"docker.io/library/node@sha256:{}","platform_digest":"sha256:{}",
            "home":"/synthetic/home","host_stage":"/synthetic/stage",
            "configured_stage":"/home/core/sky-stage","canonical_stage":"/var/home/core/sky-stage",
            "share_tag":"{}","journal":"/synthetic/journal","host_uid":501,"host_gid":20,
            "guest_uid":501,"guest_gid":501,"container_gid":501,"seccomp_digest":"{}",
            "nonce_seed":"{}","capacity":null}}"#,
            "a".repeat(64),
            "b".repeat(64),
            "c".repeat(36),
            "d".repeat(64),
            "e".repeat(32)
        )
    }

    fn with_value(value: &str) -> String {
        let mut text = profile();
        text.pop();
        format!("{text},\"guest_transport\":{value}}}")
    }

    #[test]
    fn transport_is_opt_in_and_unknown_values_do_not_change_defaults() {
        assert!(!NativeProfile::parse(&profile()).unwrap().guest_multiplex);
        assert!(
            !NativeProfile::parse(&with_value("\"podman\""))
                .unwrap()
                .guest_multiplex
        );
        assert_eq!(
            NativeProfile::parse(&with_value("\"openssh-multiplex\"")).is_ok(),
            cfg!(target_os = "macos")
        );
        for value in [
            "null",
            "true",
            "1",
            "\"ssh\"",
            "\"openssh-multiplex \"",
            "[]",
        ] {
            assert!(NativeProfile::parse(&with_value(value)).is_err());
        }
        let duplicate = with_value("\"podman\"").replace(
            "\"capacity\":null",
            "\"guest_transport\":\"openssh-multiplex\"",
        );
        assert!(NativeProfile::parse(&duplicate).is_err());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn artifact_phases_preserve_the_explicit_transport_selection() {
        let text = with_value("\"openssh-multiplex\"");
        let derived =
            NativeProfile::artifact_phase_text(&text, &"1".repeat(64), &"2".repeat(64)).unwrap();
        let profile = NativeProfile::parse(&derived).unwrap();
        assert!(profile.guest_multiplex);
        assert_ne!(profile.nonce_seed, "e".repeat(32));
        profile.guest_scope().unwrap().unwrap().finish().unwrap();
    }
}
