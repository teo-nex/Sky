//! Safe, idempotent registration of a stdio MCP server in a Codex profile.
use super::{Opts, config, util};
use serde_json::{Value, json};
use sky::native_fs::Root;
use std::path::{Path, PathBuf};

pub fn entry(base: &Path) -> Result<Value, String> {
    let cfg = config::load(base)?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    Ok(
        json!({"command":exe,"args":["serve","--session-projects","--base",base],
        "env_vars":if cfg.chatgpt {Vec::new()} else {vec![cfg.api_key_env]},
        "startup_timeout_sec":20,"tool_timeout_sec":720}),
    )
}

pub fn block(entry: &Value) -> Result<String, String> {
    let mut t = toml::Table::new();
    for (k, v) in entry.as_object().ok_or("Invalid registration")? {
        let val = match v {
            Value::String(s) => toml::Value::String(s.clone()),
            Value::Number(n) => toml::Value::Integer(n.as_i64().ok_or("Invalid timeout")?),
            Value::Array(arr) => toml::Value::Array(
                arr.iter()
                    .map(|v| {
                        v.as_str()
                            .map(|s| toml::Value::String(s.into()))
                            .ok_or("Invalid registration argument")
                    })
                    .collect::<Result<_, _>>()?,
            ),
            _ => return Err("Invalid MCP registration".into()),
        };
        t.insert(k.clone(), val);
    }
    Ok(format!(
        "[mcp_servers.sky]\n{}",
        toml::to_string(&t).map_err(|_| "Invalid registration")?
    ))
}

pub fn append(original: &[u8], addition: &str) -> Result<Vec<u8>, String> {
    let prior = std::str::from_utf8(original).map_err(|_| "Client configuration is not UTF-8")?;
    let text = format!("{prior}\n\n{addition}");
    text.parse::<toml::Table>()
        .map_err(|_| "Codex configuration conflicts with Sky; merge manually")?;
    Ok(text.into_bytes())
}

pub fn configure(base: &Path, opts: &Opts) -> Result<Value, String> {
    let base = base.canonicalize().map_err(|e| e.to_string())?;
    let entry = entry(&base)?;
    let addition = block(&entry)?;
    let mut result = json!({"mcp":entry,"codex_toml":addition,"client_loaded":"unverified",
        "prompt":"Use sky_delegate with the current absolute project path, exact files, and acceptance checks. Review the verified candidate before applying."});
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
        let doc = std::str::from_utf8(content)
            .map_err(|_| "Invalid Codex configuration")?
            .parse::<toml::Table>()
            .map_err(|_| "Invalid Codex TOML")?;
        let current = doc.get("mcp_servers").and_then(|x| x.get("sky"));
        let wanted = addition
            .parse::<toml::Table>()
            .map_err(|_| "Invalid MCP block")?;
        if current.is_none() {
            let bytes = append(content, &addition)?;
            if let Some(old) = old {
                root.replace("config.toml", &old.sha256, &bytes)?;
            } else {
                root.create("config.toml", &bytes, 0o600)?;
            }
        } else if current != wanted["mcp_servers"].get("sky") {
            return Err("Existing Sky registration differs; merge manually".into());
        }
        result["configured_path"] = json!(home.join("config.toml"));
    }
    Ok(result)
}
