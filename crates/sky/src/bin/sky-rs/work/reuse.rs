// SPDX-License-Identifier: MPL-2.0
//! Read-only lookup for completed document work. All evidence belongs to the
//! local installation. No worker, provider, or command from a receipt is run.

use crate::config::{self, ConfigFile};
use crate::engine::{self, Engine};
use crate::selection::{self, Selection};
use crate::util::{get_str, n, obj, s};
use crate::{Opts, VERSION, contract, print_json, valid_run_id};
use sky::json::{self, JsonValue};
use sky::native_fs::{FileSnapshot, Root};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const KEY: &str = "work_reuse_key_v1";

fn binary_digest() -> Result<&'static str, String> {
    static DIGEST: OnceLock<Result<String, String>> = OnceLock::new();
    DIGEST
        .get_or_init(|| {
            // A release can be rebuilt with different worker features under one version.
            #[cfg(target_os = "linux")]
            let path = PathBuf::from("/proc/self/exe");
            #[cfg(not(target_os = "linux"))]
            let path = std::env::current_exe().map_err(|e| e.to_string())?;
            let mut file = fs::File::open(path).map_err(|e| e.to_string())?;
            let mut digest = ring::digest::Context::new(&ring::digest::SHA256);
            let mut chunk = [0; 65536];
            loop {
                let count = file.read(&mut chunk).map_err(|e| e.to_string())?;
                if count == 0 {
                    break;
                }
                digest.update(&chunk[..count]);
            }
            Ok(digest
                .finish()
                .as_ref()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect())
        })
        .as_deref()
        .map_err(Clone::clone)
}

pub(super) fn environment(base: &Path, project: &Path) -> Result<String, String> {
    let dir = fs::symlink_metadata(project).map_err(|e| e.to_string())?;
    if !dir.is_dir() {
        return Err("Workspace directory changed".into());
    }
    #[cfg(unix)]
    let identity = {
        use std::os::unix::fs::MetadataExt;
        format!("{}:{}", dir.dev(), dir.ino())
    };
    #[cfg(windows)]
    let identity = {
        use std::os::windows::fs::MetadataExt;
        dir.creation_time().to_string()
    };
    #[cfg(not(any(unix, windows)))]
    let identity = String::new();
    let engine_file =
        Root::open(base)?.read("runtime/engine.json", json::MAX_CONTROL_JSON_BYTES)?;
    Ok(hash(obj(vec![
        ("schema", s(KEY)),
        ("launcher", s(binary_digest()?)),
        (
            "installation",
            s(base.to_str().ok_or("Non-Unicode installation")?),
        ),
        (
            "project",
            s(project.to_str().ok_or("Non-Unicode workspace")?),
        ),
        ("directory", s(identity)),
        (
            "engine_settings",
            engine_file
                .map(|file| s(file.sha256))
                .unwrap_or(JsonValue::Null),
        ),
    ])))
}

fn hash(value: JsonValue) -> String {
    sky::sha256::hex(json::stringify(&value).as_bytes())
}

fn key(stamp: &str, config: &ConfigFile, engine: Engine, inputs: &Selection) -> String {
    let files = obj(inputs
        .files
        .iter()
        .map(|(name, file)| {
            (
                name.as_str(),
                JsonValue::Array(vec![s(&file.sha256), n(file.mode.into())]),
            )
        })
        .collect());
    hash(obj(vec![
        ("environment", s(stamp)),
        ("config", config.to_json_value()),
        ("provider", s(&config.provider_name)),
        ("model_source", s(config.model_source)),
        ("turn_seconds", n(config.turn_seconds)),
        ("engine", s(engine.name())),
        ("files", files),
    ]))
}

