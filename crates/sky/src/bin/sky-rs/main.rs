// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

//! Draft native launcher for Sky.
//!
//! `sky-rs` is the reviewable Rust replacement for `beta/sky.py`. It reuses the
//! existing `sky` library for contract sealing, the model loop, host checks,
//! and filesystem primitives. See `docs/sky-rs-port.md`.

#![forbid(unsafe_code)]

mod agent;
mod config;
mod contract;
mod engine;
mod guided;
mod provider;
mod receipt;
mod runner;
mod selection;
mod stubs;
mod util;
mod worker;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Default)]
pub struct Opts {
    pub values: BTreeMap<String, Vec<String>>,
    pub flags: BTreeSet<String>,
}

impl Opts {
    pub fn one(&self, name: &str) -> Option<&str> {
        self.values.get(name).and_then(|values| values.last()).map(String::as_str)
    }

    pub fn all(&self, name: &str) -> Vec<String> {
        self.values.get(name).cloned().unwrap_or_default()
    }

    pub fn flag(&self, name: &str) -> bool {
        self.flags.contains(name)
    }
}

const BOOL_OPTIONS: &[&str] = &[
    "apply", "chatgpt", "check-model", "native-sandbox", "new-account", "pull-image", "purge",
    "scoped", "standalone", "stdio", "yes", "allow-model-calls",
];
const VALUE_OPTIONS: &[&str] = &[
    "base", "base-url", "cancel-file", "check", "check-timeout", "create", "engine", "image",
    "key-env", "model", "parent-feedback-control", "pinned-check-inputs", "policy",
    "policy-sha256", "project", "provider", "python", "read", "reasoning-effort", "run",
    "scoped-input-manifest", "task", "task-file", "write", "check-input", "max-jobs", "max-parallel",
];

fn parse(raw: &[String]) -> Result<(String, Opts), String> {
    if raw.len() == 1 && raw[0] == "--version" {
        return Ok(("--version".into(), Opts::default()));
    }
    let command = raw
        .first()
        .ok_or("missing command; try sky-rs run --help")?
        .clone();
    if command.starts_with('-') {
        return Err(format!("unknown global option '{command}'"));
    }
    let mut opts = Opts::default();
    let mut index = 1;
    while index < raw.len() {
        let arg = &raw[index];
        if arg == "--version" {
            opts.flags.insert("version".into());
            index += 1;
            continue;
        }
        let Some(name) = arg.strip_prefix("--") else {
            return Err(format!("unexpected positional argument '{arg}'"));
        };
        let (name, inline) = match name.split_once('=') {
            Some((name, value)) => (name, Some(value.to_string())),
            None => (name, None),
        };
        if BOOL_OPTIONS.contains(&name) {
            if inline.is_some() {
                return Err(format!("--{name} does not take a value"));
            }
            opts.flags.insert(name.to_string());
        } else if VALUE_OPTIONS.contains(&name) {
            let value = match inline {
                Some(value) => value,
                None => {
                    index += 1;
                    raw.get(index)
                        .cloned()
                        .ok_or_else(|| format!("--{name} requires a value"))?
                }
            };
            opts.values.entry(name.to_string()).or_default().push(value);
        } else {
            return Err(format!("unknown option '--{name}'"));
        }
        index += 1;
    }
    Ok((command, opts))
}

fn base_path(opts: &Opts) -> Result<PathBuf, String> {
    let candidate = opts
        .one("base")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("SKY_BASE").map(PathBuf::from))
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent()?.parent().map(Path::to_path_buf))
        })
        .ok_or("cannot resolve installation base; pass --base")?;
    if candidate.exists() {
        std::fs::canonicalize(&candidate).map_err(|e| format!("--base does not resolve: {e}"))
    } else {
        let cwd = std::env::current_dir().map_err(|e| format!("cannot resolve cwd: {e}"))?;
        Ok(if candidate.is_absolute() { candidate } else { cwd.join(candidate) })
    }
}

fn unique_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{}-{}-{}", std::process::id(), nanos, COUNTER.fetch_add(1, Ordering::Relaxed))
}

