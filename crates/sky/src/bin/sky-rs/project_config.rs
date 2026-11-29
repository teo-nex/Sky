//! Optional project integration. Originals and expected digests live in the
//! installation, never in a project-controlled rollback document.
use super::{Opts, registration, util};
use sky::json::JsonValue;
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

fn restore(project: &Path, name: &str, row: &JsonValue) -> Result<(), String> {
    let expected = row
        .get("installed")
        .and_then(JsonValue::as_str)
        .ok_or("Invalid integration receipt")?;
    if let Some(encoded) = row.get("before").and_then(JsonValue::as_str) {
        let bytes = sky::b64::decode_standard(encoded).map_err(|_| "Invalid integration backup")?;
        operator_write(project, name, &bytes, Some(expected))?;
    } else {
        operator_remove(project, name, Some(expected))?;
    }
    Ok(())
}

/// Operator-confirmed integration writes (AGENTS.md and .codex/config.toml).
/// These are explicit onboarding actions, not worker-controlled mutations, so
/// they must not pass through the worker-protected native mutation primitives
/// (which reject AGENTS.md by design). Still refuses to write through symlinks
/// and publishes atomically within the target directory.
fn operator_write(
    project: &Path,
    name: &str,
    bytes: &[u8],
    expect_current_sha: Option<&str>,
) -> Result<(), String> {
    let target = project.join(name);
    if let Ok(meta) = fs::symlink_metadata(&target) {
        if meta.file_type().is_symlink() {
            return Err(format!("Refusing to write through symlink: {name}"));
        }
        if !meta.is_file() {
            return Err(format!("Invalid integration target: {name}"));
        }
    }
    if let Some(expected) = expect_current_sha {
        let current = fs::read(&target).map_err(|e| e.to_string())?;
        if sky::sha256::hex(&current) != expected {
            return Err(format!("Integration target changed since install: {name}"));
        }
    }
    let parent = target.parent().ok_or("Invalid integration target")?;
    if let Ok(meta) = fs::symlink_metadata(parent) {
        if meta.file_type().is_symlink() {
            return Err(format!("Refusing to write through symlinked directory: {name}"));
        }
    }
    let mut random = [0u8; 8];
    sky::secutil::fill_random(&mut random).map_err(|_| "Cannot allocate staging name")?;
    let suffix: String = random.iter().map(|b| format!("{b:02x}")).collect();
    let tmp = parent.join(format!(".sky-operator-{suffix}"));
    let write_result = (|| -> Result<(), String> {
        util::write_new(&tmp, bytes, 0o644)?;
        fs::rename(&tmp, &target).map_err(|e| e.to_string())?;
        Ok(())
    })();
    if write_result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    write_result
}

fn operator_remove(project: &Path, name: &str, expect_current_sha: Option<&str>) -> Result<(), String> {
    let target = project.join(name);
    if let Ok(meta) = fs::symlink_metadata(&target) {
        if meta.file_type().is_symlink() {
            return Err(format!("Refusing to remove symlinked target: {name}"));
        }
    }
    if let Some(expected) = expect_current_sha {
        let current = fs::read(&target).map_err(|e| e.to_string())?;
        if sky::sha256::hex(&current) != expected {
            return Err(format!("Integration target changed since install: {name}"));
        }
    }
    fs::remove_file(&target).map_err(|e| e.to_string())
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
        let text = std::str::from_utf8(bytes).map_err(|_| "Invalid Codex config")?;
        let audit = super::toml_mini::audit(text).map_err(|_| "Invalid Codex TOML")?;
        let has = |name: &str| {
            audit.top_keys.iter().any(|k| k == name) || audit.tables.iter().any(|t| t == name)
        };
        if has("features") || audit.tables.iter().any(|t| t == "mcp_servers.sky") {
            return Err("Existing Codex features or Sky entry require manual merge".into());
        }
        let policy_path = util::require_str(registration, "policy")?;
        let policy_sha = util::require_str(registration, "policy_sha256")?;
        let mut entry = registration::policy_entry(base, &policy_path, &policy_sha)?;
        let mut prefix = String::new();
        let mut features =
            String::from("[features]\nmulti_agent = false\nmulti_agent_v2 = false\n");
        if opts.flag("codex-handoff-only") {
            if ["agents", "web_search", "sandbox_mode", "approval_policy"]
                .iter()
                .any(|k| has(k))
            {
                return Err("Existing permissions require manual merge".into());
            }
            prefix.push_str("web_search = \"disabled\"\nsandbox_mode = \"read-only\"\napproval_policy = \"never\"\n");
            features.push_str("shell_tool = false\nunified_exec = false\napps = false\nplugins = false\ncode_mode = false\n\n[agents]\nenabled = false\n");
            entry.enabled_tools = Some(vec![
                "sky_run_plan".into(),
                "sky_status".into(),
                "sky_result".into(),
                "sky_cancel".into(),
            ]);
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
    let mut target_rows = Vec::new();
    for (name, old, bytes) in &updates {
        let before = old
            .as_ref()
            .map(|s: &FileSnapshot| util::s(sky::b64::encode_standard(&s.bytes)))
            .unwrap_or(JsonValue::Null);
        target_rows.push((
            name.to_string(),
            util::obj(vec![
                ("installed", util::s(sky::sha256::hex(bytes))),
                ("before", before),
            ]),
        ));
    }
    let targets = JsonValue::Object(target_rows);
    let project_text = project.to_str().ok_or("Non-Unicode project")?;
    let receipt = util::obj(vec![
        ("project", util::s(project_text)),
        (
            "policy_sha256",
            util::s(util::require_str(registration, "policy_sha256")?),
        ),
        ("targets", targets.clone()),
        ("created_codex", JsonValue::Bool(new_codex)),
    ]);
    util::write_new(
        &record.join("integration.json"),
        sky::json::stringify(&receipt).as_bytes(),
        0o600,
    )?;
    if new_codex {
        fs::create_dir(&codex).map_err(|e| e.to_string())?;
    }
    for (index, (name, old, bytes)) in updates.iter().enumerate() {
        let outcome = operator_write(&project, name, bytes, old.as_ref().map(|s| s.sha256.as_str()));
        if let Err(err) = outcome {
            for (prev, _, _) in updates[..index].iter().rev() {
                let row = targets.get(prev).ok_or("Invalid integration receipt")?;
                restore(&project, prev, row)?;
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
    let record: JsonValue = sky::json::parse_control(
        std::str::from_utf8(&document.bytes).map_err(|_| "Invalid integration receipt")?,
    )
    .map_err(|_| "Invalid integration receipt")?;
    if record.get("project").and_then(JsonValue::as_str) != project.to_str() {
        return Err("Mismatched registered project".into());
    }
    let hash = record
        .get("policy_sha256")
        .and_then(JsonValue::as_str)
        .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or("Invalid policy digest")?;
    let folder = base.join("policies");
    let name = format!("{hash}.json");
    for target in TARGETS {
        if let Some(row) = record.get("targets").and_then(|rows| rows.get(target)) {
            let file = root
                .read(target, 2_000_000)?
                .ok_or("Managed project file disappeared")?;
            if row.get("installed").and_then(JsonValue::as_str) != Some(file.sha256.as_str()) {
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
            if let Some(row) = record.get("targets").and_then(|rows| rows.get(target)) {
                restore(&project, target, row)?;
            }
        }
        if record.get("created_codex").and_then(JsonValue::as_bool) == Some(true) {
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
