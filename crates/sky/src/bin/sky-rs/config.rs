// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

//! `setup` and `doctor` for the draft launcher.
//!
//! Local gateways use the core protocol directly. For HTTPS providers the
//! launcher creates a temporary worker route and retains the upstream key.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use sky::json::JsonValue;

use super::engine;
use super::provider::{self, Bridge};
use super::util::{self, n, obj, opt_s, s};
use super::{Opts, VERSION};

#[derive(Debug, Clone)]
pub struct ConfigFile {
    pub chatgpt: bool,
    turn_seconds: u64,
    pub base_url: String,
    pub model: String,
    pub api_key_env: String,
    pub max_output_tokens: u64,
    pub reasoning_effort: String,
}

impl ConfigFile {
    fn validate(&self) -> Result<(), String> {
        let mut worker = self.clone();
        if self.base_url.starts_with("https://") {
            provider::endpoint(&self.base_url)?;
            worker.base_url = "http://127.0.0.1:1/v1".into();
        }
        sky::model_client::Config::parse(&worker.text()).map(|_| ())
    }

    pub fn worker_route(&self, base: &Path) -> Result<(Self, Option<Bridge>), String> {
        let bridge = if self.chatgpt {
            Bridge::chatgpt(base.to_owned(), &self.model, self.turn_seconds)?
        } else {
            Bridge::start(&self.base_url, &self.model, &self.api_key_env)?
        };
        let mut worker = self.clone();
        worker.chatgpt = false;
        worker.base_url = bridge.url.clone();
        worker.api_key_env = "SKY_WORKER_ROUTE_TOKEN".into();
        Ok((worker, Some(bridge)))
    }

    pub fn to_json_value(&self) -> JsonValue {
        obj(vec![
            ("base_url", s(self.base_url.clone())),
            ("model", s(self.model.clone())),
            ("api_key_env", s(self.api_key_env.clone())),
            ("max_output_tokens", n(self.max_output_tokens)),
            ("reasoning_effort", s(self.reasoning_effort.clone())),
            (
                "economy",
                obj(vec![
                    ("selective_inputs", JsonValue::Bool(true)),
                    ("prefill_sources", JsonValue::Bool(false)),
                    ("prefill_references", JsonValue::Bool(false)),
                ]),
            ),
        ])
    }

    pub fn text(&self) -> String {
        sky::json::stringify(&self.to_json_value())
    }
}

pub fn load(base: &Path) -> Result<ConfigFile, String> {
    let path = base.join("config.json");
    let text =
        util::read_text(&path, 1_048_576).map_err(|e| format!("Sky setup is incomplete: {e}"))?;
    parse_text(&text)
}

pub fn parse_text(text: &str) -> Result<ConfigFile, String> {
    let raw = util::parse_json(text)?;
    let installed_url = util::require_str(&raw, "base_url")?;
    let base_url = match (raw.get("provider"), raw.get("upstream_url")) {
        (None, None) => installed_url,
        (Some(kind), None) if kind.as_str() == Some("chatgpt") => "http://127.0.0.1:1/v1".into(),
        (Some(kind), Some(url)) if matches!(kind.as_str(), Some("custom" | "opencode-go")) => {
            let url = url.as_str().ok_or("Invalid upstream URL")?;
            provider::endpoint(url)?;
            url.to_owned()
        }
        _ => return Err("Unsupported provider configuration".into()),
    };
    if raw.get("provider").is_none() && !base_url.starts_with("https://") {
        sky::model_client::Config::parse(text)?;
    }
    // The core config parser is the single validator for routes, key names,
    // model names, token limits and reasoning effort.
    let config = ConfigFile {
        chatgpt: raw.get("provider").and_then(JsonValue::as_str) == Some("chatgpt"),
        turn_seconds: turn_budget(
            raw.get("model_turn_seconds")
                .map(|v| v.as_u64().unwrap_or(0)),
        )?,
        base_url,
        model: util::require_str(&raw, "model")?,
        api_key_env: util::require_str(&raw, "api_key_env")?,
        max_output_tokens: raw
            .get("max_output_tokens")
            .and_then(JsonValue::as_u64)
            .ok_or("missing max_output_tokens")?,
        reasoning_effort: raw
            .get("reasoning_effort")
            .and_then(JsonValue::as_str)
            .unwrap_or("high")
            .to_string(),
    };
    config.validate()?;
    Ok(config)
}

