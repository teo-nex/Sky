// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use super::{UNSUPPORTED_COMMAND_CAPABILITY, checks};

pub(super) fn validate_and_normalize_argv(argv: &[String]) -> Result<Vec<String>, String> {
    if crate::command::uses_macos_sandbox()
        || std::env::var_os("SKY_STANDALONE_OCI").is_some()
        || crate::builtin_check::supported(argv)
    {
        return checks::validate_and_normalize_argv(argv)
            .map_err(|_| UNSUPPORTED_COMMAND_CAPABILITY.to_string());
    }
    if argv.is_empty() {
        return Err(UNSUPPORTED_COMMAND_CAPABILITY.to_string());
    }

    if argv[0] != "python3" {
        return Err(UNSUPPORTED_COMMAND_CAPABILITY.to_string());
    }

    let mut has_b = false;
    let mut has_i = false;
    let mut idx = 1;

    while idx < argv.len() {
        let arg = &argv[idx];
        if arg == "-c" {
            break;
        } else if arg == "-B" {
            if has_b {
                return Err(UNSUPPORTED_COMMAND_CAPABILITY.to_string());
            }
            has_b = true;
            idx += 1;
        } else if arg == "-I" {
            if has_i {
                return Err(UNSUPPORTED_COMMAND_CAPABILITY.to_string());
            }
            has_i = true;
            idx += 1;
        } else {
            return Err(UNSUPPORTED_COMMAND_CAPABILITY.to_string());
        }
    }

    if idx >= argv.len() || argv[idx] != "-c" {
        return Err(UNSUPPORTED_COMMAND_CAPABILITY.to_string());
    }

    idx += 1;

    if idx != argv.len() - 1 {
        return Err(UNSUPPORTED_COMMAND_CAPABILITY.to_string());
    }

    let literal = &argv[idx];

    let mut normalized = vec!["python3".to_string(), "-I".to_string()];
    if has_b {
        normalized.push("-B".to_string());
    }
    normalized.push("-c".to_string());
    normalized.push(literal.clone());

    Ok(normalized)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_argv_validation() {
        let good1 = vec![
            "python3".to_string(),
            "-c".to_string(),
            "print(1)".to_string(),
        ];
        assert_eq!(
            validate_and_normalize_argv(&good1).unwrap(),
            vec!["python3", "-I", "-c", "print(1)"]
        );

        let good2 = vec![
            "python3".to_string(),
            "-I".to_string(),
            "-B".to_string(),
            "-c".to_string(),
            "print(1)".to_string(),
        ];
        assert_eq!(
            validate_and_normalize_argv(&good2).unwrap(),
            vec!["python3", "-I", "-B", "-c", "print(1)"]
        );

        let bad_cargo = vec!["cargo".to_string(), "test".to_string()];
        assert!(validate_and_normalize_argv(&bad_cargo).is_err());
    }
}

pub(super) fn is_native_argv(argv: &[String], schema_version: u32) -> bool {
    if argv.is_empty() {
        return false;
    }
    let a0 = argv[0].as_str();
    match schema_version {
        1 => {
            a0 == "cargo"
                || a0 == "rustc"
                || a0 == "/usr/local/cargo/bin/cargo"
                || a0 == "/usr/local/cargo/bin/rustc"
        }
        2 => a0 == "python3" || a0 == "/usr/bin/python3" || a0 == "/usr/local/bin/python3",
        3 => a0 == "node" || a0 == "/usr/bin/node" || a0 == "/usr/local/bin/node",
        _ => false,
    }
}
