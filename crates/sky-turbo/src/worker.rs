use crate::checks::{
    all_checks_passed, run_all_checks_parallel, run_all_checks_sequential, run_checks_cached,
    run_compute_python,
};
use crate::compress::{
    PREFILL_WRITE_MAX_BYTES, compress_focused_write_file, compress_to_skeleton,
    distill_check_output,
};
use crate::contract::validate_contract;
use crate::provider::{ChatMessage, ModelGateway, ToolCall};
use crate::store::{lookup_task_cache, save_receipt, store_task_cache};
use crate::types::{
    CheckResult, Contract, DEFAULT_COMPUTE_TIMEOUT_MS, ProviderConfig, Receipt, SkyResult,
    UsageSummary,
};
use crate::workspace::{
    Workspace, apply_candidate, build_unified_diff, build_verified_artifact, collect_changed_files,
    compute_apply_token, edit_lines_scoped, edit_scoped, edit_symbol_scoped,
    fingerprint_scope_files, prepare_workspace, read_scoped, task_cache_key, write_scoped,
};
use serde_json::Value;
use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn now_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0)
}

/// 100% static, byte-identical system prompt across all tasks so OpenAI/ChatGPT/Anthropic
/// KV prompt caches hit across consecutive tasks in the same session.
fn build_system_prompt(turbo_mode: bool) -> &'static str {
    if turbo_mode {
        "Sky-Turbo worker. Files/hunks are prefilled in user msg.\n\
         - Code/SQL/text edits: call `batch_edit_verify` once (edits+checks+auto-finish).\n\
         - Math/DP/combinatorics/aggregation: ALWAYS call `compute_and_verify` with Python 3 printing ONLY exact output to stdout + `path`.\n\
         - Stay strictly inside declared write/create paths."
    } else {
        "You are a Sky bounded worker. Complete the task using only declared files and checks."
    }
}

pub fn build_initial_user_message(ws: &Workspace) -> String {
    let mut out = String::with_capacity(2048);
    if !ws.contract.write_paths.is_empty() {
        out.push_str("Write: ");
        out.push_str(&ws.contract.write_paths.join(", "));
        out.push('\n');
    }
    if !ws.contract.create_paths.is_empty() {
        out.push_str("Create: ");
        out.push_str(&ws.contract.create_paths.join(", "));
        out.push('\n');
    }
    if !ws.contract.read_paths.is_empty() {
        out.push_str("Read: ");
        out.push_str(&ws.contract.read_paths.join(", "));
        out.push('\n');
    }
    if !ws.contract.check_inputs.is_empty() {
        out.push_str("Check inputs: ");
        out.push_str(&ws.contract.check_inputs.join(", "));
        out.push('\n');
    }
    out.push_str("Checks: ");
    out.push_str(&ws.contract.checks.join(" ; "));
    out.push_str("\n\nTask: ");
    out.push_str(&ws.contract.task);

    if !ws.contract.turbo_mode {
        return out;
    }
    out.push_str("\n\n");

    for rel in &ws.contract.write_paths {
        if let Ok(txt) = fs::read_to_string(ws.candidate_dir.join(rel)) {
            if txt.len() <= PREFILL_WRITE_MAX_BYTES {
                out.push_str(&format!("--- WRITE FILE: {rel} ---\n"));
                for (i, line) in txt.lines().enumerate() {
                    out.push_str(&format!("{}| {line}\n", i + 1));
                }
                out.push('\n');
            } else {
                out.push_str(&format!("--- WRITE FOCUSED: {rel} ---\n"));
                out.push_str(&compress_focused_write_file(
                    rel,
                    &txt,
                    ws.contract.query.as_deref(),
                    &ws.contract.task,
                ));
                out.push('\n');
            }
        }
    }
    for rel in &ws.contract.read_paths {
        if let Ok(txt) = fs::read_to_string(ws.candidate_dir.join(rel)) {
            out.push_str(&format!("--- READ CONTEXT: {rel} ---\n"));
            out.push_str(&compress_to_skeleton(rel, &txt));
            out.push('\n');
        }
    }
    for rel in &ws.contract.check_inputs {
        if let Ok(txt) = fs::read_to_string(ws.candidate_dir.join(rel)) {
            out.push_str(&format!("--- CHECK INPUT: {rel} ---\n"));
            out.push_str(&compress_to_skeleton(rel, &txt));
            out.push('\n');
        }
    }
    out
}