fn turn_budget(seconds: Option<u64>) -> Result<u64, String> {
    let seconds = seconds.unwrap_or(300);
    if !(30..=900).contains(&seconds) {
        return Err("--model-turn-seconds must be in 30..900".into());
    }
    Ok(seconds)
}

fn create_config(opts: &Opts) -> Result<ConfigFile, String> {
    if opts.flag("chatgpt")
        && ["provider", "base-url", "key-env"]
            .iter()
            .any(|k| opts.one(k).is_some())
    {
        return Err("ChatGPT uses its own fixed issuer and route".into());
    }
    let preset = match opts.one("provider") {
        Some("opencode-go") => true,
        None | Some("custom") => false,
        Some(other) => return Err(format!("Unknown provider: {other}")),
    };
    let base_url = opts
        .one("base-url")
        .unwrap_or(if preset {
            "https://opencode.ai/zen/go/v1"
        } else {
            "http://127.0.0.1:20128/v1"
        })
        .to_string();
    if opts.one("provider").is_some() {
        provider::endpoint(&base_url)?;
        if preset && base_url.trim_end_matches('/') != "https://opencode.ai/zen/go/v1" {
            return Err(
                "Use --provider custom and an explicit --key-env for a different endpoint".into(),
            );
        }
    }
    let model = opts
        .one("model")
        .or(preset.then_some("deepseek-v4.1-flash"))
        .or(opts.flag("chatgpt").then_some("gpt-6.2-sol"))
        .ok_or("Use setup --model to select a provider model.")?
        .to_string();
    let api_key_env = opts
        .one("key-env")
        .unwrap_or(if preset {
            "OPENCODE_API_KEY"
        } else {
            "SKY_API_KEY"
        })
        .to_string();
    let reasoning_effort = opts.one("reasoning-effort").unwrap_or("high").to_string();
    let config = ConfigFile {
        chatgpt: opts.flag("chatgpt"),
        turn_seconds: turn_budget(
            opts.one("model-turn-seconds")
                .map(|s| s.parse().unwrap_or(0)),
        )?,
        base_url,
        model,
        api_key_env,
        max_output_tokens: 12000,
        reasoning_effort,
    };
    config
        .validate()
        .map_err(|e| format!("Invalid setup configuration: {e}"))?;
    Ok(config)
}

