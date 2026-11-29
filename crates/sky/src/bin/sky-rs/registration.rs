//! Safe, idempotent registration of a stdio MCP server in a Codex profile.
use super::{Opts, config, util};
use sky::json::JsonValue;
use sky::native_fs::Root;
use std::path::{Path, PathBuf};

pub struct Registration {
    pub command: String,
    pub args: Vec<String>,
    pub env_vars: Vec<String>,
    pub startup_timeout_sec: i64,
    pub tool_timeout_sec: i64,
    pub enabled_tools: Option<Vec<String>>,
}

impl Registration {
    pub fn json(&self) -> JsonValue {
        let mut out = util::obj(vec![
            ("command", util::s(&self.command)),
            ("args", util::strings(&self.args)),
            ("env_vars", util::strings(&self.env_vars)),
            ("startup_timeout_sec", util::n(self.startup_timeout_sec as u64)),
            ("tool_timeout_sec", util::n(self.tool_timeout_sec as u64)),
        ]);
        if let Some(tools) = &self.enabled_tools {
            util::set_field(&mut out, "enabled_tools", util::strings(tools));
        }
        out
    }
}

/// Per-project fixed-policy registration, mirroring Python beta/agent.py
/// mcp_entry(): the parent client launches a server pinned to exactly one
/// project's policy, not the multi-project session server.
pub fn policy_entry(base: &Path, policy_path: &str, policy_sha256: &str) -> Result<Registration, String> {
    let cfg = config::load(base)?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let command = exe.to_str().ok_or("Executable path is not UTF-8")?.to_string();
    Ok(Registration {
        command,
        args: vec![
            "serve".into(),
            "--standalone".into(),
            "--policy".into(),
            policy_path.into(),
            "--policy-sha256".into(),
            policy_sha256.into(),
        ],
        env_vars: if cfg.chatgpt { Vec::new() } else { vec![cfg.api_key_env] },
        startup_timeout_sec: 20,
        tool_timeout_sec: 720,
        enabled_tools: None,
    })
}

pub fn entry(base: &Path) -> Result<Registration, String> {
    let cfg = config::load(base)?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let command = exe.to_str().ok_or("Executable path is not UTF-8")?.to_string();
    let base = base.to_str().ok_or("Installation path is not UTF-8")?;
    Ok(Registration {
        command,
        args: vec![
            "serve".into(),
            "--session-projects".into(),
            "--base".into(),
            base.into(),
        ],
        env_vars: if cfg.chatgpt { Vec::new() } else { vec![cfg.api_key_env] },
        startup_timeout_sec: 20,
        tool_timeout_sec: 720,
        enabled_tools: None,
    })
}

pub fn block(entry: &Registration) -> Result<String, String> {
    let mut fields = vec![
        ("command", super::toml_mini::Scalar::Text(&entry.command)),
        ("args", super::toml_mini::Scalar::List(&entry.args)),
        ("env_vars", super::toml_mini::Scalar::List(&entry.env_vars)),
        (
            "startup_timeout_sec",
            super::toml_mini::Scalar::Integer(entry.startup_timeout_sec),
        ),
        (
            "tool_timeout_sec",
            super::toml_mini::Scalar::Integer(entry.tool_timeout_sec),
        ),
    ];
    if let Some(tools) = &entry.enabled_tools {
        fields.push(("enabled_tools", super::toml_mini::Scalar::List(tools)));
    }
    super::toml_mini::render_table(&fields)
}

pub fn append(original: &[u8], addition: &str) -> Result<Vec<u8>, String> {
    let prior = std::str::from_utf8(original).map_err(|_| "Client configuration is not UTF-8")?;
    let text = format!("{prior}\n\n{addition}");
    super::toml_mini::audit(&text)
        .map_err(|_| "Codex configuration conflicts with Sky; merge manually")?;
    Ok(text.into_bytes())
}

pub fn configure(base: &Path, opts: &Opts) -> Result<JsonValue, String> {
    let base = base.canonicalize().map_err(|e| e.to_string())?;
    let entry = entry(&base)?;
    let addition = block(&entry)?;
    let mut result = util::obj(vec![
        ("mcp", entry.json()),
        ("codex_toml", util::s(&addition)),
        ("client_loaded", util::s("unverified")),
        (
            "prompt",
            util::s("Use sky_delegate with the current absolute project path, exact files, and acceptance checks. Review the verified candidate before applying."),
        ),
    ]);
    if opts.flag("codex") {
        let home = std::env::var_os("CODEX_HOME")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
                    .map(|s| PathBuf::from(s).join(".codex"))
            })
            .ok_or("Missing Codex home")?;
        if !home.is_absolute() {
            return Err("Codex home must be absolute".into());
        }
        util::ensure_dir(&home, 0o700)?;
        let root = Root::open(&home)?;
        let old = root.read("config.toml", 1_048_576)?;
        let content = old.as_ref().map(|s| s.bytes.as_slice()).unwrap_or(&[]);
        let text = std::str::from_utf8(content).map_err(|_| "Invalid Codex configuration")?;
        super::toml_mini::audit(text).map_err(|_| "Invalid Codex TOML")?;
        let current = super::toml_mini::parse_table(text, "mcp_servers.sky")
            .map_err(|_| "Existing Sky registration differs; merge manually")?;
        let wanted = super::toml_mini::parse_table(&addition, "mcp_servers.sky")
            .map_err(|_| "Invalid MCP block")?
            .ok_or("Invalid MCP block")?;
        match current {
            None => {
                let bytes = append(content, &addition)?;
                if let Some(old) = old {
                    root.replace("config.toml", &old.sha256, &bytes)?;
                } else {
                    root.create("config.toml", &bytes, 0o600)?;
                }
            }
            Some(rows) if rows == wanted => {}
            Some(_) => return Err("Existing Sky registration differs; merge manually".into()),
        }
        util::set_field(
            &mut result,
            "configured_path",
            util::s(home.join("config.toml").display().to_string()),
        );
    }
    Ok(result)
}