fn estimate_context_bytes(system_prompt: &str, messages: &[ChatMessage]) -> usize {
    let mut total = system_prompt.len();
    for m in messages {
        total += m.content.len();
        for tc in &m.tool_calls {
            total += tc.arguments_json.len();
        }
    }
    total
}

fn format_checks_for_worker(results: &[CheckResult], turbo: bool) -> String {
    if !turbo {
        return serde_json::to_string(results).unwrap_or_default();
    }
    let mut out = String::new();
    for r in results {
        if r.passed {
            out.push_str(&format!("PASS {} ({}ms)\n", r.id, r.elapsed_ms));
        } else {
            out.push_str(&format!(
                "FAIL {} (exit={}):\n{}\n",
                r.id,
                r.exit_code,
                distill_check_output(&r.stdout, &r.stderr)
            ));
        }
    }
    out
}

struct ToolExecOutcome {
    output: String,
    finished: bool,
    summary: String,
    verified_checks: Option<Vec<CheckResult>>,
    check_cache_hits: u64,
}

fn run_verification_for_ws(ws: &Workspace, db_path: &Path) -> SkyResult<(Vec<CheckResult>, u64)> {
    if ws.contract.enable_cache {
        let fp = fingerprint_scope_files(&ws.contract, &ws.candidate_dir);
        run_checks_cached(
            &ws.contract.checks,
            &ws.candidate_dir,
            ws.contract.check_timeout_ms,
            ws.contract.enable_sandbox,
            &fp,
            db_path,
            now_ns(),
        )
    } else if ws.contract.turbo_mode {
        let res = run_all_checks_parallel(
            &ws.contract.checks,
            &ws.candidate_dir,
            ws.contract.check_timeout_ms,
            ws.contract.enable_sandbox,
        )?;
        Ok((res, 0))
    } else {
        let res = run_all_checks_sequential(
            &ws.contract.checks,
            &ws.candidate_dir,
            ws.contract.check_timeout_ms,
            ws.contract.enable_sandbox,
        )?;
        Ok((res, 0))
    }
}

fn execute_batch_edit_verify(ws: &Workspace, args: &Value, db_path: &Path) -> ToolExecOutcome {
    let summary = args
        .get("summary")
        .and_then(Value::as_str)
        .unwrap_or("verified in batch")
        .to_string();
    let Some(edits) = args.get("edits").and_then(Value::as_array) else {
        return ToolExecOutcome {
            output: "ERROR [INVALID_ARGS]: batch_edit_verify requires 'edits' array".into(),
            finished: false,
            summary: String::new(),
            verified_checks: None,
            check_cache_hits: 0,
        };
    };

    let mut applied = 0usize;
    for edit in edits {
        let path = edit.get("path").and_then(Value::as_str).unwrap_or("");
        let res = if let Some(content) = edit.get("content").and_then(Value::as_str) {
            write_scoped(ws, path, content)
        } else if let Some(symbol) = edit
            .get("symbol")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            let replacement = edit
                .get("replacement")
                .and_then(Value::as_str)
                .unwrap_or("");
            edit_symbol_scoped(ws, path, symbol, replacement)
        } else if let (Some(ls), Some(le)) = (
            edit.get("line_start").and_then(Value::as_u64),
            edit.get("line_end").and_then(Value::as_u64),
        ) {
            let replacement = edit
                .get("replacement")
                .and_then(Value::as_str)
                .unwrap_or("");
            edit_lines_scoped(ws, path, ls as usize, le as usize, replacement)
        } else {
            let target = edit.get("target").and_then(Value::as_str).unwrap_or("");
            let replacement = edit
                .get("replacement")
                .and_then(Value::as_str)
                .unwrap_or("");
            edit_scoped(ws, path, target, replacement)
        };
        if let Err(e) = res {
            return ToolExecOutcome {
                output: format!("ERROR [{}]: {e}", e.code()),
                finished: false,
                summary: String::new(),
                verified_checks: None,
                check_cache_hits: 0,
            };
        }
        applied += 1;
    }

    match run_verification_for_ws(ws, db_path) {
        Ok((checks, hits)) => {
            let passed = all_checks_passed(&checks);
            let diag = format_checks_for_worker(&checks, ws.contract.turbo_mode);
            if passed {
                ToolExecOutcome {
                    output: format!("APPLIED {applied} edit(s); ALL CHECKS PASSED\n{diag}"),
                    finished: true,
                    summary,
                    verified_checks: Some(checks),
                    check_cache_hits: hits,
                }
            } else {
                ToolExecOutcome {
                    output: format!("APPLIED {applied} edit(s); CHECKS FAILED:\n{diag}"),
                    finished: false,
                    summary: String::new(),
                    verified_checks: None,
                    check_cache_hits: hits,
                }
            }
        }
        Err(e) => ToolExecOutcome {
            output: format!("ERROR [{}]: {e}", e.code()),
            finished: false,
            summary: String::new(),
            verified_checks: None,
            check_cache_hits: 0,
        },
    }
}