pub fn setup(base: &Path, opts: &Opts) -> Result<JsonValue, String> {
    let requested = opts.one("engine");
    let container = requested.filter(|s| matches!(*s, "podman" | "docker"));
    if requested
        .is_some_and(|s| !matches!(s, "podman" | "docker" | "native" | "native_macos" | "host"))
    {
        return Err("Unknown setup engine".into());
    }
    if container.is_some() && opts.flag("native-sandbox") {
        return Err("Choose one execution engine".into());
    }
    if container.is_none()
        && (opts.flag("pull-image")
            || opts.one("image").is_some()
            || opts.one("engine-endpoint").is_some())
    {
        return Err("Specify --engine docker or podman for an OCI installation".into());
    }
    let native = opts.flag("native-sandbox")
        || matches!(requested, Some("native" | "native_macos"))
        || requested.is_none() && cfg!(target_os = "macos");
    if native && !cfg!(target_os = "macos") {
        return Err("--native-sandbox is supported on macOS only.".into());
    }
    let mut config = create_config(opts)?;
    let config_path = base.join("config.json");
    if config_path.exists() {
        return Err(
            "Already configured; use a fresh installation to change the beta configuration.".into(),
        );
    }
    util::ensure_dir(base, 0o700)?;
    util::ensure_dir(&base.join("runtime"), 0o700)?;

    let engine_name = container.unwrap_or(if native { "native_macos" } else { "host" });
    let engine_doc = if let Some(kind) = container {
        let binary = engine::find_executable(if cfg!(windows) {
            if kind == "docker" {
                "docker.exe"
            } else {
                "podman.exe"
            }
        } else {
            kind
        })
        .ok_or("Container CLI not installed")?
        .canonicalize()
        .map_err(|e| e.to_string())?;
        let endpoint = opts
            .one("engine-endpoint")
            .or_else(|| {
                if kind == "docker" && cfg!(windows) {
                    Some("npipe:////./pipe/dockerDesktopLinuxEngine")
                } else if kind == "docker" && cfg!(target_os = "linux") {
                    Some("unix:///var/run/docker.sock")
                } else {
                    None
                }
            })
            .ok_or("Specify --engine-endpoint unix:///absolute/path/to/local/socket")?;
        let profile = sky::container_engine::provision(
            kind,
            &binary,
            endpoint,
            opts.one("image")
                .ok_or("Container setup requires --image repository@sha256:digest")?,
            opts.flag("pull-image"),
        )?;
        util::parse_json(&profile.to_string())?
    } else {
        obj(vec![
            ("engine", s(engine_name)),
            ("sandbox", s(if native { "seatbelt" } else { "none" })),
            ("container_profile", JsonValue::Null),
            ("container_required", JsonValue::Bool(false)),
            ("docker_required", JsonValue::Bool(false)),
        ])
    };
    if config.chatgpt {
        let authenticated =
            crate::oauth_store::Session::open(base)?.load()?["refresh_token"].is_string();
        let runtime = super::oauth::runtime()?;
        if !authenticated {
            runtime.block_on(super::oauth::login(base, false))?;
        }
        config.model = super::oauth::select_model(
            &runtime.block_on(super::oauth::models(base))?,
            opts.one("model"),
        )?;
        config.validate()?;
    }
    util::save_json(&base.join("runtime/engine.json"), &engine_doc)?;
    let mut stored = config.to_json_value();
    if config.chatgpt {
        util::set_field(&mut stored, "provider", s("chatgpt"));
        util::set_field(&mut stored, "model_turn_seconds", n(config.turn_seconds));
    }
    util::save_json(&config_path, &stored)?;

    let python = opts
        .one("python")
        .map(PathBuf::from)
        .or_else(|| engine::find_executable("python3"));
    if let Some(python) = python {
        let text = format!("{}\n", python.display());
        util::write_new(&base.join("runtime/python.path"), text.as_bytes(), 0o600)?;
    }

    Ok(obj(vec![
        ("ok", JsonValue::Bool(true)),
        ("version", s(VERSION)),
        ("configured", JsonValue::Bool(true)),
        ("model", s(config.model)),
        ("model_route", s("not_checked")),
        ("engine", s(engine_name)),
        ("container_profile", opt_s(container)),
        (
            "docker_required",
            JsonValue::Bool(container == Some("docker")),
        ),
        ("credentials_saved", JsonValue::Bool(false)),
    ]))
}

fn disk_free_bytes(base: &Path) -> Option<u64> {
    fs2::available_space(base).ok()
}

