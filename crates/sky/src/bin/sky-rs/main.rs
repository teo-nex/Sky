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
mod benchmark;
mod bootstrap;
mod config;
mod contract;
mod engine;
mod guided;
mod image;
mod install;
mod oauth;
mod oauth_store;
mod project_config;
mod provider;
mod receipt;
mod registration;
mod relay;
mod responses;
mod runner;
mod selection;
mod session_mcp;
mod util;
mod work;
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
        self.values
            .get(name)
            .and_then(|values| values.last())
            .map(String::as_str)
    }

    pub fn all(&self, name: &str) -> Vec<String> {
        self.values.get(name).cloned().unwrap_or_default()
    }

    pub fn flag(&self, name: &str) -> bool {
        self.flags.contains(name)
    }
}

const BOOL_OPTIONS: &[&str] = &[
    "apply",
    "chatgpt",
    "check-model",
    "native-sandbox",
    "new-account",
    "pull-image",
    "purge",
    "scoped",
    "standalone",
    "stdio",
    "yes",
    "allow-model-calls",
    "follow",
    "prepare",
    "task-stdin",
    "exclude-media",
    "parent-feedback",
    "codex",
    "codex-handoff-only",
    "session-projects",
    "project-local",
    "install-engine",
    "allow-unlocked",
    "legacy-peer-deps",
];
const VALUE_OPTIONS: &[&str] = &[
    "base",
    "base-url",
    "cancel-file",
    "check",
    "check-timeout",
    "create",
    "engine",
    "engine-endpoint",
    "image",
    "key-env",
    "model",
    "parent-feedback-control",
    "pinned-check-inputs",
    "policy",
    "workspace",
    "prefix",
    "include-build-file",
    "against",
    "codex-home",
    "codex-bin",
    "output",
    "tag",
    "sha256",
    "policy-sha256",
    "project",
    "provider",
    "python",
    "read",
    "reasoning-effort",
    "run",
    "scoped-input-manifest",
    "task",
    "task-file",
    "write",
    "check-input",
    "max-jobs",
    "max-parallel",
    "model-turn-seconds",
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
            if command == "watch" && opts.one("run").is_none() {
                opts.values.insert("run".into(), vec![arg.clone()]);
                index += 1;
                continue;
            }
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
        Ok(if candidate.is_absolute() {
            candidate
        } else {
            cwd.join(candidate)
        })
    }
}

fn unique_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!(
        "{}-{}-{}",
        std::process::id(),
        nanos,
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

fn print_json(value: &sky::json::JsonValue) {
    println!("{}", sky::json::stringify(value));
}

fn dispatch(command: &str, opts: &Opts) -> Result<i32, String> {
    if command == "prepare-engine" {
        return bootstrap::run(opts);
    }
    if command == "__model-worker" {
        return Ok(worker::run(opts));
    }
    if command == "serve" {
        if opts.flag("session-projects") {
            if opts.one("policy").is_some() || opts.one("policy-sha256").is_some() {
                return Err("Choose fixed policy or session projects".into());
            }
            return session_mcp::serve(&base_path(opts)?);
        }
        let policy = opts
            .one("policy")
            .ok_or("serve requires --policy <path> --policy-sha256 <sha>")?;
        let sha = opts
            .one("policy-sha256")
            .ok_or("serve requires --policy <path> --policy-sha256 <sha>")?;
        let binary = std::env::current_exe().map_err(|e| e.to_string())?;
        return Ok(sky::mcp_server::serve_standalone(
            Path::new(policy),
            sha,
            binary,
        ));
    }
    if command == "install" {
        print_json(&install::install(
            Path::new(
                opts.one("prefix")
                    .ok_or("Supply --prefix /new/installation")?,
            ),
            opts.one("sha256"),
        )?);
        return Ok(0);
    }

    let base = base_path(opts)?;
    match command {
        "verify" => {
            print_json(&install::verify(&base)?);
            Ok(0)
        }
        "prepare-image" => image::prepare(&base, opts),
        "benchmark" => benchmark::run(&base, opts),
        "agent-config" => {
            println!("{}", registration::configure(&base, opts)?);
            Ok(0)
        }
        "uninstall" => {
            print_json(&install::uninstall(&base, opts)?);
            Ok(0)
        }
        "work" => work::run(&base, opts),
        "watch" => {
            let runs = base.join("runs");
            let target = match opts.one("run") {
                Some(id)
                    if id.starts_with("run-")
                        && id.bytes().all(|b| b == b'-' || b.is_ascii_alphanumeric()) =>
                {
                    runs.join(id)
                }
                Some(_) => return Err("Invalid run ID".into()),
                None => std::fs::read_dir(&runs)
                    .map_err(|e| e.to_string())?
                    .filter_map(Result::ok)
                    .filter(|e| {
                        e.file_name().to_string_lossy().starts_with("run-")
                            && e.file_type().is_ok_and(|t| t.is_dir())
                    })
                    .max_by_key(|e| e.metadata().and_then(|m| m.modified()).ok())
                    .ok_or("No recorded runs")?
                    .path(),
            };
            if !target.is_dir() {
                return Err("Run does not exist".into());
            }
            Ok(sky::live_log::run_watch(&target, !opts.flag("follow")))
        }
        "chatgpt-models" => {
            let models = oauth::runtime()?.block_on(oauth::models(&base))?;
            print_json(&util::obj(vec![("models", util::strings(&models))]));
            Ok(0)
        }
        "chatgpt-login" => {
            oauth::runtime()?.block_on(oauth::login(&base, opts.flag("new-account")))?;
            print_json(&util::obj(vec![("ok", sky::json::JsonValue::Bool(true))]));
            Ok(0)
        }
        "chatgpt-logout" => {
            let confirmed = oauth::runtime()?.block_on(oauth::logout(&base))?;
            print_json(&util::obj(vec![
                ("ok", sky::json::JsonValue::Bool(true)),
                (
                    "remote_revocation_confirmed",
                    sky::json::JsonValue::Bool(confirmed),
                ),
            ]));
            Ok(0)
        }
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
            Ok(
                if report.get("ok").and_then(sky::json::JsonValue::as_bool) == Some(true) {
                    0
                } else {
                    1
                },
            )
        }
        "agent-remove" => {
            if let Some(project) = opts.one("project") {
                print_json(&project_config::inspect(&base, project, true)?);
                return Ok(0);
            }
            print_json(&agent::remove(&base, opts)?);
            Ok(0)
        }
        "agent-init" => {
            let reg = agent::init(&base, opts)?;
            if opts.flag("codex") || opts.flag("project-local") {
                project_config::attach(&base, opts, &reg)?;
            }
            print_json(&reg);
            Ok(0)
        }
        "agent-doctor" => {
            if let Some(project) = opts.one("project") {
                print_json(&project_config::inspect(&base, project, false)?);
                return Ok(0);
            }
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
                (
                    "next_step",
                    util::s("Run sky-rs --version or see docs/sky-rs-port.md."),
                ),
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
                "See docs/sky-rs-port.md for command usage."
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
