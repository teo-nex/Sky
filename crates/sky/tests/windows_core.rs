// SPDX-License-Identifier: MPL-2.0
use sky::{contract, json, sha256};

#[test]
fn portable_sha256_matches_known_vector() {
    assert_eq!(
        sha256::hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

#[test]
fn portable_json_unicode_roundtrip() {
    let parsed = json::parse(r#"{"message":"Привет 😀","count":42,"items":[true,null]}"#).unwrap();
    let serialized = json::stringify(&parsed);
    let reparsed = json::parse(&serialized).unwrap();
    assert_eq!(
        reparsed.get("message").and_then(|v| v.as_str()),
        Some("Привет 😀")
    );
    assert_eq!(reparsed.get("count").and_then(|v| v.as_u64()), Some(42));
    assert_eq!(reparsed.get("items"), parsed.get("items"));
    assert_eq!(json::stringify(&reparsed), serialized);
}

#[test]
fn duplicate_json_fields_are_rejected() {
    assert!(json::parse(r#"{"scope":1,"scope":2}"#).is_err());
}

#[test]
fn contract_parser_preserves_write_scope() {
    let parsed = contract::parse_contract(r#"{"schema_version":1,"task_id":"windows-build","goal":"Check contract","inputs":["solution.py"],"scope":{"write":["solution.py"]}}"#).unwrap();
    assert_eq!(parsed.write_scope, vec!["solution.py"]);
}

#[test]
fn paths_cannot_escape_to_windows_or_posix_roots() {
    for bad in [
        "../outside.py",
        "/outside.py",
        "C:\\Windows\\file",
        "a/../../outside.py",
    ] {
        assert!(
            contract::validate_path_syntax(bad, true).is_err(),
            "accepted {bad}"
        );
    }
}

#[cfg(windows)]
mod windows {
    use super::*;
    use std::process::Command;

    #[test]
    fn binary_reports_windows_and_no_native_execution_authority() {
        let out = Command::new(env!("CARGO_BIN_EXE_sky"))
            .arg("capabilities")
            .output()
            .unwrap();
        assert!(out.status.success());
        let doc = json::parse(std::str::from_utf8(&out.stdout).unwrap()).unwrap();
        assert_eq!(doc.get("os").and_then(|v| v.as_str()), Some("windows"));
        assert_eq!(doc.get("arch").and_then(|v| v.as_str()), Some("x86_64"));
        assert_eq!(
            doc.get("native_agent_execution").and_then(|v| v.as_bool()),
            Some(false)
        );
    }

    #[test]
    fn binary_help_and_version_run_natively() {
        for flag in ["--help", "--version"] {
            let out = Command::new(env!("CARGO_BIN_EXE_sky"))
                .arg(flag)
                .output()
                .unwrap();
            assert!(out.status.success());
            assert!(!out.stdout.is_empty());
        }
    }

    #[test]
    fn unsupported_entry_points_fail_before_file_or_network_work() {
        for command in ["plan", "runtime", "computer-host"] {
            let out = Command::new(env!("CARGO_BIN_EXE_sky"))
                .args([command, "--allow-download"])
                .output()
                .unwrap();
            assert_eq!(out.status.code(), Some(2), "{command}");
            let doc = json::parse(std::str::from_utf8(&out.stdout).unwrap()).unwrap();
            assert_eq!(
                doc.get("code").and_then(|v| v.as_str()),
                Some("UNSUPPORTED_PLATFORM")
            );
            assert_eq!(
                doc.get("execution_authority").and_then(|v| v.as_bool()),
                Some(false)
            );
        }
    }

    #[test]
    fn unsupported_root_open_does_not_allocate_a_directory() {
        let path =
            std::env::temp_dir().join(format!("sky-unsupported-root-{}", std::process::id()));
        assert!(!path.exists());
        assert!(sky::native_fs::Root::open(&path).is_err());
        assert!(!path.exists());
    }
}
