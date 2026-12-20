//! Optional project integration. Originals and expected digests live in the
//! installation, never in a project-controlled rollback document.
use super::{Opts, registration, util};
use sky::json::{JsonValue, MAX_INTEGRATION_RECEIPT_BYTES};
use sky::native_fs::Root;
use std::fs;
use std::path::{Path, PathBuf};

const MAX_MANAGED_BYTES: usize = 2_000_000;
const MARKER: &str = "<!-- SKY AGENT POLICY v1 -->";
const END_MARKER: &str = "<!-- END SKY AGENT POLICY -->";
const WORKFLOW_SUFFIX: &str = "Do not alter the policy, use other workers, or silently retry. Never apply a worker candidate without operator review.";
const AGENTS: &str = "AGENTS.md";
const OVERRIDE: &str = "AGENTS.override.md";
const CONFIG: &str = ".codex/config.toml";

pub(super) fn instructions_target(project: &Path, codex: bool) -> Result<&'static str, String> {
    if codex && let Some((bytes, _)) = util::read_operator_file(&project.join(OVERRIDE), 1_048_576)?
    {
        if std::str::from_utf8(&bytes)
            .map_err(|_| "AGENTS.override.md must be UTF-8")?
            .trim()
            .is_empty()
        {
            return Err("AGENTS.override.md is empty; remove it or add project instructions before connecting Codex".into());
        }
        return Ok(OVERRIDE);
    }
    Ok(AGENTS)
}

fn record_dir(base: &Path, project: &Path) -> Result<PathBuf, String> {
    let text = project.to_str().ok_or("Non-Unicode project")?;
    Ok(base
        .join("integrations")
        .join(sky::sha256::hex(text.as_bytes())))
}

pub(super) fn is_registered(base: &Path, project: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(record_dir(base, project)?) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.to_string()),
        Ok(_) => Ok(true),
    }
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
        util::remove_operator_file(&project.join(name), expected, MAX_MANAGED_BYTES)?;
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
    util::write_operator_file(
        &project.join(name),
        bytes,
        expect_current_sha,
        MAX_MANAGED_BYTES,
        if name == CONFIG { 0o600 } else { 0o644 },
    )
}