fn execute_compute_and_verify(ws: &Workspace, args: &Value, db_path: &Path) -> ToolExecOutcome {
    let code = args.get("code").and_then(Value::as_str).unwrap_or("");
    let summary = args
        .get("summary")
        .and_then(Value::as_str)
        .unwrap_or("computed and verified")
        .to_string();
    if code.trim().is_empty() {
        return ToolExecOutcome {
            output: "ERROR [INVALID_ARGS]: compute_and_verify requires non-empty 'code'".into(),
            finished: false,
            summary: String::new(),
            verified_checks: None,
            check_cache_hits: 0,
        };
    }

    let (ok, stdout, stderr, elapsed_ms) = match run_compute_python(
        code,
        &ws.candidate_dir,
        DEFAULT_COMPUTE_TIMEOUT_MS,
        ws.contract.enable_sandbox,
    ) {
        Ok(res) => res,
        Err(e) => {
            return ToolExecOutcome {
                output: format!("ERROR [{}]: {e}", e.code()),
                finished: false,
                summary: String::new(),
                verified_checks: None,
                check_cache_hits: 0,
            };
        }
    };

    if !ok {
        let diag = distill_check_output(&stdout, &stderr);
        return ToolExecOutcome {
            output: format!("COMPUTE FAILED ({elapsed_ms}ms):\n{diag}"),
            finished: false,
            summary: String::new(),
            verified_checks: None,
            check_cache_hits: 0,
        };
    }

    let Some(path) = args
        .get("path")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return ToolExecOutcome {
            output: format!("COMPUTE OK ({elapsed_ms}ms):\n{stdout}"),
            finished: false,
            summary: String::new(),
            verified_checks: None,
            check_cache_hits: 0,
        };
    };

    if let Err(e) = write_scoped(ws, path, &stdout) {
        return ToolExecOutcome {
            output: format!("ERROR [{}]: {e}", e.code()),
            finished: false,
            summary: String::new(),
            verified_checks: None,
            check_cache_hits: 0,
        };
    }

    match run_verification_for_ws(ws, db_path) {
        Ok((checks, hits)) => {
            let passed = all_checks_passed(&checks);
            let diag = format_checks_for_worker(&checks, ws.contract.turbo_mode);
            if passed {
                ToolExecOutcome {
                    output: format!(
                        "COMPUTED ({elapsed_ms}ms), WROTE {} bytes to {path}; ALL CHECKS PASSED\n{diag}",
                        stdout.len()
                    ),
                    finished: true,
                    summary,
                    verified_checks: Some(checks),
                    check_cache_hits: hits,
                }
            } else {
                ToolExecOutcome {
                    output: format!(
                        "COMPUTED ({elapsed_ms}ms), WROTE {} bytes to {path}; CHECKS FAILED:\n{diag}",
                        stdout.len()
                    ),
                    finished: false,
                    summary: String::new(),
                    verified_checks: None,
                    check_cache_hits: hits,
                }
            }
        }
        Err(e) => ToolExecOutcome {
            output: format!("ERROR [{}]: {e}", e.code()),
            finished: false,
            summary: String::new(),
            verified_checks: None,
            check_cache_hits: 0,
        },
    }
}

