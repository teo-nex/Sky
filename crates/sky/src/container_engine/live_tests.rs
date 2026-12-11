// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use super::*;
use std::sync::atomic::AtomicBool;

fn docker_image_id() -> Option<String> {
    let socket = std::path::Path::new("/var/run/docker.sock");
    if !socket.exists() || !std::path::Path::new("/usr/bin/docker").is_file() {
        return None;
    }
    let out = std::process::Command::new("/usr/bin/docker")
        .args([
            "image",
            "inspect",
            "debian:bookworm-slim",
            "--format",
            "{{.Id}}",
        ])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let id = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if id.strip_prefix("sha256:").is_some_and(hash) {
        Some(id)
    } else {
        None
    }
}

struct Root(PathBuf);
impl Drop for Root {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn fixture(id: &str) -> Option<(Root, CommandPaths, PathBuf)> {
    let root = std::env::temp_dir().join(format!(
        "sky-oci-test-{}-{}",
        std::process::id(),
        CLI_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    if std::fs::create_dir(&root).is_err() {
        return None;
    }
    let root = Root(root);
    let workspace = root.0.join("workspace");
    let scratch = root.0.join("scratch");
    std::fs::create_dir(&workspace).ok()?;
    std::fs::create_dir(&scratch).ok()?;
    std::fs::write(workspace.join("input"), b"sky").ok()?;
    let profile = root.0.join("engine.json");
    let doc = format!(
        "{{\"engine\":\"docker\",\"binary\":\"/usr/bin/docker\",\"endpoint\":\"unix:///var/run/docker.sock\",\"image\":\"{id}\",\"image_id\":\"{id}\"}}"
    );
    std::fs::write(&profile, doc).ok()?;
    Some((
        root,
        CommandPaths {
            workspace,
            scratch,
            extra_read: Vec::new(),
        },
        profile,
    ))
}

fn row(argv: &[&str], timeout: u64) -> PolicyRow {
    PolicyRow {
        id: "live".into(),
        argv: argv.iter().map(|s| (*s).to_string()).collect(),
        cwd: ".".into(),
        timeout,
    }
}

#[test]
#[ignore = "requires a local docker daemon with debian:bookworm-slim"]
fn live_docker_end_to_end() {
    let id = docker_image_id().expect("requires local Docker, its socket and debian:bookworm-slim");
    let cancel = AtomicBool::new(false);

    // Ordinary completion: exit code, probe-stripped exact output.
    let (_root, paths, profile) = fixture(&id).expect("could not create Docker test fixture");
    let receipt = execute_profile(
        &row(&["cat", "input"], 30),
        &paths,
        &cancel,
        Deadline::Unlimited,
        &profile,
    )
    .expect("basic check runs");
    assert_eq!(receipt.exit_code, Some(0));
    assert_eq!(receipt.stdout, "sky");
    assert!(!receipt.timed_out);
    assert!(!receipt.output_truncated);

    // Natural exit 124 well before the deadline is not a timeout.
    let receipt = execute_profile(
        &row(&["sh", "-c", "echo out; echo err >&2; exit 124"], 30),
        &paths,
        &cancel,
        Deadline::Unlimited,
        &profile,
    )
    .expect("exit-124 check runs");
    assert_eq!(receipt.exit_code, Some(124));
    assert!(
        !receipt.timed_out,
        "natural exit 124 must not report timed_out"
    );
    assert_eq!(receipt.stdout, "out\n");
    assert_eq!(receipt.stderr, "err\n");

    // A command exceeding its budget reports timed_out with partial output.
    let receipt = execute_profile(
        &row(&["sh", "-c", "echo partial; sleep 30"], 4),
        &paths,
        &cancel,
        Deadline::Unlimited,
        &profile,
    )
    .expect("timeout check runs");
    assert!(receipt.timed_out, "budget expiry must report timed_out");
    assert_eq!(receipt.exit_code, None);
    assert_eq!(receipt.stdout, "partial\n");

    // Failing checks propagate their exit code without timeout confusion.
    let receipt = execute_profile(
        &row(&["sh", "-c", "exit 3"], 30),
        &paths,
        &cancel,
        Deadline::Unlimited,
        &profile,
    )
    .expect("failing check runs");
    assert_eq!(receipt.exit_code, Some(3));
    assert!(!receipt.timed_out);

    // No owned containers may survive any of the runs.
    let left = std::process::Command::new("/usr/bin/docker")
        .args(["ps", "-aq", "--filter", "label=sky.owner"])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .output();
    if let Ok(out) = left {
        assert!(
            out.stdout.iter().all(|b| b.is_ascii_whitespace()),
            "owned containers leaked: {}",
            String::from_utf8_lossy(&out.stdout)
        );
    }
}
