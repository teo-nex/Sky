//! Optional project integration. Originals and expected digests live in the
//! installation, never in a project-controlled rollback document.
use super::{Opts, registration, util};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use sky::native_fs::{FileSnapshot, Root};
use std::fs;
use std::path::{Path, PathBuf};

const MARKER: &str = "<!-- SKY AGENT POLICY v1 -->";
const TARGETS: [&str; 2] = ["AGENTS.md", ".codex/config.toml"];

fn record_dir(base: &Path, project: &Path) -> Result<PathBuf, String> {
    let text = project.to_str().ok_or("Non-Unicode project")?;
    Ok(base
        .join("integrations")
        .join(sky::sha256::hex(text.as_bytes())))
}

fn restore(project: &Root, name: &str, row: &Value) -> Result<(), String> {
    let expected = row["installed"]
        .as_str()
        .ok_or("Invalid integration receipt")?;
    if let Some(encoded) = row["before"].as_str() {
        let bytes = STANDARD
            .decode(encoded)
            .map_err(|_| "Invalid integration backup")?;
        project.replace(name, expected, &bytes)?;
    } else {
        project.remove(name, expected)?;
    }
    Ok(())
}

pub fn attach(base: &Path, opts: &Opts, registration: &sky::json::JsonValue) -> Result<(), String> {
    let project = Path::new(opts.one("project").ok_or("Missing project")?)
        .canonicalize()
        .map_err(|e| e.to_string())?;
    let root = Root::open(&project)?;
    let record = record_dir(base, &project)?;
    if record.symlink_metadata().is_ok() {
        return Err("Project is already registered; use agent-doctor or agent-remove".into());
    }
    let old = root.read(TARGETS[0], 1_048_576)?;
    let mut instructions = old.as_ref().map(|f| f.bytes.clone()).unwrap_or_default();
    if std::str::from_utf8(&instructions)
        .map_err(|_| "AGENTS.md must be UTF-8")?
        .contains(MARKER)
    {
        return Err("AGENTS.md already contains a Sky policy".into());
    }
    if opts
        .all("check-input")
        .iter()
        .chain(opts.all("write").iter())
        .any(|s| s.eq_ignore_ascii_case("AGENTS.md"))
    {
        return Err("Project instructions cannot be a writable or pinned input".into());
    }
    let workflow = if opts.flag("parent-feedback") {
        "Use sky_submit, sky_review and sky_feedback."
    } else if opts.flag("codex-handoff-only") {
        "Use sky_run_plan and return its terminal receipt."
    } else {
        "Use sky_run or sky_run_plan and return the terminal candidate for review."
    };
    instructions.extend_from_slice(format!("\n\n{MARKER}\n## Sky delegation\n{workflow} Do not alter the policy, use other workers, or silently retry. Never apply a worker candidate without operator review.\n<!-- END SKY AGENT POLICY -->\n").as_bytes());
    let mut updates = vec![(TARGETS[0], old, instructions)];
    let codex = project.join(".codex");
    let new_codex = opts.flag("codex") && !codex.try_exists().map_err(|e| e.to_string())?;
    if opts.flag("codex") {
        let old = if new_codex {
            None
        } else {
            Root::open(&codex)?.read("config.toml", 1_048_576)?
        };
        let bytes = old.as_ref().map(|f| f.bytes.as_slice()).unwrap_or(&[]);
        let doc = std::str::from_utf8(bytes)
            .map_err(|_| "Invalid Codex config")?
            .parse::<toml::Table>()
            .map_err(|_| "Invalid Codex TOML")?;
        if doc.contains_key("features")
            || doc.get("mcp_servers").and_then(|s| s.get("sky")).is_some()
        {
            return Err("Existing Codex features or Sky entry require manual merge".into());
        }
        let mut entry: Value = serde_json::from_str(&sky::json::stringify(
            registration.get("mcp").ok_or("Missing MCP entry")?,
        ))
        .map_err(|_| "Invalid registration")?;
        let mut prefix = String::new();
        let mut features =
            String::from("[features]\nmulti_agent = false\nmulti_agent_v2 = false\n");
        if opts.flag("codex-handoff-only") {
            if ["agents", "web_search", "sandbox_mode", "approval_policy"]
                .iter()
                .any(|k| doc.contains_key(*k))
            {
                return Err("Existing permissions require manual merge".into());
            }
            prefix.push_str("web_search = \"disabled\"\nsandbox_mode = \"read-only\"\napproval_policy = \"never\"\n");
            features.push_str("shell_tool = false\nunified_exec = false\napps = false\nplugins = false\ncode_mode = false\n\n[agents]\nenabled = false\n");
            entry["enabled_tools"] =
                json!(["sky_run_plan", "sky_status", "sky_result", "sky_cancel"]);
        }
        let mut pre = prefix.into_bytes();
        pre.extend_from_slice(bytes);
        let out = registration::append(
            &pre,
            &format!("{features}\n{}", registration::block(&entry)?),
        )?;
        updates.push((TARGETS[1], old, out));
    }
    util::ensure_dir(
        record.parent().ok_or("Invalid integration directory")?,
        0o700,
    )?;
    fs::create_dir(&record).map_err(|e| e.to_string())?;
    util::set_mode(&record, 0o700)?;
    let mut targets = json!({});
    for (name, old, bytes) in &updates {
        targets[name] = json!({"installed":sky::sha256::hex(bytes),"before":old.as_ref().map(|s:&FileSnapshot|STANDARD.encode(&s.bytes))});
    }
    let receipt = json!({"project":project,"policy_sha256":util::require_str(registration,"policy_sha256")?,"targets":targets,"created_codex":new_codex});
    util::write_new(
        &record.join("integration.json"),
        receipt.to_string().as_bytes(),
        0o600,
    )?;
    if new_codex {
        fs::create_dir(&codex).map_err(|e| e.to_string())?;
    }
    for (index, (name, old, bytes)) in updates.iter().enumerate() {
        let outcome = if let Some(old) = old {
            root.replace(name, &old.sha256, bytes)
        } else {
            root.create(name, bytes, 0o600)
        };
        if let Err(err) = outcome {
            for (prev, _, _) in updates[..index].iter().rev() {
                restore(&root, prev, &targets[prev])?;
            }
            if new_codex {
                let _ = fs::remove_dir(&codex);
            }
            fs::remove_file(record.join("integration.json"))
                .and_then(|_| fs::remove_dir(&record))
                .map_err(|e| e.to_string())?;
            return Err(err);
        }
    }
    Ok(())
}