fn probe_model(base: &Path, config: &ConfigFile) -> Result<(), String> {
    if config.chatgpt {
        return super::oauth::runtime()?.block_on(super::oauth::check_model(base, &config.model));
    }
    let (worker, bridge) = config.worker_route(base)?;
    let cfg = sky::model_client::Config::parse(&worker.text())?;
    let client = match &bridge {
        Some(b) => sky::model_client::Client::with_credential(cfg, b.token.clone())?,
        None => sky::model_client::Client::open(cfg)?,
    };
    let messages = util::parse_json(r#"[{"role":"user","content":"Reply with OK."}]"#)?;
    let tools = util::parse_json("[]")?;
    let cancel = AtomicBool::new(false);
    client
        .complete(
            &messages,
            &tools,
            sky::model_client::Deadline::after_secs(45)
                .ok_or("cannot compute model probe deadline")?,
            &cancel,
        )
        .map(|_| ())
}

fn check_isolation(base: &Path, engine: &str) -> Result<(), String> {
    if engine == "host" {
        return Ok(());
    }
    let probe = tempfile::tempdir_in(base).map_err(|_| "Cannot create doctor workspace")?;
    let root = probe.path().canonicalize().map_err(|e| e.to_string())?;
    let workspace = root.join("workspace");
    let scratch = root.join("scratch");
    util::ensure_dir(&workspace, 0o700)?;
    util::ensure_dir(&scratch, 0o700)?;
    util::write_new(&workspace.join("input"), b"sky", 0o600)?;
    match engine {
        #[cfg(target_os = "macos")]
        "native_macos" => sky::command::probe_macos_sandbox(&root)?,
        "docker" | "podman" => {
            let row = sky::sealed::PolicyRow {
                id: "doctor".into(),
                argv: vec!["cat".into(), "input".into()],
                cwd: ".".into(),
                timeout: 30,
            };
            let paths = sky::command::CommandPaths {
                workspace: workspace.clone(),
                scratch,
                extra_read: Vec::new(),
            };
            let result = sky::container_engine::execute_profile(
                &row,
                &paths,
                &AtomicBool::new(false),
                sky::model_client::Deadline::Unlimited,
                &base.join("runtime/engine.json"),
            )?;
            if result.exit_code != Some(0)
                || result.stdout != "sky"
                || result.output_truncated
                || result.timed_out
            {
                return Err("Container did not return the expected probe file".into());
            }
        }
        _ => return Err("Missing or unsupported check engine".into()),
    }
    if std::fs::read(workspace.join("input")).map_err(|_| "Probe input disappeared")? != b"sky" {
        return Err("Probe changed its sealed input".into());
    }
    Ok(())
}

pub fn doctor(base: &Path, opts: &Opts) -> Result<(JsonValue, i32), String> {
    let config = load(base)?;
    let availability = engine::detect();
    let installed = engine::installed(base);
    let key_available = if config.chatgpt {
        crate::oauth_store::Session::open(base)?.load()?["refresh_token"].is_string()
    } else {
        std::env::var_os(&config.api_key_env).is_some()
    };
    let free = disk_free_bytes(base);
    let mut out = obj(vec![
        ("ok", JsonValue::Bool(true)),
        ("version", s(VERSION)),
        ("native_core", s("sky-rs")),
        ("engine", opt_s(installed.as_deref())),
        ("native_sandbox", JsonValue::Bool(availability.native_macos)),
        (
            "container_required",
            JsonValue::Bool(matches!(installed.as_deref(), Some("docker" | "podman"))),
        ),
        (
            "docker_required",
            JsonValue::Bool(installed.as_deref() == Some("docker")),
        ),
        (
            "podman_available",
            JsonValue::Bool(availability.podman.is_some()),
        ),
        (
            "docker_available",
            JsonValue::Bool(availability.docker.is_some()),
        ),
        (
            "python3",
            opt_s(availability.python3.as_ref().and_then(|p| p.to_str())),
        ),
        ("model", s(config.model.clone())),
        ("key_available", JsonValue::Bool(key_available)),
        ("model_route", s("not_checked")),
        ("model_probe_attempts", n(0)),
        ("container_cleanup_verified", JsonValue::Null),
        (
            "run_disk_ready",
            JsonValue::Bool(free.map(|b| b >= 5 * 1024 * 1024 * 1024).unwrap_or(false)),
        ),
        (
            "run_disk_free_bytes",
            free.map(n).unwrap_or(JsonValue::Null),
        ),
        ("run_disk_min_bytes", n(5 * 1024 * 1024 * 1024)),
    ]);
    let mut ok = free.is_some_and(|bytes| bytes >= 5 * 1024 * 1024 * 1024);
    let selected = installed.as_deref().unwrap_or("");
    if let Err(error) = check_isolation(base, selected) {
        ok = false;
        util::set_field(&mut out, "engine_error", s(error));
    } else if matches!(selected, "podman" | "docker") {
        util::set_field(
            &mut out,
            "container_cleanup_verified",
            JsonValue::Bool(true),
        );
    }
    if opts.flag("check-model") || config.chatgpt {
        match probe_model(base, &config) {
            Ok(()) => util::set_field(
                &mut out,
                "model_route",
                s(if config.chatgpt {
                    "catalog_verified"
                } else {
                    "ok"
                }),
            ),
            Err(error) => {
                ok = false;
                util::set_field(&mut out, "model_route", s("failed"));
                util::set_field(&mut out, "model_error", s(error));
            }
        }
        util::set_field(
            &mut out,
            "model_probe_attempts",
            n(u64::from(!config.chatgpt)),
        );
    }
    util::set_field(&mut out, "ok", JsonValue::Bool(ok));

    let run = base
        .join("runs")
        .join(format!("doctor-{}", super::unique_id()));
    util::ensure_dir(&run, 0o700)?;
    util::save_json(&run.join("RESULT.json"), &out)?;
    Ok((out, if ok { 0 } else { 1 }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chatgpt_uses_fixed_route_without_gateway_key() {
        let mut opts = Opts::default();
        opts.flags.insert("chatgpt".into());
        assert!(create_config(&opts).unwrap().chatgpt);
    }

    #[test]
    fn accepts_remote_https_without_contacting_provider() {
        let mut opts = Opts::default();
        opts.values.insert("model".into(), vec!["m".into()]);
        opts.values
            .insert("base-url".into(), vec!["https://example.test/v1".into()]);
        assert_eq!(
            create_config(&opts).unwrap().base_url,
            "https://example.test/v1"
        );
    }
}
