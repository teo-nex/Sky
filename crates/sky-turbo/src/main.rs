mod ast_edit;
mod bench;
mod chatgpt;
mod checks;
mod compress;
mod context;
mod contract;
mod mcp;
mod provider;
mod store;
mod types;
mod warm_py;
mod worker;
mod workspace;

use crate::bench::{format_bench_summary, run_ab_benchmark};
use crate::mcp::handle_mcp_line;
use crate::provider::HttpGateway;
use crate::store::{init_store, list_receipts, load_receipt};
use crate::types::{Contract, ProviderConfig, SKY_TURBO_VERSION};
use crate::worker::execute_delegation;
use crate::workspace::{Workspace, apply_candidate};
use serde_json::json;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

fn default_base_dir() -> PathBuf {
    if let Ok(v) = std::env::var("SKY_TURBO_HOME")
        && !v.is_empty()
    {
        return PathBuf::from(v);
    }
    if let Ok(h) = std::env::var("HOME")
        && !h.is_empty()
    {
        return PathBuf::from(h).join(".sky-turbo");
    }
    PathBuf::from(".sky-turbo")
}

fn load_provider_for_base(base_dir: &Path) -> ProviderConfig {
    let mut cfg = ProviderConfig::default();

    // Load config.json from base_dir if present (compatible with sky-rs config.json)
    let cfg_path = base_dir.join("config.json");
    if let Ok(raw) = std::fs::read_to_string(&cfg_path)
        && let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw)
    {
        if let Some(p) = v.get("provider").and_then(|x| x.as_str()) {
            cfg.kind = p.to_string();
        }
        if let Some(m) = v.get("model").and_then(|x| x.as_str()) {
            cfg.model = m.to_string();
        }
        if let Some(u) = v.get("base_url").and_then(|x| x.as_str()) {
            cfg.base_url = u.to_string();
        }
        if let Some(k) = v.get("api_key").and_then(|x| x.as_str()) {
            cfg.api_key = k.to_string();
        }
        if let Some(r) = v.get("reasoning_effort").and_then(|x| x.as_str()) {
            cfg.reasoning_effort = r.to_string();
        }
        if let Some(t) = v.get("max_output_tokens").and_then(|x| x.as_u64()) {
            cfg.max_output_tokens = t;
        }
    }

    // Environment overrides
    if let Ok(kind) = std::env::var("SKY_PROVIDER")
        && !kind.is_empty()
    {
        cfg.kind = kind;
    }
    if cfg.kind == "anthropic" && cfg.base_url.contains("api.openai.com") {
        cfg.base_url = "https://api.anthropic.com/v1".into();
        if cfg.model == "gpt-4.1-mini" {
            cfg.model = "claude-sonnet-4-5".into();
        }
    }
    if let Ok(u) = std::env::var("SKY_BASE_URL")
        && !u.is_empty()
    {
        cfg.base_url = u;
    }
    if let Ok(m) = std::env::var("SKY_MODEL")
        && !m.is_empty()
    {
        cfg.model = m;
    }
    if let Ok(r) = std::env::var("SKY_REASONING_EFFORT")
        && !r.is_empty()
    {
        cfg.reasoning_effort = r;
    }
    if let Ok(k) = std::env::var("SKY_API_KEY")
        .or_else(|_| std::env::var("OPENAI_API_KEY"))
        .or_else(|_| std::env::var("ANTHROPIC_API_KEY"))
    {
        cfg.api_key = k;
    }
    if cfg.kind == "chatgpt" || crate::chatgpt::session_file_path(base_dir).exists() {
        cfg.chatgpt_base_dir = base_dir.display().to_string();
    }
    cfg.prompt_cache_key = "sky-turbo-v1".into();
    cfg
}

fn print_help() {
    println!(
        "sky-turbo {SKY_TURBO_VERSION} — High-speed, low-cost Sky Core in Rust\n\n\
         Commands:\n\
           doctor [--base DIR]            Verify store, sandbox, and ChatGPT/API session (JSON)\n\
           setup --chatgpt-from DIR [--model M] [--reasoning-effort E]\n\
           agent-config [--codex]         Print drop-in MCP config for Codex / stdio clients\n\
           run --project DIR --request-id ID --task TEXT [--write F] [--create F] [--read F] [--check-input F] --check CMD [--return-file F] [--apply] [--sandbox] [--auto-context] [--base DIR] [--no-turbo] [--no-cache]\n\
           serve [--base DIR]             Run stdio JSON-RPC 2.0 MCP server\n\
           receipt --project DIR --request-id ID\n\
           list [--limit N]\n\
           bench                          Run local A/B cost & speed benchmark\n\
           version                        Print version"
    );
}