// Bind the terminal evidence (including the receipt hash, checks, revision,
// output path, and originating run) to this specific request.
fn delivery_key(request_key: &str, result: &JsonValue) -> Option<String> {
    let fields = result
        .as_object()?
        .iter()
        .filter(|(k, _)| k != KEY)
        .cloned()
        .collect();
    Some(hash(obj(vec![
        ("request", s(request_key)),
        ("delivery", JsonValue::Object(fields)),
    ])))
}

pub(crate) fn record_key(
    opts: &Opts,
    base: &Path,
    project: &Path,
    config: &ConfigFile,
    engine: Engine,
    inputs: &Selection,
    result: &JsonValue,
) -> Option<String> {
    let start = opts.one("work-environment")?;
    if environment(base, project).ok()? != start {
        return None;
    }
    delivery_key(&key(start, config, engine, inputs), result)
}

struct Request {
    key: String,
    inputs: Selection,
    engine: Engine,
}

impl Request {
    fn current(base: &Path, project: &Path, opts: &Opts) -> Result<Self, String> {
        let install = Root::open(base)?;
        let raw = install
            .read("config.json", json::MAX_CONTROL_JSON_BYTES)?
            .ok_or("Missing Sky configuration")?;
        let config =
            config::parse_text(std::str::from_utf8(&raw.bytes).map_err(|e| e.to_string())?)?;
        let config = match opts.one("model") {
            Some(model) => config.with_model(model)?,
            None => config,
        };
        let engine = engine::resolve(opts.one("engine"), engine::installed(base).as_deref())?;
        let mut names = super::input_names(project)?;
        names.push("TASK.md".into());
        let inputs = selection::select_with(project, Some(&names), false, &[])?;
        let key = key(&environment(base, project)?, &config, engine, &inputs);
        Ok(Self {
            key,
            inputs,
            engine,
        })
    }
}

fn read_json(root: &Root, name: &str) -> Option<(JsonValue, String)> {
    let file = root.read(name, json::MAX_CONTROL_JSON_BYTES).ok()??;
    let value = json::parse_control(std::str::from_utf8(&file.bytes).ok()?).ok()?;
    Some((value, file.sha256))
}

struct Report {
    id: String,
    path: PathBuf,
    file: FileSnapshot,
}

fn report_name(path: &Path) -> Option<&str> {
    let name = path.file_name()?.to_str()?;
    let id = name.strip_prefix("Result-")?.strip_suffix(".md")?;
    let parts: Vec<_> = id.split('-').collect();
    (parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit())))
    .then_some(name)
}

fn checked_report(
    install: &Root,
    source: &Root,
    base: &Path,
    project: &Path,
    id: &str,
    request: &Request,
) -> Option<Report> {
    let prefix = format!("runs/{id}");
    let (result, _) = read_json(install, &format!("{prefix}/RESULT.json"))?;
    let applied = !cfg!(windows);
    if get_str(&result, KEY)? != delivery_key(&request.key, &result)?
        || get_str(&result, "run_id")? != id
        || get_str(&result, "version")? != VERSION
        || get_str(&result, "status")? != "DONE"
        || get_str(&result, "task_input_sha256")? != request.inputs.files.get("TASK.md")?.sha256
        || ["ok", "submitted"]
            .iter()
            .any(|k| result.get(k).and_then(JsonValue::as_bool) != Some(true))
        || result.get("applied")?.as_bool()? != applied
        || result.get("source_changed_without_apply")?.as_bool()?
    {
        return None;
    }
    let checks = result.get("checks")?.as_array()?;
    if checks.len() != 1
        || get_str(&checks[0], "id")? != "acceptance"
        || !checks[0].get("passed")?.as_bool()?
    {
        return None;
    }
    let path = Path::new(get_str(&result, "report")?);
    let name = report_name(path)?;
    let candidate = base.join(&prefix).join("state/prepared/workspace");
    let expected_path = if applied { project } else { &candidate }.join(name);
    if path != expected_path {
        return None;
    }

    let (selection, _) = read_json(install, &format!("{prefix}/SELECTION.json"))?;
    let baselines: Vec<_> = request.inputs.baselines().into_iter().collect();
    let commands = vec![vec![
        "sky-file-check".into(),
        "markdown".into(),
        name.into(),
    ]];
    if json::stringify(&selection)
        != json::stringify(&contract::selection_document(
            project,
            &baselines,
            "explicit",
            &commands,
            request.engine,
        ))
    {
        return None;
    }
    let (receipt, receipt_sha) =
        read_json(install, &format!("{prefix}/state/VERIFIED-CANDIDATE.json"))?;
    if receipt_sha != get_str(&result, "candidate_receipt_sha256")?
        || get_str(&receipt, "revision")? != get_str(&result, "candidate_revision")?
    {
        return None;
    }
    let files = receipt.get("files")?;
    if files.as_object()?.len() != baselines.len() + 1
        || baselines
            .iter()
            .any(|(name, sha)| get_str(files, name) != Some(sha.as_str()))
    {
        return None;
    }
    let file = if applied {
        source.read(name, selection::MAX_FILE as usize)
    } else {
        install.read(
            &format!("{prefix}/state/prepared/workspace/{name}"),
            selection::MAX_FILE as usize,
        )
    }
    .ok()??;
    if file.sha256 != get_str(files, name)? {
        return None;
    }
    std::str::from_utf8(&file.bytes).ok()?;
    Some(Report {
        id: id.into(),
        path: expected_path,
        file,
    })
}

