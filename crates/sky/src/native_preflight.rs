// Sky by NEXCORE - Created by Teo
// SPDX-License-Identifier: MPL-2.0

use crate::sealed::{Draft, Policy, PolicyRow};

pub(crate) const TIMEOUT: &str = "NATIVE_CHECK_TIMEOUT_UNSUPPORTED";
pub(crate) const CWD: &str = "NATIVE_CHECK_CWD_UNSUPPORTED";
pub(crate) const EXECUTABLE: &str = "NATIVE_CHECK_EXECUTABLE_UNSUPPORTED";

// Shared by pure admission and execution; this never grants authority or starts a process.
pub(crate) fn executable(row: &PolicyRow, image: &str) -> Result<&'static str, &'static str> {
    if !(40..=120).contains(&row.timeout) {
        return Err(TIMEOUT);
    }
    if row.cwd != "." {
        return Err(CWD);
    }
    match row.argv.first().map(String::as_str) {
        Some("cargo" | "/usr/local/cargo/bin/cargo")
            if image.starts_with("docker.io/library/rust@sha256:") =>
        {
            Ok("/usr/local/cargo/bin/cargo")
        }
        Some("rustc" | "/usr/local/cargo/bin/rustc")
            if image.starts_with("docker.io/library/rust@sha256:") =>
        {
            Ok("/usr/local/cargo/bin/rustc")
        }
        Some("python3" | "/usr/bin/python3" | "/usr/local/bin/python3")
            if image.starts_with("docker.io/library/python@sha256:") =>
        {
            Ok("/usr/local/bin/python3")
        }
        Some("node" | "/usr/bin/node" | "/usr/local/bin/node")
            if image.starts_with("docker.io/library/node@sha256:") =>
        {
            Ok("/usr/local/bin/node")
        }
        _ => Err(EXECUTABLE),
    }
}

pub(crate) fn selected(draft: &Draft, policy: &Policy, image: &str) -> Result<(), &'static str> {
    // Policy-only rows and optional commands are not mandatory checks.
    for id in &draft.checks {
        let mut rows = policy.checks.iter().filter(|row| &row.id == id);
        let row = rows.next().ok_or("INVALID_INPUT")?;
        if rows.next().is_some() {
            return Err("INVALID_INPUT");
        }
        executable(row, image)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(name: &str) -> PolicyRow {
        PolicyRow {
            id: "test".into(),
            argv: vec![name.into(), "-B".into(), "test.py".into()],
            cwd: ".".into(),
            timeout: 40,
        }
    }

    #[test]
    fn executable_mapping_matches_the_held_image_and_preserves_arguments() {
        for (family, names, expected) in [
            (
                "rust",
                vec!["cargo", "/usr/local/cargo/bin/cargo"],
                "/usr/local/cargo/bin/cargo",
            ),
            (
                "rust",
                vec!["rustc", "/usr/local/cargo/bin/rustc"],
                "/usr/local/cargo/bin/rustc",
            ),
            (
                "python",
                vec!["python3", "/usr/bin/python3", "/usr/local/bin/python3"],
                "/usr/local/bin/python3",
            ),
            (
                "node",
                vec!["node", "/usr/bin/node", "/usr/local/bin/node"],
                "/usr/local/bin/node",
            ),
        ] {
            for name in names {
                let r = row(name);
                let original = r.clone();
                for image_family in ["rust", "python", "node"] {
                    let image =
                        format!("docker.io/library/{image_family}@sha256:{}", "a".repeat(64));
                    assert_eq!(
                        executable(&r, &image),
                        if family == image_family {
                            Ok(expected)
                        } else {
                            Err(EXECUTABLE)
                        }
                    );
                }
                assert_eq!(r, original);
            }
        }
    }

    #[test]
    fn timeout_cwd_and_executable_bounds_fail_without_a_fallback() {
        let image = format!("docker.io/library/python@sha256:{}", "a".repeat(64));
        for seconds in [0, 1, 30, 39, 40, 120, 121, u64::MAX] {
            let mut r = row("python3");
            r.timeout = seconds;
            assert_eq!(
                executable(&r, &image).is_ok(),
                (40..=120).contains(&seconds)
            );
        }
        let mut r = row("python3");
        r.cwd = "src".into();
        assert_eq!(executable(&r, &image), Err(CWD));
        for name in ["sh", "python", "python3 ", "/tmp/python3", ""] {
            assert_eq!(executable(&row(name), &image), Err(EXECUTABLE));
        }
        r = row("python3");
        r.argv.clear();
        assert_eq!(executable(&r, &image), Err(EXECUTABLE));
    }

    #[test]
    fn every_selected_check_is_admitted_but_unselected_rows_are_ignored() {
        let mut draft = crate::sealed::parse_draft(
            r#"{
            "schema_version":2,"task_id":"preflight","goal":"Check x",
            "inputs":["x"],"scope":{"write":["x"]},"commands":[],"checks":["test"],
            "context":{"summary":"Synthetic fixture."},
            "requirements":[{"text":"Check x","source":"x","checks":["test"]}],
            "budgets":{"model_calls":4,"tool_calls":8,"seconds":180,"context_chars":128000}
        }"#,
        )
        .unwrap();
        let mut policy = crate::sealed::parse_policy(
            r#"{
            "read":["x"],"write":["x"],"commands":[],
            "checks":[{"id":"test","argv":["python3","x"],"cwd":".","timeout":40},
                      {"id":"unused","argv":["sh"],"cwd":".","timeout":1}],
            "budgets":{"model_calls":4,"tool_calls":8,"seconds":180,"context_chars":128000}
        }"#,
        )
        .unwrap();
        let image = format!("docker.io/library/python@sha256:{}", "a".repeat(64));
        assert_eq!(selected(&draft, &policy, &image), Ok(()));
        draft.checks.push("unused".into());
        assert_eq!(selected(&draft, &policy, &image), Err(TIMEOUT));
        draft.checks.pop();
        policy.checks.push(policy.checks[0].clone());
        assert_eq!(selected(&draft, &policy, &image), Err("INVALID_INPUT"));
        policy.checks.clear();
        assert_eq!(selected(&draft, &policy, &image), Err("INVALID_INPUT"));
    }
}
