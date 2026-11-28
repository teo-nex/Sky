// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

//! `setup` and `doctor` for the draft launcher.
//!
//! This draft configures only a local OpenAI-compatible gateway. ChatGPT OAuth,
//! remote HTTPS provider bridges, and container-image provisioning are called
//! out as not ported instead of being approximated.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use sky::json::JsonValue;

use super::engine;
use super::util::{self, n, obj, opt_s, s};
use super::{Opts, VERSION};

#[derive(Debug, Clone)]
pub struct ConfigFile {
    pub base_url: String,
    pub model: String,
    pub api_key_env: String,
    pub max_output_tokens: u64,
    pub reasoning_effort: String,
}

impl ConfigFile {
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
    let text = util::read_text(&path, 1_048_576)
        .map_err(|e| format!("Sky setup is incomplete: {e}"))?;
    parse_text(&text)
}

pub fn parse_text(text: &str) -> Result<ConfigFile, String> {
    let raw = util::parse_json(text)?;
    if raw.get("provider").is_some() || raw.get("upstream_url").is_some() {
        return Err(
            "This installation uses the remote/custom provider bridge, which is not ported yet. \
             Configure a local OpenAI-compatible gateway with sky-rs setup --base-url/--model."
                .into(),
        );
    }
    // The core config parser is the single validator for routes, key names,
    // model names, token limits and reasoning effort.
    sky::model_client::Config::parse(text).map_err(|e| format!("Invalid config.json: {e}"))?;
    Ok(ConfigFile {
        base_url: util::require_str(&raw, "base_url")?,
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
    })
}

fn create_config(opts: &Opts) -> Result<ConfigFile, String> {
    if opts.flag("chatgpt") {
        return Err(
            "The ChatGPT-plan provider is not ported yet. Use a local OpenAI-compatible gateway \
             with --base-url http://127.0.0.1:PORT/v1 and --model."
                .into(),
        );
    }
    if let Some(provider) = opts.one("provider") {
        return Err(format!(
            "The Rust launcher does not include the '{provider}' custom HTTPS bridge yet. \
             Use beta/sky.py for that provider, or configure a local OpenAI-compatible gateway here."
        ));
    }
    let base_url = opts
        .one("base-url")
        .unwrap_or("http://127.0.0.1:20128/v1")
        .to_string();
    if base_url.starts_with("https://") {
        return Err("Remote https:// providers are not ported yet; use a local 127.0.0.1 gateway.".into());
    }
    let model = opts
        .one("model")
        .ok_or("Use setup --model with a local OpenAI-compatible gateway.")?
        .to_string();
    let api_key_env = opts.one("key-env").unwrap_or("SKY_API_KEY").to_string();
    let reasoning_effort = opts.one("reasoning-effort").unwrap_or("high").to_string();
    let config = ConfigFile {
        base_url,
        model,
        api_key_env,
        max_output_tokens: 12000,
        reasoning_effort,
    };
    sky::model_client::Config::parse(&config.text())
        .map_err(|e| format!("Invalid setup configuration: {e}"))?;
    Ok(config)
}

pub fn setup(base: &Path, opts: &Opts) -> Result<JsonValue, String> {
    if opts.flag("pull-image") {
        return Err("Container image provisioning is not ported yet; this draft runs host/native checks.".into());
    }
    if opts.one("image").is_some() {
        return Err("Container image profiles are not ported yet; omit --image for host/native checks.".into());
    }
    let native = opts.flag("native-sandbox") || cfg!(target_os = "macos");
    if native && !cfg!(target_os = "macos") {
        return Err("--native-sandbox is supported on macOS only.".into());
    }
    let config = create_config(opts)?;
    let config_path = base.join("config.json");
    if config_path.exists() {
        return Err("Already configured; use a fresh installation to change the beta configuration.".into());
    }
    util::ensure_dir(base, 0o700)?;
    util::ensure_dir(&base.join("runtime"), 0o700)?;

    let engine_name = if native { "native_macos" } else { "host" };
    let engine_doc = obj(vec![
        ("engine", s(engine_name)),
        ("sandbox", s(if native { "seatbelt" } else { "none" })),
        ("container_profile", s("not_ported")),
        ("container_required", JsonValue::Bool(false)),
        ("docker_required", JsonValue::Bool(false)),
    ]);
    util::save_json(&base.join("runtime/engine.json"), &engine_doc)?;
    util::save_json(&config_path, &config.to_json_value())?;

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
        ("container_profile", s("not_ported")),
        ("docker_required", JsonValue::Bool(false)),
        ("credentials_saved", JsonValue::Bool(false)),
    ]))
}