fn execute_worker_tool(ws: &Workspace, tc: &ToolCall, db_path: &Path) -> ToolExecOutcome {
    let args: Value = serde_json::from_str(&tc.arguments_json).unwrap_or(Value::Null);
    match tc.name.as_str() {
        "batch_edit_verify" => execute_batch_edit_verify(ws, &args, db_path),
        "compute_and_verify" => execute_compute_and_verify(ws, &args, db_path),
        "code_read" => {
            let path = args.get("path").and_then(Value::as_str).unwrap_or("");
            let start = args.get("start").and_then(Value::as_u64).unwrap_or(0) as usize;
            let end = args.get("end").and_then(Value::as_u64).unwrap_or(0) as usize;
            let output = match read_scoped(ws, path, start, end) {
                Ok(s) => s,
                Err(e) => format!("ERROR [{}]: {e}", e.code()),
            };
            ToolExecOutcome {
                output,
                finished: false,
                summary: String::new(),
                verified_checks: None,
                check_cache_hits: 0,
            }
        }
        "code_write" => {
            let path = args.get("path").and_then(Value::as_str).unwrap_or("");
            let content = args.get("content").and_then(Value::as_str).unwrap_or("");
            let output = match write_scoped(ws, path, content) {
                Ok(n) => format!("WROTE {n} bytes to {path}"),
                Err(e) => format!("ERROR [{}]: {e}", e.code()),
            };
            ToolExecOutcome {
                output,
                finished: false,
                summary: String::new(),
                verified_checks: None,
                check_cache_hits: 0,
            }
        }
        "code_edit" => {
            let path = args.get("path").and_then(Value::as_str).unwrap_or("");
            let target = args.get("target").and_then(Value::as_str).unwrap_or("");
            let replacement = args
                .get("replacement")
                .and_then(Value::as_str)
                .unwrap_or("");
            let output = match edit_scoped(ws, path, target, replacement) {
                Ok(n) => format!("EDITED {path} ({n} bytes)"),
                Err(e) => format!("ERROR [{}]: {e}", e.code()),
            };
            ToolExecOutcome {
                output,
                finished: false,
                summary: String::new(),
                verified_checks: None,
                check_cache_hits: 0,
            }
        }
        "run_checks" => {
            let output = match run_verification_for_ws(ws, db_path) {
                Ok((checks, _)) => format_checks_for_worker(&checks, ws.contract.turbo_mode),
                Err(e) => format!("ERROR [{}]: {e}", e.code()),
            };
            ToolExecOutcome {
                output,
                finished: false,
                summary: String::new(),
                verified_checks: None,
                check_cache_hits: 0,
            }
        }
        "finish" => {
            let summary = args
                .get("summary")
                .and_then(Value::as_str)
                .unwrap_or("completed")
                .to_string();
            ToolExecOutcome {
                output: "FINISHED".into(),
                finished: true,
                summary,
                verified_checks: None,
                check_cache_hits: 0,
            }
        }
        other => ToolExecOutcome {
            output: format!("ERROR [UNKNOWN_TOOL]: unknown tool '{other}'"),
            finished: false,
            summary: String::new(),
            verified_checks: None,
            check_cache_hits: 0,
        },
    }
}

fn resolve_contract(contract: &Contract) -> Contract {
    let mut effective = contract.clone();
    // Zero-search delegation: resolve write/read/check_inputs locally from scope_dir + query
    if let Some(scope_dir) = effective.scope_dir.clone()
        && effective.write_paths.is_empty()
        && effective.create_paths.is_empty()
    {
        let (w, r, ci) = crate::context::resolve_zero_search_scope(
            Path::new(&effective.project),
            &scope_dir,
            effective.query.as_deref(),
            &effective.task,
            2,
        );
        effective.write_paths = w;
        for p in r {
            if !effective.read_paths.contains(&p) {
                effective.read_paths.push(p);
            }
        }
        for p in ci {
            if !effective.check_inputs.contains(&p) {
                effective.check_inputs.push(p);
            }
        }
    }
    if effective.auto_context && !effective.write_paths.is_empty() {
        let extra = crate::context::discover_auto_context(
            Path::new(&effective.project),
            &effective.write_paths,
            &effective.read_paths,
            8,
        );
        effective.read_paths.extend(extra);
    }
    // Auto-detect real project test command when checks are omitted or auto_checks=true
    if effective.checks.is_empty() || effective.auto_checks {
        let detected = crate::context::detect_project_checks(
            Path::new(&effective.project),
            &effective.check_inputs,
        );
        for cmd in detected {
            if !effective.checks.contains(&cmd) {
                effective.checks.push(cmd);
            }
        }
    }
    effective
}