pub fn inspect(base: &Path, project: &str, remove: bool) -> Result<sky::json::JsonValue, String> {
    let project = Path::new(project)
        .canonicalize()
        .map_err(|e| e.to_string())?;
    let root = Root::open(&project)?;
    let dir = record_dir(base, &project)?;
    let document = Root::open(&dir)?
        .read("integration.json", 4 * 1024 * 1024)?
        .ok_or("Missing integration receipt")?;
    let record: Value =
        serde_json::from_slice(&document.bytes).map_err(|_| "Invalid integration receipt")?;
    if record["project"].as_str() != project.to_str() {
        return Err("Mismatched registered project".into());
    }
    let hash = record["policy_sha256"]
        .as_str()
        .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or("Invalid policy digest")?;
    let folder = base.join("policies");
    let name = format!("{hash}.json");
    for target in TARGETS {
        if let Some(row) = record["targets"].get(target) {
            let file = root
                .read(target, 2_000_000)?
                .ok_or("Managed project file disappeared")?;
            if row["installed"] != file.sha256 {
                return Err(format!("Managed {target} changed; merge manually"));
            }
        }
    }
    let policy = sky::mcp_server::verify_standalone(
        &folder.join(&name),
        hash,
        std::env::current_exe().map_err(|e| e.to_string())?,
    )?;
    if remove {
        for target in TARGETS.into_iter().rev() {
            if let Some(row) = record["targets"].get(target) {
                restore(&root, target, row)?;
            }
        }
        if record["created_codex"] == true {
            let _ = fs::remove_dir(project.join(".codex"));
        }
        Root::open(&folder)?.remove(&name, hash)?;
        Root::open(&dir)?.remove("integration.json", &document.sha256)?;
        fs::remove_dir(dir).map_err(|e| e.to_string())?;
    }
    Ok(util::obj(vec![
        ("ok", sky::json::JsonValue::Bool(true)),
        ("policy", policy),
        ("removed", sky::json::JsonValue::Bool(remove)),
    ]))
}