fn disk_free_bytes(base: &Path) -> Option<u64> {
    let out = std::process::Command::new("df").arg("-Pk").arg(base).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8(out.stdout).ok()?;
    let line = text.lines().nth(1)?;
    let kb: u64 = line.split_whitespace().nth(3)?.parse().ok()?;
    kb.checked_mul(1024)
}

fn probe_model(config: &ConfigFile) -> Result<(), String> {
    let client = sky::model_client::Client::open(
        sky::model_client::Config::parse(&config.text())?,
    )?;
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

pub fn doctor(base: &Path, opts: &Opts) -> Result<(JsonValue, i32), String> {
    let config = load(base)?;
    let availability = engine::detect();
    let installed = engine::installed(base);
    let key_available = std::env::var_os(&config.api_key_env).is_some();
    let free = disk_free_bytes(base);
    let mut out = obj(vec![
        ("ok", JsonValue::Bool(true)),
        ("version", s(VERSION)),
        ("native_core", s("sky-rs")),
        ("engine", opt_s(installed.as_deref())),
        ("native_sandbox", JsonValue::Bool(availability.native_macos)),
        ("container_required", JsonValue::Bool(false)),
        ("docker_required", JsonValue::Bool(false)),
        ("podman_available", JsonValue::Bool(availability.podman.is_some())),
        ("docker_available", JsonValue::Bool(availability.docker.is_some())),
        ("python3", opt_s(availability.python3.as_ref().and_then(|p| p.to_str()))),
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
    let mut ok = true;
    if opts.flag("check-model") {
        match probe_model(&config) {
            Ok(()) => out = replace(&out, "model_route", s("ok")),
            Err(error) => {
                ok = false;
                out = replace(&out, "model_route", s("failed"));
                out = replace(&out, "model_error", s(error));
            }
        }
        out = replace(&out, "model_probe_attempts", n(1));
    }
    out = replace(&out, "ok", JsonValue::Bool(ok));

    let run = base.join("runs").join(format!("doctor-{}", super::unique_id()));
    util::ensure_dir(&run, 0o700)?;
    util::save_json(&run.join("RESULT.json"), &out)?;
    Ok((out, if ok { 0 } else { 1 }))
}

fn replace(value: &JsonValue, key: &str, replacement: JsonValue) -> JsonValue {
    match value {
        JsonValue::Object(fields) => JsonValue::Object(
            fields
                .iter()
                .map(|(k, v)| {
                    if k == key {
                        (k.clone(), replacement.clone())
                    } else {
                        (k.clone(), v.clone())
                    }
                })
                .collect(),
        ),
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_chatgpt_with_an_explicit_not_ported_error() {
        let mut opts = Opts::default();
        opts.flags.insert("chatgpt".into());
        let error = create_config(&opts).unwrap_err();
        assert!(error.contains("not ported yet"));
    }

    #[test]
    fn rejects_remote_https_bridge() {
        let mut opts = Opts::default();
        opts.values.insert("model".into(), vec!["m".into()]);
        opts.values
            .insert("base-url".into(), vec!["https://example.test/v1".into()]);
        assert!(create_config(&opts).unwrap_err().contains("not ported"));
    }
}
