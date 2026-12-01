//! Opt-in two-arm comparison using a dedicated Codex profile and disposable projects.
use super::{Opts, agent, config, engine, guided, unique_id, util};
use sky::json::JsonValue;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const TOKENS: [&str; 3] = ["input_tokens", "output_tokens", "cached_input_tokens"];
const ID: &str = "guided-benchmark";

fn nested<'a>(value: &'a JsonValue, path: &[&str]) -> Option<&'a JsonValue> {
    let mut current = value;
    for &key in path {
        current = current.get(key)?;
    }
    Some(current)
}

fn is_number(value: Option<&JsonValue>) -> bool {
    matches!(value, Some(JsonValue::Number(_)))
}

fn seconds_number(value: f64) -> JsonValue {
    if value != 0.0 && value.abs() < 1e-5 {
        // Match the prior formatter's scientific notation below 1e-5.
        return JsonValue::Number(format!("{value:?}"));
    }
    let mut text = value.to_string();
    if !text.contains('.') && !text.contains('e') && !text.contains('E') {
        // Integral floats retain a decimal point in JSON output.
        text.push_str(".0");
    }
    JsonValue::Number(text)
}

fn usage(log: &Path, successful: bool) -> Result<JsonValue, String> {
    let mut reader = BufReader::new(File::open(log).map_err(|_| "Missing Codex events")?);
    let (mut started, mut completed, mut clean) = (0, 0, successful);
    let (mut counts, mut known) = ([0; 3], [0u64; 3]);
    let mut line = Vec::new();
    loop {
        line.clear();
        if (&mut reader)
            .take(2_000_001)
            .read_until(b'\n', &mut line)
            .map_err(|_| "Cannot read Codex events")?
            == 0
        {
            break;
        }
        if line.len() > 2_000_000 {
            clean = false;
            break;
        }
        let row = std::str::from_utf8(&line)
            .ok()
            .and_then(|text| sky::json::parse_control(text).ok());
        let Some(row) = row else {
            clean = false;
            continue;
        };
        match row.get("type").and_then(JsonValue::as_str) {
            Some("turn.started") => started += 1,
            Some("turn.failed") => clean = false,
            Some("turn.completed") => {
                completed += 1;
                for (i, k) in TOKENS.iter().enumerate() {
                    if let Some(n) = nested(&row, &["usage", *k]).and_then(JsonValue::as_u64) {
                        known[i] = known[i].checked_add(n).ok_or("Token count overflow")?;
                        counts[i] += 1;
                    }
                }
            }
            None => clean = false,
            _ => {}
        }
    }
    let turns = started.max(completed);
    let mut known_tokens = JsonValue::Object(vec![]);
    let mut token_fields = Vec::new();
    let mut input_is_number = false;
    let mut output_is_number = false;
    for (i, k) in TOKENS.iter().enumerate() {
        if counts[i] > 0 {
            util::set_field(&mut known_tokens, k, util::n(known[i]));
        }
        let value = if clean && turns > 0 && counts[i] == turns {
            util::n(known[i])
        } else {
            JsonValue::Null
        };
        if *k == "input_tokens" {
            input_is_number = is_number(Some(&value));
        } else if *k == "output_tokens" {
            output_is_number = is_number(Some(&value));
        }
        token_fields.push((*k, value));
    }
    let state = if input_is_number && output_is_number {
        "complete"
    } else if counts.iter().any(|n| *n > 0) {
        "partial"
    } else {
        "unknown"
    };
    let mut fields = vec![
        ("turns", JsonValue::Number(turns.to_string())),
        ("known_tokens", known_tokens),
    ];
    fields.extend(token_fields);
    fields.push(("state", util::s(state)));
    Ok(util::obj(fields))
}