fn run_doctor(base_dir: &Path, db_path: &Path, provider: &ProviderConfig) -> ExitCode {
    let ok = init_store(db_path).is_ok();
    let chatgpt_session = crate::chatgpt::session_file_path(base_dir).exists();
    let out = json!({
        "ok": ok,
        "version": SKY_TURBO_VERSION,
        "base": base_dir.display().to_string(),
        "store": db_path.display().to_string(),
        "provider": provider.kind,
        "model": provider.model,
        "reasoning_effort": provider.reasoning_effort,
        "chatgpt_session_present": chatgpt_session,
        "api_key_configured": !provider.api_key.is_empty(),
        "checks_engine": if cfg!(target_os = "macos") { "native-macos-sandbox+host" } else { "host-sh" },
        "compute_tool": "python3-sandboxed",
        "cache": "blake3-sqlite-wal+static-prefix-kv"
    });
    println!("{out}");
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn run_setup(args: &[String], base_dir: &Path) -> ExitCode {
    let mut from_dir = String::new();
    let mut provider = "chatgpt".to_string();
    let mut base_url = String::new();
    let mut api_key = String::new();
    let mut model = "gpt-6-luna".to_string();
    let mut reasoning_effort = "high".to_string();
    let mut i = 1;
    while i + 1 < args.len() {
        match args[i].as_str() {
            "--chatgpt-from" => from_dir = args[i + 1].clone(),
            "--provider" => provider = args[i + 1].clone(),
            "--base-url" => base_url = args[i + 1].clone(),
            "--api-key" => api_key = args[i + 1].clone(),
            "--model" => model = args[i + 1].clone(),
            "--reasoning-effort" => reasoning_effort = args[i + 1].clone(),
            _ => {}
        }
        i += 2;
    }
    if let Err(e) = std::fs::create_dir_all(base_dir.join("auth")) {
        eprintln!("mkdir failed: {e}");
        return ExitCode::FAILURE;
    }
    if !from_dir.is_empty() {
        let src = Path::new(&from_dir).join("auth").join("chatgpt.json");
        let dst = base_dir.join("auth").join("chatgpt.json");
        if let Err(e) = std::fs::copy(&src, &dst) {
            eprintln!(
                "failed to import ChatGPT session from '{}': {e}",
                src.display()
            );
            return ExitCode::FAILURE;
        }
    }
    let mut cfg = json!({
        "provider": provider,
        "model": model,
        "reasoning_effort": reasoning_effort,
        "max_output_tokens": 12000
    });
    if !base_url.is_empty() {
        cfg["base_url"] = json!(base_url);
    }
    if !api_key.is_empty() {
        cfg["api_key"] = json!(api_key);
    }
    if let Err(e) = std::fs::write(
        base_dir.join("config.json"),
        serde_json::to_string_pretty(&cfg).unwrap(),
    ) {
        eprintln!("write config.json failed: {e}");
        return ExitCode::FAILURE;
    }
    println!(
        "{}",
        json!({"ok": true, "base": base_dir.display().to_string(), "provider": provider, "model": model, "reasoning_effort": reasoning_effort})
    );
    ExitCode::SUCCESS
}

fn run_agent_config(args: &[String], base_dir: &Path) -> ExitCode {
    let exe = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "sky-turbo".into());
    let base_s = base_dir.display().to_string();
    let codex_toml = format!(
        "[mcp_servers.sky]\ncommand = \"{exe}\"\nargs = [\"serve\", \"--base\", \"{base_s}\"]\n"
    );
    let wants_codex = args.iter().any(|a| a == "--codex");
    let out = json!({
        "ok": true,
        "mcp": {
            "command": exe,
            "args": ["serve", "--base", base_s]
        },
        "codex_toml": codex_toml,
        "codex_hint": if wants_codex { "Add codex_toml to ~/.codex/config.toml" } else { "Pass --codex for Codex instructions" }
    });
    println!("{}", serde_json::to_string_pretty(&out).unwrap());
    ExitCode::SUCCESS
}