pub fn execute_delegation<G: ModelGateway>(
    contract: &Contract,
    provider: &ProviderConfig,
    runs_root: &Path,
    db_path: &Path,
    gateway: &G,
) -> SkyResult<Receipt> {
    let effective_contract = resolve_contract(contract);
    validate_contract(&effective_contract)?;
    let contract = &effective_contract;
    let started_ns = now_ns();

    // 0. BLAKE3 content-addressed task cache fast-path (0 LLM tokens!)
    let input_fp = fingerprint_scope_files(contract, Path::new(&contract.project));
    let tkey = task_cache_key(contract, &input_fp);
    if contract.enable_cache
        && let Ok(Some(cached)) = lookup_task_cache(db_path, &tkey)
        && cached.state == "SUCCEEDED"
        && Path::new(&cached.candidate_dir).exists()
    {
        let hit_usage = UsageSummary {
            cache_hit: true,
            check_cache_hits: cached.checks.len() as u64,
            ..UsageSummary::default()
        };
        let mut applied_files = Vec::new();
        if contract.auto_apply {
            let cand_dir = Path::new(&cached.candidate_dir);
            let proj_dir = Path::new(&contract.project);
            for rel in &cached.changed_files {
                if let Ok(data) = fs::read(cand_dir.join(rel)) {
                    let dst = proj_dir.join(rel);
                    if let Some(p) = dst.parent() {
                        let _ = fs::create_dir_all(p);
                    }
                    if fs::write(&dst, data).is_ok() {
                        applied_files.push(rel.clone());
                    }
                }
            }
        }
        let hit_receipt = Receipt {
            request_id: contract.request_id.clone(),
            project: contract.project.clone(),
            state: "SUCCEEDED".into(),
            candidate_dir: cached.candidate_dir,
            changed_files: cached.changed_files,
            applied_files,
            checks: cached.checks,
            usage: hit_usage,
            verified_artifact: cached.verified_artifact,
            unified_diff: cached.unified_diff,
            apply_token: cached.apply_token,
            summary: cached.summary,
            error_code: None,
            error_message: None,
            created_at_ns: started_ns,
            updated_at_ns: now_ns(),
        };
        save_receipt(db_path, &hit_receipt)?;
        return Ok(hit_receipt);
    }

    let candidate_dir = runs_root.join(&contract.request_id).join("candidate");
    let initial = Receipt {
        request_id: contract.request_id.clone(),
        project: contract.project.clone(),
        state: "RUNNING".into(),
        candidate_dir: candidate_dir.display().to_string(),
        changed_files: Vec::new(),
        applied_files: Vec::new(),
        checks: Vec::new(),
        usage: UsageSummary::default(),
        verified_artifact: None,
        unified_diff: None,
        apply_token: None,
        summary: String::new(),
        error_code: None,
        error_message: None,
        created_at_ns: started_ns,
        updated_at_ns: started_ns,
    };
    save_receipt(db_path, &initial)?;

    let ws = prepare_workspace(contract, runs_root)?;
    let system_prompt = build_system_prompt(ws.contract.turbo_mode);
    let mut messages = vec![ChatMessage {
        role: "user".into(),
        content: build_initial_user_message(&ws),
        tool_call_id: None,
        tool_calls: Vec::new(),
        reasoning_items: Vec::new(),
    }];
    let mut usage = UsageSummary::default();
    let mut final_summary = String::new();
    let mut worker_err_code: Option<String> = None;
    let mut worker_err_msg: Option<String> = None;
    let mut fused_checks: Option<Vec<CheckResult>> = None;
    let mut done = false;

    let max_out = provider
        .max_output_tokens
        .min(ws.contract.max_output_tokens);

    for _ in 0..ws.contract.max_turns {
        if done {
            break;
        }
        let ctx_bytes = estimate_context_bytes(&system_prompt, &messages);
        if ctx_bytes > ws.contract.max_context_bytes {
            worker_err_code = Some("CONTEXT_BUDGET_EXCEEDED".into());
            worker_err_msg = Some(format!(
                "context size {ctx_bytes} exceeded limit {}",
                ws.contract.max_context_bytes
            ));
            break;
        }

        let turn_resp = match gateway.complete(
            provider,
            &system_prompt,
            &messages,
            max_out,
            ws.contract.turbo_mode,
        ) {
            Ok(r) => r,
            Err(e) => {
                worker_err_code = Some(e.code().into());
                worker_err_msg = Some(e.to_string());
                break;
            }
        };

        usage.turns += 1;
        usage.input_tokens += turn_resp.usage.input_tokens;
        usage.cached_input_tokens += turn_resp.usage.cached_input_tokens;
        usage.output_tokens += turn_resp.usage.output_tokens;

        messages.push(ChatMessage {
            role: "assistant".into(),
            content: turn_resp.content.clone(),
            tool_call_id: None,
            tool_calls: turn_resp.tool_calls.clone(),
            reasoning_items: turn_resp.reasoning_items.clone(),
        });

        if turn_resp.tool_calls.is_empty() {
            final_summary = turn_resp.content;
            break;
        }

        for tc in &turn_resp.tool_calls {
            usage.tool_calls += 1;
            let outcome = execute_worker_tool(&ws, tc, db_path);
            usage.check_cache_hits += outcome.check_cache_hits;
            messages.push(ChatMessage {
                role: "tool".into(),
                content: outcome.output,
                tool_call_id: Some(tc.id.clone()),
                tool_calls: Vec::new(),
                reasoning_items: Vec::new(),
            });
            if let Some(vc) = outcome.verified_checks {
                fused_checks = Some(vc);
            }
            if outcome.finished {
                final_summary = outcome.summary;
                done = true;
                break;
            }
        }
    }

    let checks = match fused_checks {
        Some(vc) => vc,
        None => {
            let (c, hits) = run_verification_for_ws(&ws, db_path)?;
            usage.check_cache_hits += hits;
            c
        }
    };

    let passed = all_checks_passed(&checks);
    let changed_files = collect_changed_files(&ws)?;
    let verified_artifact = if passed && worker_err_code.is_none() {
        build_verified_artifact(&ws)?
    } else {
        None
    };

    let state = if passed && worker_err_code.is_none() {
        "SUCCEEDED"
    } else {
        "FAILED"
    };
    let (unified_diff, apply_token, applied_files) = if state == "SUCCEEDED" {
        let diff = build_unified_diff(&ws, &changed_files, 4096);
        if ws.contract.auto_apply {
            let applied = apply_candidate(&ws)?;
            (Some(diff), None, applied)
        } else {
            let tok = compute_apply_token(
                &ws.contract.project,
                &ws.contract.request_id,
                &ws.candidate_dir,
                &changed_files,
            );
            (Some(diff), Some(tok), Vec::new())
        }
    } else {
        (None, None, Vec::new())
    };
    let final_err_code = worker_err_code.or_else(|| {
        if !passed {
            Some("CHECK_FAILED".into())
        } else {
            None
        }
    });
    let final_err_msg = worker_err_msg.or_else(|| {
        if !passed {
            Some("one or more verification checks failed".into())
        } else {
            None
        }
    });

    usage.estimated_cost_micros = usage.estimate_frontier_micros();
    let receipt = Receipt {
        request_id: ws.contract.request_id.clone(),
        project: ws.contract.project.clone(),
        state: state.into(),
        candidate_dir: ws.candidate_dir.display().to_string(),
        changed_files,
        applied_files,
        checks,
        usage,
        verified_artifact,
        unified_diff,
        apply_token,
        summary: final_summary,
        error_code: final_err_code,
        error_message: final_err_msg,
        created_at_ns: started_ns,
        updated_at_ns: now_ns(),
    };
    save_receipt(db_path, &receipt)?;
    if receipt.state == "SUCCEEDED" && ws.contract.enable_cache {
        let _ = store_task_cache(db_path, &tkey, &receipt, now_ns());
    }
    Ok(receipt)
}