fn arm(
    bin: &Path,
    home: &Path,
    project: &Path,
    model: &str,
    effort: &str,
    entry: Option<&JsonValue>,
) -> Result<JsonValue, String> {
    let events = project.with_extension("events.jsonl");
    let errors = project.with_extension("stderr.log");
    let mut cmd = Command::new(bin);
    cmd.args([
        "-a",
        "never",
        "exec",
        "--ignore-user-config",
        "--ignore-rules",
        "--ephemeral",
        "--sandbox",
        "workspace-write",
        "--json",
        "--cd",
    ])
    .arg(project)
    .args([
        "-m",
        model,
        "-c",
        &format!("model_reasoning_effort={}", util::s(effort)),
        "-c",
        "features.multi_agent=false",
        "-c",
        "features.multi_agent_v2=false",
    ]);
    let prompt = if let Some(entry) = entry {
        let fields = entry
            .as_object()
            .ok_or("Invalid MCP entry")?
            .iter()
            .map(|(k, v)| format!("{k} = {v}"))
            .collect::<Vec<_>>()
            .join(", ");
        cmd.args(["-c", &format!("mcp_servers.sky={{{fields}}}")]);
        format!(
            "{} Do not edit yourself. Call sky_run once with request_id {ID} and the original task. Return the candidate without applying. No retries or fallback.",
            guided::TASK
        )
    } else {
        format!("{} Edit directly without delegation.", guided::TASK)
    };
    for k in [
        "CODEX_API_KEY",
        "OPENAI_API_KEY",
        "OPENAI_BASE_URL",
        "CODEX_THREAD_ID",
    ] {
        cmd.env_remove(k);
    }
    let started = Instant::now();
    let mut child = cmd
        .arg(prompt)
        .env("CODEX_HOME", home)
        .current_dir(project)
        .stdin(Stdio::null())
        .stdout(File::create_new(&events).map_err(|e| e.to_string())?)
        .stderr(File::create_new(&errors).map_err(|e| e.to_string())?)
        .spawn()
        .map_err(|_| "Cannot start Codex")?;
    let (state, code) = loop {
        if let Some(status) = child.try_wait().map_err(|_| "Cannot wait for Codex")? {
            break ("exited", status.code());
        }
        if started.elapsed() > Duration::from_secs(840)
            || [&events, &errors]
                .iter()
                .any(|p| fs::metadata(p).is_ok_and(|m| m.len() > 32 * 1024 * 1024))
        {
            let _ = child.kill();
            let _ = child.wait();
            break ("interrupted", None);
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let returncode = code
        .map(|code| JsonValue::Number(code.to_string()))
        .unwrap_or(JsonValue::Null);
    let seconds = seconds_number(started.elapsed().as_secs_f64());
    let usage_summary = usage(&events, code == Some(0))?;
    Ok(util::obj(vec![
        ("status", util::s(state)),
        ("returncode", returncode),
        ("seconds", seconds),
        ("usage", usage_summary),
    ]))
}

/// Both projects start with exactly sample.py and Git metadata. The
/// verified candidate contains the same user files without Git metadata.
fn exact_fixture(root: &Path, contents: &[u8], git_project: bool) -> bool {
    if !root.symlink_metadata().is_ok_and(|meta| meta.is_dir()) {
        return false;
    }
    let Ok(items) = fs::read_dir(root) else { return false; };
    let mut sample = false;
    let mut git = false;
    for item in items {
        let Ok(item) = item else { return false; };
        let Ok(kind) = item.file_type() else { return false; };
        if item.file_name() == "sample.py" && kind.is_file() {
            sample = item.metadata().is_ok_and(|m| m.len() == contents.len() as u64)
                && fs::read(item.path()).is_ok_and(|bytes| bytes == contents);
        } else if item.file_name() == ".git" && git_project && kind.is_dir() {
            git = true;
        } else {
            return false;
        }
    }
    sample && (git == git_project)
}

/// Same set the core model configuration parser accepts
/// (`model_client::Config::parse`); rejected before any model-backed arm starts.
const EFFORTS: [&str; 7] = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];

pub fn run(base: &Path, opts: &Opts) -> Result<i32, String> {
    if let Some(effort) = opts.one("reasoning-effort") {
        if !EFFORTS.contains(&effort) {
            return Err(format!(
                "Invalid reasoning effort; use one of {}",
                EFFORTS.join(", ")
            ));
        }
    }
    if opts.one("against") != Some("codex") || !opts.flag("allow-model-calls") {
        return Err(
            "Use --against codex --allow-model-calls: two Codex runs and up to one Sky job".into(),
        );
    }
    let home = PathBuf::from(
        opts.one("codex-home")
            .ok_or("Supply a dedicated signed-in --codex-home")?,
    )
    .canonicalize()
    .map_err(|_| "Missing benchmark home")?;
    let personal = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .map(|v| PathBuf::from(v).join(".codex"));
    if personal.and_then(|p| p.canonicalize().ok()) == Some(home.clone())
        || ["skills", "AGENTS.md", "AGENTS.override.md"]
            .iter()
            .any(|p| home.join(p).symlink_metadata().is_ok())
    {
        return Err("Choose a dedicated Codex profile without custom instructions".into());
    }
    if util::get_str(
        &util::read_json(&home.join("auth.json"), 2_000_000)?,
        "auth_mode",
    ) != Some("chatgpt")
    {
        return Err("Codex must use file-backed ChatGPT sign-in".into());
    }
    let bin = opts
        .one("codex-bin")
        .map(PathBuf::from)
        .or_else(|| engine::find_executable(if cfg!(windows) { "codex.exe" } else { "codex" }))
        .ok_or("Missing Codex CLI")?
        .canonicalize()
        .map_err(|_| "Invalid Codex executable")?;
    if cfg!(windows) && bin.extension().and_then(|s| s.to_str()) != Some("exe") {
        return Err("Use native codex.exe, not a shell script".into());
    }
    let model = opts.one("model").ok_or("Specify --model for both arms")?;
    let effort = opts.one("reasoning-effort").unwrap_or("medium");
    let base = base.canonicalize().map_err(|e| e.to_string())?;
    let cfg = config::load(&base)?;
    let engine = engine::resolve(opts.one("engine"), engine::installed(&base).as_deref())?;
    let root = base
        .parent()
        .ok_or("Invalid installation")?
        .join(format!("sky-benchmark-{}", unique_id()));
    util::ensure_dir(&root, 0o700)?;
    let solo = root.join("codex");
    let team = root.join("codex-sky");
    for project in [&solo, &team] {
        util::ensure_dir(project, 0o700)?;
        util::write_new(&project.join("sample.py"), guided::SAMPLE.as_bytes(), 0o600)?;
        if !Command::new("git")
            .args(["-c", "init.templateDir=", "init", "--quiet"])
            .current_dir(project)
            .stdin(Stdio::null())
            .status()
            .map_err(|_| "Missing git")?
            .success()
        {
            return Err("Cannot initialize fixture".into());
        }
    }
    let mut scope = Opts::default();
    scope.flags.insert("scoped".into());
    for (k, v) in [
        ("project", team.to_str().ok_or("Invalid project")?),
        ("write", "sample.py"),
        ("check", &guided::check()),
        ("max-jobs", "1"),
        ("max-parallel", "1"),
        ("engine", engine.name()),
    ] {
        scope.values.insert(k.into(), vec![v.to_owned()]);
    }
    let reg = agent::init(&base, &scope)?;
    guided::call(&base, &reg, "sky_policy", util::obj(vec![]))?;
    let entry: JsonValue = sky::json::parse_control(&sky::json::stringify(
        reg.get("mcp").ok_or("Invalid registration")?,
    ))
    .map_err(|_| "Invalid MCP registration")?;
    eprintln!("Benchmark evidence: {}", root.display());
    let mut a = arm(&bin, &home, &solo, model, effort, None)?;
    let solo_accepted = a.get("returncode").and_then(JsonValue::as_i64) == Some(0)
        && exact_fixture(&solo, b"VALUE = 7\n", true);
    util::set_field(&mut a, "accepted", JsonValue::Bool(solo_accepted));
    let mut b = arm(&bin, &home, &team, model, effort, Some(&entry))?;
    let final_record = guided::call(
        &base,
        &reg,
        "sky_result",
        util::obj(vec![("request_id", util::s(ID))]),
    )
    .ok()
    .and_then(|v| sky::json::parse_control(&sky::json::stringify(&v)).ok())
    .unwrap_or(JsonValue::Null);
    let missing = JsonValue::Null;
    let details = final_record
        .get("final")
        .and_then(|value| value.get("result"))
        .unwrap_or(&missing);
    let team_accepted = b.get("returncode").and_then(JsonValue::as_i64) == Some(0)
        && final_record.get("state").and_then(JsonValue::as_str) == Some("SUCCEEDED")
        && details
            .get("candidate_receipt_sha256")
            .and_then(JsonValue::as_str)
            .is_some()
        && exact_fixture(&team, guided::SAMPLE.as_bytes(), true)
        && details
            .get("candidate")
            .and_then(JsonValue::as_str)
            .is_some_and(|p| exact_fixture(Path::new(p), b"VALUE = 7\n", false));
    util::set_field(&mut b, "accepted", JsonValue::Bool(team_accepted));
    util::set_field(
        &mut b,
        "worker_usage",
        details.get("usage").cloned().unwrap_or(JsonValue::Null),
    );
    util::set_field(
        &mut b,
        "worker_state",
        final_record
            .get("state")
            .cloned()
            .unwrap_or(JsonValue::Null),
    );
    let passed = a.get("accepted").and_then(JsonValue::as_bool) == Some(true)
        && b.get("accepted").and_then(JsonValue::as_bool) == Some(true);
    let mut combined_tokens = JsonValue::Object(vec![]);
    let mut delta = JsonValue::Object(vec![]);
    for k in TOKENS {
        let combined = if nested(&b, &["usage", "state"]).and_then(JsonValue::as_str)
            == Some("complete")
            && nested(details, &["usage", "state"]).and_then(JsonValue::as_str)
                == Some("complete")
        {
            nested(&b, &["usage", k])
                .and_then(JsonValue::as_u64)
                .zip(nested(details, &["usage", k]).and_then(JsonValue::as_u64))
                .and_then(|(x, y)| x.checked_add(y))
        } else {
            None
        };
        util::set_field(
            &mut combined_tokens,
            k,
            combined.map(util::n).unwrap_or(JsonValue::Null),
        );
        if let Some((x, y)) = combined.zip(nested(&a, &["usage", k]).and_then(JsonValue::as_u64)) {
            util::set_field(
                &mut delta,
                k,
                JsonValue::Number((i128::from(x) - i128::from(y)).to_string()),
            );
        }
    }
    util::set_field(&mut b, "combined_tokens", combined_tokens);
    let delta_complete =
        is_number(delta.get("input_tokens")) && is_number(delta.get("output_tokens"));
    let sky_minus_codex_tokens = if passed && delta_complete {
        delta
    } else {
        JsonValue::Null
    };
    let report = util::obj(vec![
        ("schema", util::n(1)),
        ("task", util::s("value-assignment-exact-v1")),
        ("codex_delivery", util::s("edited_project")),
        ("sky_delivery", util::s("verified_candidate")),
        ("sky_version", util::s(super::VERSION)),
        ("codex_model_requested", util::s(model)),
        ("codex_reasoning_effort", util::s(effort)),
        ("worker_model_configured", util::s(cfg.model.clone())),
        (
            "worker_reasoning_effort",
            util::s(cfg.reasoning_effort.clone()),
        ),
        ("codex", a),
        ("codex_sky", b),
        ("sky_minus_codex_tokens", sky_minus_codex_tokens),
        ("billing_estimate", JsonValue::Null),
        ("automatic_retries", util::n(0)),
    ]);
    util::write_new(
        &root.join("BENCHMARK.json"),
        sky::json::stringify(&report).as_bytes(),
        0o600,
    )?;
    println!("{report}");
    Ok(if passed { 0 } else { 2 })
}

#[cfg(test)]
mod audit_grading_tests {
    use super::*;
    #[test]
    fn checks_entire_fixed_fixture_for_solo_parent_and_candidate() {
        for git_project in [true, false] {
            let dir = util::TempDir::new().unwrap();
            if git_project { fs::create_dir(dir.path().join(".git")).unwrap(); }
            fs::write(dir.path().join("sample.py"), b"value").unwrap();
            assert!(exact_fixture(dir.path(), b"value", git_project));
            assert!(!exact_fixture(dir.path(), b"other", git_project));
            for extra in ["extra.txt", ".hidden"] {
                fs::write(dir.path().join(extra), b"").unwrap();
                assert!(!exact_fixture(dir.path(), b"value", git_project));
                fs::remove_file(dir.path().join(extra)).unwrap();
            }
            fs::create_dir(dir.path().join("artifacts")).unwrap();
            assert!(!exact_fixture(dir.path(), b"value", git_project));
        }
    }
}