fn run_serve(provider: &ProviderConfig, runs_root: &Path, db_path: &Path) -> ExitCode {
    let stdin = io::stdin();
    let mut stdout = io::stdout();
    let gw = HttpGateway;
    for line in stdin.lock().lines() {
        let Ok(line) = line else {
            break;
        };
        if let Some(reply) = handle_mcp_line(&line, provider, runs_root, db_path, &gw)
            && writeln!(stdout, "{reply}").is_err()
        {
            return ExitCode::FAILURE;
        }
        let _ = stdout.flush();
    }
    ExitCode::SUCCESS
}

fn run_delegate_cli(
    args: &[String],
    provider: &ProviderConfig,
    runs_root: &Path,
    db_path: &Path,
) -> ExitCode {
    let mut contract = Contract {
        request_id: "cli-run".into(),
        ..Contract::default()
    };
    let mut apply_after = false;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--apply" => {
                apply_after = true;
                i += 1;
            }
            "--no-turbo" => {
                contract.turbo_mode = false;
                i += 1;
            }
            "--no-cache" => {
                contract.enable_cache = false;
                i += 1;
            }
            "--sandbox" => {
                contract.enable_sandbox = true;
                i += 1;
            }
            "--auto-context" => {
                contract.auto_context = true;
                i += 1;
            }
            "--auto-checks" => {
                contract.auto_checks = true;
                i += 1;
            }
            flag if i + 1 < args.len() => {
                let val = args[i + 1].clone();
                match flag {
                    "--project" => contract.project = val,
                    "--request-id" => contract.request_id = val,
                    "--task" => contract.task = val,
                    "--read" => contract.read_paths.push(val),
                    "--check-input" => contract.check_inputs.push(val),
                    "--write" => contract.write_paths.push(val),
                    "--create" => contract.create_paths.push(val),
                    "--check" => contract.checks.push(val),
                    "--return-file" => contract.return_file = Some(val),
                    "--scope-dir" => contract.scope_dir = Some(val),
                    "--query" => contract.query = Some(val),
                    _ => {}
                }
                i += 2;
            }
            _ => i += 1,
        }
    }

    let gw = HttpGateway;
    match execute_delegation(&contract, provider, runs_root, db_path, &gw) {
        Ok(rec) => {
            if apply_after && rec.state == "SUCCEEDED" {
                let ws = Workspace {
                    project_dir: PathBuf::from(&rec.project),
                    candidate_dir: PathBuf::from(&rec.candidate_dir),
                    contract,
                };
                if let Err(e) = apply_candidate(&ws) {
                    eprintln!("apply failed: {e}");
                    return ExitCode::FAILURE;
                }
            }
            println!("{}", serde_json::to_string(&rec).unwrap_or_default());
            if rec.state == "SUCCEEDED" {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(e) => {
            println!("{}", json!({"error": e.code(), "message": e.to_string()}));
            ExitCode::FAILURE
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || matches!(args[0].as_str(), "--help" | "-h" | "help") {
        print_help();
        return ExitCode::SUCCESS;
    }
    if matches!(args[0].as_str(), "version" | "--version" | "-V") {
        println!("sky-turbo {SKY_TURBO_VERSION}");
        return ExitCode::SUCCESS;
    }

    let mut base_dir = default_base_dir();
    let mut i = 1;
    while i + 1 < args.len() {
        if args[i] == "--base" {
            base_dir = PathBuf::from(&args[i + 1]);
            i += 2;
        } else {
            i += 1;
        }
    }
    let runs_root = base_dir.join("runs");
    let db_path = base_dir.join("sky.db");
    let provider = load_provider_for_base(&base_dir);

    match args[0].as_str() {
        "doctor" => run_doctor(&base_dir, &db_path, &provider),
        "setup" => run_setup(&args, &base_dir),
        "agent-config" => run_agent_config(&args, &base_dir),
        "serve" => run_serve(&provider, &runs_root, &db_path),
        "run" => run_delegate_cli(&args, &provider, &runs_root, &db_path),
        "receipt" => {
            let mut project = "";
            let mut req_id = "";
            let mut i = 1;
            while i + 1 < args.len() {
                if args[i] == "--project" {
                    project = &args[i + 1];
                } else if args[i] == "--request-id" {
                    req_id = &args[i + 1];
                }
                i += 2;
            }
            match load_receipt(&db_path, project, req_id) {
                Ok(Some(r)) => {
                    println!("{}", serde_json::to_string(&r).unwrap_or_default());
                    ExitCode::SUCCESS
                }
                _ => {
                    println!("{{\"error\":\"NOT_FOUND\"}}");
                    ExitCode::FAILURE
                }
            }
        }
        "list" => {
            let mut limit = 20usize;
            if args.len() >= 3 && args[1] == "--limit" {
                limit = args[2].parse().unwrap_or(20);
            }
            match list_receipts(&db_path, limit) {
                Ok(rows) => {
                    println!("{}", serde_json::to_string(&rows).unwrap_or_default());
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("{e}");
                    ExitCode::FAILURE
                }
            }
        }
        "bench" => match run_ab_benchmark() {
            Ok(rows) => {
                print!("{}", format_bench_summary(&rows));
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("bench failed: {e}");
                ExitCode::FAILURE
            }
        },
        other => {
            eprintln!("unknown command '{other}' (run 'sky-turbo --help')");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compress::{compress_to_skeleton, distill_check_output, strip_ansi};
    use crate::contract::{security_name_fold, sha256_hex, validate_contract, validate_rel_path};
    use crate::provider::{ModelTurnResponse, ScriptedGateway, ToolCall, parse_openai_response};
    use std::fs;

    #[test]
    fn sha256_and_security_fold() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(security_name_fold("Straße"), "strasse");
        assert_eq!(security_name_fold("ﬁle.PY"), "file.py");
    }

    #[test]
    fn contract_rejects_traversal_and_case_collision() {
        assert!(validate_rel_path("../etc/passwd").is_err());
        assert!(validate_rel_path("/abs/path").is_err());
        let bad = Contract {
            project: "/tmp/demo".into(),
            request_id: "r1".into(),
            task: "test".into(),
            write_paths: vec!["Foo.py".into()],
            create_paths: vec!["foo.py".into()],
            checks: vec!["true".into()],
            ..Contract::default()
        };
        assert!(validate_contract(&bad).is_err());
    }

    #[test]
    fn compressor_and_distiller_work() {
        assert_eq!(strip_ansi("\x1b[31mFAIL\x1b[0m"), "FAIL");
        let mut src = String::from("import os\n\n");
        for i in 0..25 {
            src.push_str(&format!("def fn_{i}(x: int, weight: float) -> float:\n"));
            for j in 0..6 {
                src.push_str(&format!(
                    "    accumulator_{j} = (x + {j}) * weight + 0.00125\n"
                ));
            }
            src.push_str("    return accumulator_5\n\n");
        }
        let skel = compress_to_skeleton("big.py", &src);
        assert!(skel.contains("def fn_0("));
        assert!(skel.len() * 10 < src.len() * 4);

        let mut log = String::new();
        for i in 0..100 {
            log.push_str(&format!("\x1b[32mPASS\x1b[0m test_{i} ok\n"));
        }
        log.push_str("\x1b[31mFAIL\x1b[0m AssertionError: expected 42\n");
        let dist = distill_check_output(&log, "");
        assert!(dist.contains("AssertionError: expected 42"));
        assert!(!dist.contains("\x1b["));
    }

    #[test]
    fn sse_openai_parser_handles_chatgpt_bridge() {
        let sse = "data: {\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"\",\"tool_calls\":[{\"id\":\"c1\",\"type\":\"function\",\"function\":{\"name\":\"compute_and_verify\",\"arguments\":\"{\\\"code\\\":\\\"print(42)\\\",\\\"path\\\":\\\"ans.txt\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\ndata: {\"choices\":[],\"usage\":{\"input_tokens\":310,\"output_tokens\":40,\"input_tokens_details\":{\"cached_tokens\":128}}}\n\ndata: [DONE]\n\n";
        let resp = parse_openai_response(sse).unwrap();
        assert_eq!(resp.tool_calls.len(), 1);
        assert_eq!(resp.tool_calls[0].name, "compute_and_verify");
        assert_eq!(resp.usage.input_tokens, 310);
        assert_eq!(resp.usage.cached_input_tokens, 128);
    }

    #[test]
    fn fused_compute_and_verify_completes_in_1_turn() {
        let base =
            std::env::temp_dir().join(format!("sky-turbo-test-compute-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let proj = base.join("project");
        let runs = base.join("runs");
        let db = base.join("sky.db");
        fs::create_dir_all(&proj).unwrap();

        let gw = ScriptedGateway::new(vec![ModelTurnResponse {
            content: "Computing exact answer".into(),
            tool_calls: vec![ToolCall {
                id: "t1".into(),
                name: "compute_and_verify".into(),
                arguments_json: r#"{"code":"import json; print(json.dumps({'ans': 6 * 7}))","path":"answer.txt","summary":"computed 42"}"#.into(),
            }],
            finish_reason: "tool_calls".into(),
            ..ModelTurnResponse::default()
        }]);

        let c = Contract {
            project: proj.display().to_string(),
            request_id: "compute-1".into(),
            task: "Compute 6*7".into(),
            create_paths: vec!["answer.txt".into()],
            checks: vec![r#"python3 -B -c "import json, pathlib; assert json.loads(pathlib.Path('answer.txt').read_text()) == {'ans': 42}""#.into()],
            return_file: Some("answer.txt".into()),
            ..Contract::default()
        };

        let rec = execute_delegation(&c, &ProviderConfig::default(), &runs, &db, &gw).unwrap();
        assert_eq!(rec.state, "SUCCEEDED");
        assert_eq!(rec.usage.turns, 1);
        assert!(rec.verified_artifact.is_some());

        // Repeat hits BLAKE3 cache at 0 turns!
        let rec2 = execute_delegation(&c, &ProviderConfig::default(), &runs, &db, &gw).unwrap();
        assert_eq!(rec2.state, "SUCCEEDED");
        assert!(rec2.usage.cache_hit);
        assert_eq!(rec2.usage.turns, 0);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn ab_benchmark_passes_and_proves_savings() {
        let rows = run_ab_benchmark().unwrap();
        assert_eq!(rows.len(), 5);
        let base_toks: u64 = rows.iter().map(|r| r.base_tokens).sum();
        let turbo_toks: u64 = rows.iter().map(|r| r.turbo_tokens).sum();
        assert!(turbo_toks * 3 < base_toks);
    }

    #[test]
    fn auto_context_discovers_python_and_rust_imports() {
        let base = std::env::temp_dir().join(format!("sky-turbo-ctx-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("src")).unwrap();
        fs::write(base.join("app.py"), "from helper import calc\n").unwrap();
        fs::write(base.join("helper.py"), "def calc(x): return x + 1\n").unwrap();
        fs::write(base.join("src/main.rs"), "use crate::util::run;\n").unwrap();
        fs::write(base.join("src/util.rs"), "pub fn run() {}\n").unwrap();

        let found = crate::context::discover_auto_context(
            &base,
            &["app.py".into(), "src/main.rs".into()],
            &[],
            8,
        );
        assert!(found.contains(&"helper.py".to_string()));
        assert!(found.contains(&"src/util.rs".to_string()));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn native_responses_sse_parser_extracts_tool_and_cache_usage() {
        let sse = "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"output\":[{\"type\":\"function_call\",\"call_id\":\"fc_1\",\"name\":\"compute_and_verify\",\"arguments\":\"{\\\"code\\\":\\\"print(1)\\\",\\\"path\\\":\\\"a.txt\\\"}\"}],\"usage\":{\"input_tokens\":512,\"output_tokens\":48,\"input_tokens_details\":{\"cached_tokens\":384}}}}\n\n";
        let resp = crate::chatgpt::parse_responses_sse(sse.as_bytes()).unwrap();
        assert_eq!(resp.tool_calls.len(), 1);
        assert_eq!(resp.tool_calls[0].name, "compute_and_verify");
        assert_eq!(resp.usage.input_tokens, 512);
        assert_eq!(resp.usage.cached_input_tokens, 384);
        assert_eq!(resp.usage.output_tokens, 48);
    }

    #[test]
    fn zero_search_inline_diff_sky_apply_and_batch_mcp_work_end_to_end() {
        let base =
            std::env::temp_dir().join(format!("sky-turbo-e2e-parent-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let proj = base.join("project");
        let runs = base.join("runs");
        let db = base.join("sky.db");
        fs::create_dir_all(&proj).unwrap();
        fs::write(
            proj.join("billing.py"),
            "def total_cents(price, qty):\n    return price * qty + 1\n",
        )
        .unwrap();
        fs::write(
            proj.join("test_billing.py"),
            "import unittest\nfrom billing import total_cents\nclass T(unittest.TestCase):\n    def test_ok(self):\n        self.assertEqual(total_cents(10, 4), 40)\n",
        )
        .unwrap();

        let gw = ScriptedGateway::new(vec![ModelTurnResponse {
            content: "Fixing billing.py".into(),
            tool_calls: vec![ToolCall {
                id: "b1".into(),
                name: "batch_edit_verify".into(),
                arguments_json: r#"{"edits":[{"path":"billing.py","target":"price * qty + 1","replacement":"price * qty"}],"summary":"fixed off-by-one"}"#.into(),
            }],
            finish_reason: "tool_calls".into(),
            ..ModelTurnResponse::default()
        }]);

        // Parent passes ONLY scope_dir + query — 0 filenames, 0 checks!
        let req = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "sky_delegate",
                "arguments": {
                    "project": proj.display().to_string(),
                    "request_id": "zero-search-1",
                    "task": "Fix total_cents off-by-one bug",
                    "scope_dir": ".",
                    "query": "total_cents",
                    "auto_checks": true
                }
            }
        });
        let reply = handle_mcp_line(
            &req.to_string(),
            &ProviderConfig::default(),
            &runs,
            &db,
            &gw,
        )
        .unwrap();
        let v: serde_json::Value = serde_json::from_str(&reply).unwrap();
        let rec: serde_json::Value =
            serde_json::from_str(v["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(rec["state"].as_str().unwrap(), "SUCCEEDED");
        let diff = rec["unified_diff"].as_str().unwrap();
        assert!(diff.contains("--- a/billing.py"));
        assert!(diff.contains("-    return price * qty + 1"));
        assert!(diff.contains("+    return price * qty"));
        let token = rec["apply_token"].as_str().unwrap();

        // Source untouched before sky_apply
        assert!(
            fs::read_to_string(proj.join("billing.py"))
                .unwrap()
                .contains("+ 1")
        );

        // Apply via MCP sky_apply using apply_token (0 extra read turns!)
        let apply_req = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "sky_apply",
                "arguments": {
                    "project": proj.display().to_string(),
                    "request_id": "zero-search-1",
                    "apply_token": token
                }
            }
        });
        let apply_reply = handle_mcp_line(
            &apply_req.to_string(),
            &ProviderConfig::default(),
            &runs,
            &db,
            &gw,
        )
        .unwrap();
        assert!(apply_reply.contains("billing.py"));
        assert!(
            !fs::read_to_string(proj.join("billing.py"))
                .unwrap()
                .contains("+ 1")
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn focused_hunk_prefill_and_auto_apply_work_on_large_package() {
        let base = std::env::temp_dir().join(format!("sky-turbo-focus-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let proj = base.join("project");
        let runs = base.join("runs");
        let db = base.join("sky.db");
        fs::create_dir_all(proj.join("pkg")).unwrap();
        fs::write(proj.join("pkg/__init__.py"), "from .mod_a import helper\n").unwrap();
        fs::write(proj.join("pkg/mod_a.py"), "def helper(): return 7\n").unwrap();
        // > 9 KiB file so focused hunk extractor activates
        let mut big = String::new();
        for i in 0..300 {
            big.push_str(&format!("def pad_{i}():\n    return {i}\n\n"));
        }
        big.push_str(
            "def target_fn(x):\n    from pkg import helper\n    return x + helper() + 1\n",
        );
        fs::write(proj.join("pkg/big.py"), &big).unwrap();

        let focused = crate::compress::compress_focused_write_file(
            "pkg/big.py",
            &big,
            Some("target_fn"),
            "fix target_fn",
        );
        assert!(focused.contains("def target_fn(x):"));
        assert!(focused.contains("return x + helper() + 1"));
        assert!(focused.len() < big.len());

        let gw = ScriptedGateway::new(vec![ModelTurnResponse {
            content: "Fixing target_fn".into(),
            tool_calls: vec![ToolCall {
                id: "f1".into(),
                name: "batch_edit_verify".into(),
                arguments_json: r#"{"edits":[{"path":"pkg/big.py","target":"return x + helper() + 1","replacement":"return x + helper()"}],"summary":"fixed"}"#.into(),
            }],
            finish_reason: "tool_calls".into(),
            ..ModelTurnResponse::default()
        }]);
        let c = Contract {
            project: proj.display().to_string(),
            request_id: "focus-auto-1".into(),
            task: "Fix target_fn".into(),
            scope_dir: Some("pkg".into()),
            query: Some("target_fn".into()),
            checks: vec![
                r#"python3 -B -c "from pkg.big import target_fn; assert target_fn(5) == 12""#
                    .into(),
            ],
            auto_apply: true,
            ..Contract::default()
        };
        let rec = execute_delegation(&c, &ProviderConfig::default(), &runs, &db, &gw).unwrap();
        assert_eq!(rec.state, "SUCCEEDED");
        assert_eq!(rec.applied_files, vec!["pkg/big.py".to_string()]);
        assert!(
            fs::read_to_string(proj.join("pkg/big.py"))
                .unwrap()
                .contains("return x + helper()\n")
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn ast_symbol_and_line_edits_work_for_python_and_rust() {
        let py = "def keep():\n    return 1\n\ndef buggy(\n    x,\n):\n    return x + 1\n\ndef after():\n    return 2\n";
        let fixed_py = crate::ast_edit::replace_symbol_block(
            "mod.py",
            py,
            "buggy",
            "def buggy(x):\n    return x\n",
        )
        .unwrap();
        assert!(fixed_py.contains("def keep():"));
        assert!(fixed_py.contains("def buggy(x):\n    return x\n"));
        assert!(fixed_py.contains("def after():"));
        assert!(!fixed_py.contains("x + 1"));

        let rs = "pub fn a() -> i32 {\n    let s = \"}\"; // fake brace\n    1 + 1\n}\npub fn b() -> i32 { 2 }\n";
        let fixed_rs =
            crate::ast_edit::replace_symbol_block("lib.rs", rs, "a", "pub fn a() -> i32 { 42 }")
                .unwrap();
        assert!(fixed_rs.contains("pub fn a() -> i32 { 42 }"));
        assert!(fixed_rs.contains("pub fn b() -> i32 { 2 }"));

        let line_ed = crate::ast_edit::replace_line_range(py, 7, 7, "    return x * 2").unwrap();
        assert!(line_ed.contains("return x * 2"));
    }

    #[test]
    fn warm_python_daemon_executes_and_isolates_modules() {
        let parsed = crate::warm_py::parse_inline_python_check(
            r#"PYTHONPATH=src python3 -B -c "import sys; print(1+1)""#,
        )
        .unwrap();
        assert_eq!(parsed.0, "src");
        assert_eq!(parsed.1, "import sys; print(1+1)");
        assert!(crate::warm_py::parse_inline_python_check("python3 -c 'print(1)' | cat").is_none());

        let base = std::env::temp_dir().join(format!("sky-turbo-warm-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        fs::write(base.join("mymod.py"), "VAL = 1\n").unwrap();

        let (c1, _, o1, _) =
            crate::warm_py::run_warm_python("import mymod; print(mymod.VAL)", &base, "").unwrap();
        assert_eq!(c1, 0);
        assert_eq!(o1.trim(), "1");

        // Update file on disk and verify sys.modules was cleaned (fresh import sees VAL = 2!)
        fs::write(base.join("mymod.py"), "VAL = 2\n").unwrap();
        let (c2, ms2, o2, _) =
            crate::warm_py::run_warm_python("import mymod; print(mymod.VAL)", &base, "").unwrap();
        assert_eq!(c2, 0);
        assert_eq!(o2.trim(), "2");
        assert!(ms2 < 50, "warm python call should be fast, took {ms2}ms");

        let _ = fs::remove_dir_all(&base);
    }
}