/// Runs 1..=8 bounded sub-tasks in parallel via `std::thread::scope`,
/// rejecting overlapping write/create scopes across tasks (fail-closed).
pub fn execute_delegation_batch<G: ModelGateway + Sync>(
    contracts: &[Contract],
    provider: &ProviderConfig,
    runs_root: &Path,
    db_path: &Path,
    gateway: &G,
) -> SkyResult<Vec<Receipt>> {
    if contracts.is_empty() || contracts.len() > 8 {
        return Err(crate::types::SkyError::InvalidContract(
            "batch must contain 1..=8 tasks".into(),
        ));
    }
    let resolved: Vec<Contract> = contracts.iter().map(resolve_contract).collect();
    let mut claimed = std::collections::HashSet::new();
    for c in &resolved {
        for p in c.write_paths.iter().chain(c.create_paths.iter()) {
            let key = format!("{}::{}", c.project, crate::contract::security_name_fold(p));
            if !claimed.insert(key) {
                return Err(crate::types::SkyError::InvalidContract(format!(
                    "overlapping write/create path '{p}' across batch tasks"
                )));
            }
        }
    }
    std::thread::scope(|s| {
        let handles: Vec<_> = resolved
            .iter()
            .map(|c| s.spawn(move || execute_delegation(c, provider, runs_root, db_path, gateway)))
            .collect();
        let mut out = Vec::with_capacity(handles.len());
        for h in handles {
            let r = h
                .join()
                .map_err(|_| crate::types::SkyError::Io("batch worker thread panicked".into()))??;
            out.push(r);
        }
        Ok(out)
    })
}
