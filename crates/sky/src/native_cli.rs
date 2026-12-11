// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

//! Native Rust CLI subcommands: `doctor --native`, `watch`, and `mcp serve`.

use std::path::Path;
#[cfg(target_os = "macos")]
use std::process::Command;
use std::time::Instant;

use crate::json::{JsonValue, stringify};

/// Native macOS Seatbelt self-test without Python, Docker, or Podman.
pub fn run_native_doctor() -> i32 {
    let started = Instant::now();
    #[cfg(target_os = "macos")]
    {
        let probe = Command::new("/usr/bin/sandbox-exec")
            .args([
                "-p",
                "(version 1)(deny default)(allow process-exec*)(allow file-read*)",
                "/bin/echo",
                "SKY_NATIVE_OK",
            ])
            .output();
        let elapsed_ms = started.elapsed().as_millis() as u64;
        match probe {
            Ok(out)
                if out.status.success()
                    && String::from_utf8_lossy(&out.stdout).contains("SKY_NATIVE_OK") =>
            {
                let doc = JsonValue::Object(vec![
                    ("ok".into(), JsonValue::Bool(true)),
                    (
                        "version".into(),
                        JsonValue::String(env!("CARGO_PKG_VERSION").into()),
                    ),
                    (
                        "backend".into(),
                        JsonValue::String("native_macos_sandbox".into()),
                    ),
                    ("network".into(), JsonValue::String("denied".into())),
                    ("docker_required".into(), JsonValue::Bool(false)),
                    ("python_required".into(), JsonValue::Bool(false)),
                    ("probe_ms".into(), JsonValue::Number(elapsed_ms.to_string())),
                ]);
                println!("{}", stringify(&doc));
                0
            }
            Ok(out) => {
                let doc = JsonValue::Object(vec![
                    ("ok".into(), JsonValue::Bool(false)),
                    (
                        "error".into(),
                        JsonValue::String(String::from_utf8_lossy(&out.stderr).trim().into()),
                    ),
                    ("probe_ms".into(), JsonValue::Number(elapsed_ms.to_string())),
                ]);
                println!("{}", stringify(&doc));
                1
            }
            Err(e) => {
                let doc = JsonValue::Object(vec![
                    ("ok".into(), JsonValue::Bool(false)),
                    (
                        "error".into(),
                        JsonValue::String(format!("sandbox-exec failed: {e}")),
                    ),
                ]);
                println!("{}", stringify(&doc));
                1
            }
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = started;
        let doc = JsonValue::Object(vec![
            ("ok".into(), JsonValue::Bool(false)),
            (
                "error".into(),
                JsonValue::String("native sandbox doctor is currently macOS-only".into()),
            ),
        ]);
        println!("{}", stringify(&doc));
        1
    }
}

pub fn dispatch_watch(args: &[String]) -> i32 {
    let mut once = false;
    let mut target: Option<&str> = None;
    for arg in args {
        if arg == "--once" {
            once = true;
        } else if target.is_none() {
            target = Some(arg.as_str());
        }
    }
    let Some(path) = target else {
        eprintln!("Usage: sky watch <run_dir|runs_dir|log_file> [--once]");
        return 2;
    };
    crate::live_log::run_watch(Path::new(path), once)
}

pub fn dispatch_mcp(args: &[String]) -> i32 {
    if args.first().map(String::as_str) != Some("serve") {
        eprintln!("Usage: sky mcp serve --policy <path> --policy-sha256 <sha>");
        return 2;
    }
    let mut policy: Option<&str> = None;
    let mut sha: Option<&str> = None;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--policy" if i + 1 < args.len() => {
                policy = Some(args[i + 1].as_str());
                i += 2;
            }
            "--policy-sha256" if i + 1 < args.len() => {
                sha = Some(args[i + 1].as_str());
                i += 2;
            }
            _ => i += 1,
        }
    }
    let (Some(p), Some(s)) = (policy, sha) else {
        eprintln!("Usage: sky mcp serve --policy <path> --policy-sha256 <sha>");
        return 2;
    };
    crate::mcp_server::serve(Path::new(p), s)
}
