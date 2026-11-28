//! Opt-in two-arm comparison using a dedicated Codex profile and disposable projects.
use super::{Opts, agent, config, engine, guided, unique_id, util};
use serde_json::{Value, json};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const TOKENS: [&str; 3] = ["input_tokens", "output_tokens", "cached_input_tokens"];
const ID: &str = "guided-benchmark";

fn usage(log: &Path, successful: bool) -> Result<Value, String> {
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
        let Ok(row) = serde_json::from_slice::<Value>(&line) else {
            clean = false;
            continue;
        };
        match row["type"].as_str() {
            Some("turn.started") => started += 1,
            Some("turn.failed") => clean = false,
            Some("turn.completed") => {
                completed += 1;
                for (i, k) in TOKENS.iter().enumerate() {
                    if let Some(n) = row["usage"][k].as_u64() {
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
    let mut value = json!({"turns":turns,"known_tokens":{}});
    for (i, k) in TOKENS.iter().enumerate() {
        if counts[i] > 0 {
            value["known_tokens"][k] = json!(known[i]);
        }
        value[k] = if clean && turns > 0 && counts[i] == turns {
            json!(known[i])
        } else {
            Value::Null
        };
    }
    value["state"] = json!(if value["input_tokens"].is_number()
        && value["output_tokens"].is_number()
    {
        "complete"
    } else if counts.iter().any(|n| *n > 0) {
        "partial"
    } else {
        "unknown"
    });
    Ok(value)
}

fn arm(
    bin: &Path,
    home: &Path,
    project: &Path,
    model: &str,
    effort: &str,
    entry: Option<&Value>,
) -> Result<Value, String> {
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
        &format!("model_reasoning_effort={}", json!(effort)),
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
    Ok(
        json!({"status":state,"returncode":code,"seconds":started.elapsed().as_secs_f64(),"usage":usage(&events,code==Some(0))?}),
    )
}

pub fn run(base: &Path, opts: &Opts) -> Result<i32, String> {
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
    guided::call(&reg, "sky_policy", util::obj(vec![]))?;
    let entry: Value = serde_json::from_str(&sky::json::stringify(
        reg.get("mcp").ok_or("Invalid registration")?,
    ))
    .map_err(|_| "Invalid MCP registration")?;
    eprintln!("Benchmark evidence: {}", root.display());
    let mut a = arm(&bin, &home, &solo, model, effort, None)?;
    a["accepted"] = json!(
        a["returncode"] == 0
            && fs::read(solo.join("sample.py")).is_ok_and(|v| v == b"VALUE = 7\n")
            && fs::read_dir(&solo).map_err(|e| e.to_string())?.count() == 2
    );
    let mut b = arm(&bin, &home, &team, model, effort, Some(&entry))?;
    let final_record = guided::call(
        &reg,
        "sky_result",
        util::obj(vec![("request_id", util::s(ID))]),
    )
    .ok()
    .and_then(|v| serde_json::from_str::<Value>(&sky::json::stringify(&v)).ok())
    .unwrap_or(Value::Null);
    let details = &final_record["final"]["result"];
    b["accepted"] = json!(
        b["returncode"] == 0
            && final_record["state"] == "SUCCEEDED"
            && details["candidate_receipt_sha256"].is_string()
            && fs::read(team.join("sample.py")).is_ok_and(|v| v == guided::SAMPLE.as_bytes())
            && details["candidate"]
                .as_str()
                .and_then(|p| fs::read(Path::new(p).join("sample.py")).ok())
                .is_some_and(|v| v == b"VALUE = 7\n")
    );
    b["worker_usage"] = details["usage"].clone();
    b["worker_state"] = final_record["state"].clone();
    let passed = a["accepted"] == true && b["accepted"] == true;
    let mut delta = json!({});
    for k in TOKENS {
        let combined =
            if b["usage"]["state"] == "complete" && details["usage"]["state"] == "complete" {
                b["usage"][k]
                    .as_u64()
                    .zip(details["usage"][k].as_u64())
                    .and_then(|(x, y)| x.checked_add(y))
            } else {
                None
            };
        b["combined_tokens"][k] = json!(combined);
        if let Some((x, y)) = combined.zip(a["usage"][k].as_u64()) {
            delta[k] = json!(i128::from(x) - i128::from(y));
        }
    }
    let report = json!({"schema":1,"task":"value-assignment-exact-v1","sky_version":super::VERSION,"codex_model_requested":model,
        "codex_reasoning_effort":effort,"worker_model_configured":cfg.model,"worker_reasoning_effort":cfg.reasoning_effort,"codex":a,"codex_sky":b,
        "sky_minus_codex_tokens":if passed&&delta["input_tokens"].is_number()&&delta["output_tokens"].is_number(){delta}else{Value::Null},
        "billing_estimate":null,"automatic_retries":0});
    util::write_new(
        &root.join("BENCHMARK.json"),
        report.to_string().as_bytes(),
        0o600,
    )?;
    println!("{report}");
    Ok(if passed { 0 } else { 2 })
}