fn print_json(value: &sky::json::JsonValue) {
    println!("{}", sky::json::stringify(value));
}

fn dispatch(command: &str, opts: &Opts) -> Result<i32, String> {
    if command == "__model-worker" {
        return Ok(worker::run(opts));
    }
    if command == "serve" {
        let policy = opts
            .one("policy")
            .ok_or("serve requires --policy <path> --policy-sha256 <sha>")?;
        let sha = opts
            .one("policy-sha256")
            .ok_or("serve requires --policy <path> --policy-sha256 <sha>")?;
        if opts.flag("standalone") {
            let binary = std::env::current_exe().map_err(|e| e.to_string())?;
            return Ok(sky::mcp_server::serve_standalone(Path::new(policy), sha, binary));
        }
        return Ok(sky::mcp_server::serve(Path::new(policy), sha));
    }
    if command == "benchmark" {
        return stubs::not_ported(command, "The live Codex comparison remains in beta/benchmark.py.").map(|_| 0);
    }
    if matches!(command, "chatgpt-login" | "chatgpt-logout") {
        return stubs::not_ported(
            command,
            "A Rust ChatGPT OAuth/SSE bridge is out of scope for this draft; use a local gateway.",
        )
        .map(|_| 0);
    }
    if command == "uninstall" {
        return stubs::not_ported(
            "uninstall",
            "Removal is intentionally not automated by this draft; keep using the Python launcher.",
        )
        .map(|_| 0);
    }

    let base = base_path(opts)?;
    match command {
        "onboard" => {
            print_json(&guided::onboard(&base, opts)?);
            Ok(0)
        }
        "connect" => {
            print_json(&guided::connect(&base, opts)?);
            Ok(0)
        }
        "demo" => {
            let report = guided::demo(&base, opts)?;
            print_json(&report);
            Ok(if report.get("ok").and_then(sky::json::JsonValue::as_bool) == Some(true) { 0 } else { 1 })
        }
        "agent-remove" => {
            print_json(&agent::remove(&base, opts)?);
            Ok(0)
        }
        "agent-init" => {
            print_json(&agent::init(&base, opts)?);
            Ok(0)
        }
        "agent-doctor" => {
            print_json(&agent::doctor(opts)?);
            Ok(0)
        }
        "setup" => {
            print_json(&config::setup(&base, opts)?);
            Ok(0)
        }
        "doctor" => {
            let (value, code) = config::doctor(&base, opts)?;
            print_json(&value);
            Ok(code)
        }
        "run" => {
            let (_, code) = runner::run(&base, opts)?;
            Ok(code)
        }
        other => Err(format!("unknown command '{other}'")),
    }
}

fn real_main() -> i32 {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let (command, opts) = match parse(&raw) {
        Ok(value) => value,
        Err(error) => {
            print_json(&util::obj(vec![
                ("ok", sky::json::JsonValue::Bool(false)),
                ("error", util::s(error)),
                ("next_step", util::s("Run sky-rs --version or see docs/sky-rs-port.md.")),
            ]));
            return 2;
        }
    };
    if command == "--version" || opts.flag("version") {
        print_json(&util::obj(vec![
            ("ok", sky::json::JsonValue::Bool(true)),
            ("version", util::s(VERSION)),
            ("name", util::s("sky-rs")),
        ]));
        return 0;
    }
    match dispatch(&command, &opts) {
        Ok(code) => code,
        Err(error) => {
            let next = if matches!(command.as_str(), "setup" | "doctor") {
                "Resolve the reported failure and rerun the same setup step."
            } else if command == "run" {
                "Run doctor; include run RESULT.json/stderr.log in a private bug report. Never attach keys."
            } else {
                "See docs/sky-rs-port.md for the ported/stubbed command list."
            };
            print_json(&util::obj(vec![
                ("ok", sky::json::JsonValue::Bool(false)),
                ("error", util::s(error)),
                ("next_step", util::s(next)),
            ]));
            2
        }
    }
}

fn main() {
    std::process::exit(real_main());
}
