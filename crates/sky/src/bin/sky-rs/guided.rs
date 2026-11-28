//! Guided fixed-project registration and a disposable, model-backed example.

use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::process::{Command, Stdio};

use sky::json::{self, JsonValue};

use super::util::{self, n, obj, s};
use super::{Opts, agent, config, engine, unique_id};

fn rpc(id: u64, method: &str, params: JsonValue) -> String {
    json::stringify(&obj(vec![
        ("jsonrpc", s("2.0")),
        ("id", n(id)),
        ("method", s(method)),
        ("params", params),
    ]))
}

/// Only runs the current executable; the MCP configuration is output for
/// clients, not an executable path to trust on input.
pub(super) fn call(
    registration: &JsonValue,
    tool: &str,
    arguments: JsonValue,
) -> Result<JsonValue, String> {
    let policy = util::require_str(registration, "policy")?;
    let sha = util::require_str(registration, "policy_sha256")?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut child = Command::new(exe)
        .args([
            "serve",
            "--standalone",
            "--policy",
            &policy,
            "--policy-sha256",
            &sha,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let mut stdin = child.stdin.take().ok_or("Missing MCP stdin")?;
    let init = rpc(
        1,
        "initialize",
        obj(vec![("protocolVersion", s("2025-11-25"))]),
    );
    let invoke = rpc(
        2,
        "tools/call",
        obj(vec![("name", s(tool)), ("arguments", arguments)]),
    );
    let sent = writeln!(stdin, "{init}\n{invoke}");
    drop(stdin);
    let output = child.wait_with_output().map_err(|e| e.to_string())?;
    sent.map_err(|e| format!("MCP write failed: {e}"))?;
    if !output.status.success() {
        return Err(format!("MCP server exited with {}", output.status));
    }
    let text = std::str::from_utf8(&output.stdout).map_err(|_| "Invalid MCP output encoding")?;
    let mut lines = text.lines();
    let hello = json::parse(lines.next().ok_or("Missing MCP handshake")?)?;
    if hello.get("id").and_then(JsonValue::as_u64) != Some(1)
        || hello
            .get("result")
            .and_then(|r| r.get("serverInfo"))
            .and_then(|r| r.get("name"))
            .and_then(JsonValue::as_str)
            != Some("sky")
    {
        return Err("Unexpected MCP handshake".into());
    }
    let response = json::parse_control(lines.next().ok_or("Missing MCP tool reply")?)?;
    if lines.next().is_some() || response.get("id").and_then(JsonValue::as_u64) != Some(2) {
        return Err("Unexpected MCP reply sequence".into());
    }
    let result = response.get("result").ok_or("MCP method failed")?;
    let text = result
        .get("content")
        .and_then(JsonValue::as_array)
        .and_then(|rows| rows.first())
        .and_then(|row| row.get("text"))
        .and_then(JsonValue::as_str)
        .ok_or("Missing MCP content")?;
    if result.get("isError").and_then(JsonValue::as_bool) != Some(false) {
        return Err(format!("MCP rejected {tool}: {text}"));
    }
    json::parse_control(text)
}

pub fn connect(base: &Path, opts: &Opts) -> Result<JsonValue, String> {
    let mut registration = if let Some(path) = opts.one("policy") {
        let path = Path::new(path);
        let sha = opts
            .one("policy-sha256")
            .ok_or("--policy-sha256 is required")?;
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let policy = sky::mcp_server::verify_standalone(path, sha, exe.clone())?;
        let install = util::require_str(&policy, "installation")?;
        let cfg = config::load(Path::new(&install))?;
        agent::registration(
            path,
            sha,
            &exe,
            if cfg.chatgpt { "" } else { &cfg.api_key_env },
        )?
    } else {
        agent::init(base, opts)?
    };
    let policy = call(&registration, "sky_policy", obj(vec![]))?;
    util::set_field(
        &mut registration,
        "project",
        s(util::require_str(&policy, "project")?),
    );
    util::set_field(&mut registration, "mcp_stdio", s("verified"));
    util::set_field(&mut registration, "model_calls", n(0));
    Ok(registration)
}

pub(super) const SAMPLE: &str = "VALUE = 1\n";
pub(super) const TASK: &str =
    "Change VALUE in sample.py from 1 to 7. Use exactly the line VALUE = 7 followed by a newline.";
pub(super) fn check() -> String {
    format!(
        "sky-file-check sha256 sample.py {}",
        sky::sha256::hex(b"VALUE = 7\n")
    )
}

pub fn demo(base: &Path, opts: &Opts) -> Result<JsonValue, String> {
    if !opts.flag("allow-model-calls") {
        return Err(
            "Demo may consume model quota. Pass --allow-model-calls for one Sky job.".into(),
        );
    }
    let engine = engine::resolve(opts.one("engine"), engine::installed(base).as_deref())?;
    let base = base.canonicalize().map_err(|e| e.to_string())?;
    let root = base
        .parent()
        .ok_or("Installation has no parent")?
        .join(format!("sky-demo-{}", unique_id()));
    fs::create_dir(&root).map_err(|e| e.to_string())?;
    util::set_mode(&root, 0o700)?;
    let project = root.join("project");
    util::ensure_dir(&project, 0o700)?;
    util::write_new(&project.join("sample.py"), SAMPLE.as_bytes(), 0o600)?;
    let mut scope = Opts::default();
    scope.flags.insert("scoped".into());
    for (key, value) in [
        ("engine", engine.name()),
        (
            "project",
            project.to_str().ok_or("Non-Unicode project path")?,
        ),
        ("write", "sample.py"),
        ("check", &check()),
        ("max-jobs", "1"),
        ("max-parallel", "1"),
    ] {
        scope.values.insert(key.into(), vec![value.into()]);
    }
    let registration = agent::init(&base, &scope)?;
    let reply = call(
        &registration,
        "sky_run",
        obj(vec![("request_id", s("demo")), ("task", s(TASK))]),
    )?;
    let record = reply.get("final").ok_or("Demo has no final receipt")?;
    let result = record
        .get("result")
        .ok_or("Demo worker did not return a result")?;
    let candidate = result.get("candidate").and_then(JsonValue::as_str);
    let accepted = record.get("state").and_then(JsonValue::as_str) == Some("SUCCEEDED")
        && result.get("applied").and_then(JsonValue::as_bool) == Some(false)
        && fs::read(project.join("sample.py")).map_err(|e| e.to_string())? == SAMPLE.as_bytes()
        && candidate.is_some_and(|dir| {
            fs::read(Path::new(dir).join("sample.py")).is_ok_and(|data| data == b"VALUE = 7\n")
        });
    let report = obj(vec![
        ("ok", JsonValue::Bool(accepted)),
        ("project", s(project.display().to_string())),
        ("job", reply),
    ]);
    util::save_json(&root.join("DEMO.json"), &report)?;
    Ok(report)
}

fn prompt(label: &str) -> Result<String, String> {
    eprint!("{label}: ");
    io::stderr().flush().map_err(|e| e.to_string())?;
    let mut text = String::new();
    io::stdin()
        .read_line(&mut text)
        .map_err(|e| e.to_string())?;
    Ok(text.trim().to_owned())
}

pub fn onboard(base: &Path, opts: &Opts) -> Result<JsonValue, String> {
    let project = prompt("Project directory (Enter to cancel)")?;
    if project.is_empty() {
        return Ok(obj(vec![("cancelled", JsonValue::Bool(true))]));
    }
    let mut scope = Opts::default();
    scope.flags.insert("scoped".into());
    scope.values.insert("project".into(), vec![project]);
    for (key, label) in [
        ("write", "Existing writable paths, comma separated"),
        ("create", "Allowed new paths, comma separated"),
        ("read", "Additional read-only inputs, comma separated"),
        ("check-input", "Acceptance inputs to pin, comma separated"),
    ] {
        let value = prompt(label)?;
        let paths = value
            .split(',')
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(str::to_owned)
            .collect();
        scope.values.insert(key.into(), paths);
    }
    scope
        .values
        .insert("check".into(), vec![prompt("Acceptance command")?]);
    if let Some(engine) = opts.one("engine") {
        scope.values.insert("engine".into(), vec![engine.into()]);
    }
    if !prompt("Save policy in this installation and test MCP (no model calls)? [y/N]")?
        .eq_ignore_ascii_case("y")
    {
        return Ok(obj(vec![("cancelled", JsonValue::Bool(true))]));
    }
    connect(base, &scope)
}