pub fn attach(base: &Path, opts: &Opts, registration: &sky::json::JsonValue) -> Result<(), String> {
    let project = Path::new(opts.one("project").ok_or("Missing project")?)
        .canonicalize()
        .map_err(|e| e.to_string())?;
    let record = record_dir(base, &project)?;
    if record.symlink_metadata().is_ok() {
        return Err("Project is already registered; use agent-doctor or agent-remove".into());
    }
    let target = instructions_target(&project, opts.flag("codex"))?;
    let old = util::read_operator_file(&project.join(target), 1_048_576)?;
    let original = old
        .as_ref()
        .map(|(bytes, _)| bytes.as_slice())
        .unwrap_or_default();
    let text = std::str::from_utf8(original).map_err(|_| format!("{target} must be UTF-8"))?;
    if text.contains(MARKER) || text.contains(END_MARKER) {
        return Err(format!("{target} already contains a Sky policy marker"));
    }
    if opts
        .all("check-input")
        .iter()
        .chain(opts.all("write").iter())
        .chain(opts.all("create").iter())
        .any(|s| s.eq_ignore_ascii_case(target))
    {
        return Err("Project instructions cannot be a writable or pinned input".into());
    }
    let workflow = if opts.flag("parent-feedback") {
        "Use sky_submit, sky_review and sky_feedback.".to_owned()
    } else if opts.flag("codex-handoff-only") {
        sky::mcp_server::codex_terminal_call("Use sky_run_plan and return its terminal receipt.")
    } else {
        sky::mcp_server::codex_terminal_call(
            "Use sky_run or sky_run_plan and return the terminal candidate for review. Inspect scope, check results and relevant diff. Expand review for risk, gaps or explicit requirements.",
        )
    };
    let mut instructions =
        format!("{MARKER}\n## Sky delegation\n{workflow} {WORKFLOW_SUFFIX}\n{END_MARKER}\n\n")
            .into_bytes();
    instructions.extend_from_slice(original);
    let mut updates = vec![(target, old, instructions)];
    let codex = project.join(".codex");
    let new_codex = opts.flag("codex") && !codex.try_exists().map_err(|e| e.to_string())?;
    if opts.flag("codex") {
        let old = if new_codex {
            None
        } else {
            util::read_operator_file(&project.join(CONFIG), 1_048_576)?
        };
        let bytes = old
            .as_ref()
            .map(|(bytes, _)| bytes.as_slice())
            .unwrap_or(&[]);
        let text = std::str::from_utf8(bytes).map_err(|_| "Invalid Codex config")?;
        let doc = super::registration::parse(text)?;
        let has = |name: &str| doc.contains_key(name);
        if has("features") || super::registration::sky_entry(&doc)?.is_some() {
            return Err("Existing Codex features or Sky entry require manual merge".into());
        }
        let policy_path = util::require_str(registration, "policy")?;
        let policy_sha = util::require_str(registration, "policy_sha256")?;
        let mut entry = registration::policy_entry(base, &policy_path, &policy_sha)?;
        registration::forward_privacy_flags(&mut entry.env_vars);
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
        updates.push((CONFIG, old, out));
    }
    let mut target_rows = Vec::new();
    for (name, old, bytes) in &updates {
        let before = old
            .as_ref()
            .map(|(bytes, _)| util::s(sky::b64::encode_standard(bytes)))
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
        ("owns_policy", JsonValue::Bool(true)),
        ("created_codex", JsonValue::Bool(new_codex)),
    ]);
    let document = sky::json::stringify(&receipt);
    if document.len() > MAX_INTEGRATION_RECEIPT_BYTES {
        return Err("Integration receipt exceeds size limit".into());
    }
    util::ensure_dir(
        record.parent().ok_or("Invalid integration directory")?,
        0o700,
    )?;
    fs::create_dir(&record).map_err(|e| e.to_string())?;
    let receipt_path = record.join("integration.json");
    let mut wrote_receipt = false;
    let mut created_codex = false;
    let mut installed = 0;
    let result = (|| -> Result<(), String> {
        util::set_mode(&record, 0o700)?;
        util::write_new(&receipt_path, document.as_bytes(), 0o600)?;
        wrote_receipt = true;
        if new_codex {
            fs::create_dir(&codex).map_err(|e| e.to_string())?;
            created_codex = true;
        }
        for (name, old, bytes) in &updates {
            let expected = old.as_ref().map(|(bytes, _)| sky::sha256::hex(bytes));
            operator_write(&project, name, bytes, expected.as_deref())?;
            installed += 1;
        }
        Ok(())
    })();
    if let Err(error) = result {
        // Keep the receipt if a target cannot be restored; removal can resume later.
        for (name, _, _) in updates[..installed].iter().rev() {
            let row = targets.get(name).ok_or("Invalid integration receipt")?;
            restore(&project, name, row)?;
        }
        if created_codex {
            let _ = fs::remove_dir(&codex);
        }
        if wrote_receipt {
            fs::remove_file(receipt_path).map_err(|e| e.to_string())?;
        }
        fs::remove_dir(&record).map_err(|e| e.to_string())?;
        return Err(error);
    }
    Ok(())
}