fn miss(message: &str) -> i32 {
    print_json(&obj(vec![
        ("ok", JsonValue::Bool(false)),
        ("reused", JsonValue::Bool(false)),
        ("model_calls", n(0)),
        ("error", s(message)),
        ("next_step", s("Run work without --reuse for a new report.")),
    ]));
    1
}

pub(super) fn lookup(base: &Path, project: &Path, opts: &Opts) -> Result<i32, String> {
    let request = Request::current(base, project, opts)?;
    let install = Root::open(base)?;
    let source = Root::open(project)?;
    let runs = base.join("runs");
    crate::util::reject_symlink_components(&runs)?;
    let entries = match fs::read_dir(runs) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(miss("No matching verified report."));
        }
        Err(e) => return Err(e.to_string()),
    };
    let mut matched: Option<Report> = None;
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        let Ok(id) = entry.file_name().into_string() else {
            continue;
        };
        if !valid_run_id(&id) {
            continue;
        }
        let Some(report) = checked_report(&install, &source, base, project, &id, &request) else {
            continue;
        };
        if let Some(previous) = &matched {
            if previous.file.sha256 != report.file.sha256 {
                return Ok(miss("Multiple different verified reports match."));
            }
            if previous.id > report.id {
                continue;
            }
        }
        matched = Some(report);
    }
    let Some(first) = matched else {
        return Ok(miss("No matching verified report."));
    };
    // A history scan can outlast a source edit. Re-enumerate the full admitted
    // input set, re-read configuration, then re-open the selected evidence and
    // output through the pinned roots. Return exactly the bytes from this pass.
    let now = Request::current(base, project, opts)?;
    if now.key != request.key || now.inputs.files != request.inputs.files {
        return Ok(miss("Workspace or settings changed during lookup."));
    }
    let Some(report) = checked_report(&install, &source, base, project, &first.id, &now)
        .filter(|report| report.path == first.path && report.file == first.file)
    else {
        return Ok(miss("Verified report changed during lookup."));
    };
    let content = String::from_utf8(report.file.bytes).map_err(|e| e.to_string())?;
    print_json(&obj(vec![
        ("ok", JsonValue::Bool(true)),
        ("status", s("DONE")),
        ("reused", JsonValue::Bool(true)),
        ("model_calls", n(0)),
        ("run_id", s(report.id)),
        ("report", s(report.path.to_string_lossy())),
        ("report_sha256", s(report.file.sha256)),
        ("markdown", s(content)),
    ]));
    Ok(0)
}