pub fn inspect(base: &Path, project: &str, remove: bool) -> Result<sky::json::JsonValue, String> {
    let project = Path::new(project)
        .canonicalize()
        .map_err(|e| e.to_string())?;
    let dir = record_dir(base, &project)?;
    let document = Root::open(&dir)?
        .read("integration.json", MAX_INTEGRATION_RECEIPT_BYTES)?
        .ok_or("Missing integration receipt")?;
    let record = sky::json::parse_integration_receipt(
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
    let mut installed = Vec::new();
    let targets = record.get("targets").ok_or("Missing integration targets")?;
    if !remove
        && targets.get(CONFIG).is_some()
        && targets.get(AGENTS).is_some()
        && instructions_target(&project, true)? != AGENTS
    {
        return Err("AGENTS.override.md now takes precedence over the registered AGENTS.md".into());
    }
    for target in [AGENTS, OVERRIDE, CONFIG] {
        if let Some(row) = targets.get(target) {
            let current = util::read_operator_file(&project.join(target), MAX_MANAGED_BYTES)?;
            let digest = row
                .get("installed")
                .and_then(JsonValue::as_str)
                .ok_or("Invalid integration receipt")?;
            if current
                .as_ref()
                .is_some_and(|(bytes, _)| sky::sha256::hex(bytes) == digest)
            {
                installed.push((target, row));
                continue;
            }
            // An interrupted attach/remove can leave targets in their original state.
            let original = match row.get("before") {
                Some(JsonValue::Null) => None,
                Some(JsonValue::String(text)) => Some(
                    sky::b64::decode_standard(text).map_err(|_| "Invalid integration backup")?,
                ),
                _ => return Err("Invalid integration receipt".into()),
            };
            if remove && current.as_ref().map(|(bytes, _)| bytes) == original.as_ref() {
                continue;
            }
            if remove && target != CONFIG {
                if let Some(text) = current
                    .as_ref()
                    .and_then(|(bytes, _)| std::str::from_utf8(bytes).ok())
                    && !text.contains(MARKER)
                    && !text.contains(END_MARKER)
                    && !text.contains(WORKFLOW_SUFFIX)
                {
                    // The operator already removed the block. Keep their merged file verbatim.
                    continue;
                }
                return Err(format!(
                    "Managed {target} changed; remove the entire Sky policy block manually, keep your edits and run agent-remove --project again"
                ));
            }
            return Err(format!("Managed {target} changed; merge manually"));
        }
    }
    let path = folder.join(&name);
    let policy = if remove {
        // Restoration uses the operator receipt. Runtime pins only govern execution.
        match util::read_operator_file(&path, sky::json::MAX_CONTROL_JSON_BYTES)? {
            Some((bytes, _)) => {
                if sky::sha256::hex(&bytes) != hash {
                    return Err("Policy SHA mismatch; review it before removal".into());
                }
                sky::json::parse_control(
                    std::str::from_utf8(&bytes).map_err(|_| "Invalid policy")?,
                )?
            }
            None => JsonValue::Null, // The policy may already have been revoked.
        }
    } else {
        sky::mcp_server::verify_standalone(
            &path,
            hash,
            super::install::installed_executable(base)?,
        )?
    };
    if remove {
        for (target, row) in installed.into_iter().rev() {
            restore(&project, target, row)?;
        }
        if record.get("created_codex").and_then(JsonValue::as_bool) == Some(true) {
            let _ = fs::remove_dir(project.join(".codex"));
        }
        // Old receipts can refer to a manually issued policy with the same digest.
        if policy != JsonValue::Null
            && record.get("owns_policy").and_then(JsonValue::as_bool) == Some(true)
        {
            util::remove_operator_file(&path, hash, sky::json::MAX_CONTROL_JSON_BYTES)?;
        }
        util::remove_operator_file(
            &dir.join("integration.json"),
            &document.sha256,
            MAX_INTEGRATION_RECEIPT_BYTES,
        )?;
        fs::remove_dir(dir).map_err(|e| e.to_string())?;
    }
    Ok(util::obj(vec![
        ("ok", sky::json::JsonValue::Bool(true)),
        ("policy", policy),
        ("policy_sha256", util::s(hash)),
        ("codex", JsonValue::Bool(targets.get(CONFIG).is_some())),
        ("removed", sky::json::JsonValue::Bool(remove)),
    ]))
}
