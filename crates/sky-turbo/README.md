# sky-turbo

Clean-room Rust execution core for **Sky** (15 modules, 6 crates, 2.4 MB stripped binary), optimized end-to-end for **1-turn worker execution, minimum parent & worker token cost, and sub-30 ms local delegation latency**.

## Architecture & Optimizations

1. **Static Prefix KV-Cache & 4-Tool Turbo Schema** (`src/worker.rs`, `src/provider.rs`): 320 B byte-identical `system` prompt + minimal 4-tool schema (`batch_edit_verify`, `compute_and_verify`, `code_read`, `finish` = 1,259 B) with `prompt_cache_key` (OpenAI/Responses) and `cache_control: ephemeral` (Anthropic).
2. **Smart Prefill, Focused Hunks & Capped Skeletons** (`src/compress.rs`, `src/worker.rs`): small writable files (`<= 8 KiB`) prefilled with line numbers; larger writable files extract focused hunks (`<= 4 KiB`) around `query`/task symbol definitions; read-only skeletons capped at `1.2 KiB`; check failures stripped of ANSI escapes and distilled to `<= 1.2 KiB`.
3. **Structural Symbol & Line-Range Edits** (`src/ast_edit.rs`, `src/workspace.rs`): `batch_edit_verify` accepts `symbol` (Python indent-aware `def`/`async def`/`class`; Rust/JS/TS/Go/C brace-balanced with string/comment lexing) and `line_start`/`line_end` alongside `target`/`content` (plus unique whitespace-trimmed fallback).
4. **Fused 1-Turn Compute** (`src/worker.rs`, `src/checks.rs`): `compute_and_verify` runs Python 3 computation, writes stdout to the declared output path, verifies checks in parallel, and auto-finishes in 1 turn.
5. **Pre-Warmed Python 3 Check & Compute Daemon** (`src/warm_py.rs`, `src/checks.rs`): persistent Python worker keeps stdlib hot in RAM while snapshotting and cleaning `sys.modules`/`sys.path` after every run (`20–22 ms` for full 17-module package imports vs `58.6 ms` cold spawn; `< 1 ms` for stdlib/compute). Falls back seamlessly to `/bin/sh` when `--sandbox` or shell pipes are used.
6. **Sparse O(depth) Read-Only Symlink Overlay** (`src/workspace.rs`): real isolated copies for `write_paths`/`create_paths` and read-only symlinks for untouched repo siblings (skipping `.git`, `.env*`, `target`, `node_modules`) so real multi-file packages import/build cleanly in `< 1 ms`.
7. **Zero-Search Scope Resolution & Auto-Checks** (`src/context.rs`): `scope_dir` + `query` ranks up to 4,096 local files with definition-aware scoring and dominant-top-1 write isolation; `auto_checks` detects `cargo`/`go`/`npm`/`unittest`/`pytest`.
8. **Parent-Cost Killer MCP Server** (`src/mcp.rs`): compact ~730 B MCP receipts, inline `unified_diff` + BLAKE3 `apply_token` for 1-call `sky_apply`, opt-in `auto_apply: true`, and parallel `sky_delegate_batch` (1..=8 non-overlapping tasks via `std::thread::scope`).
9. **Native Rust ChatGPT Responses OAuth/SSE** (`src/chatgpt.rs`): direct HTTPS to `/v1/responses` over a shared keep-alive pool, in-memory token cache with `auth.openai.com` refresh, and `reasoning.encrypted_content` pass-through across multi-turn retries.
10. **Pooled SQLite WAL + BLAKE3 Cache** (`src/store.rs`): persistent per-DB connection pool + content-addressed BLAKE3 task and check caches (`6.5 ms` full CLI cache hit, 0 tokens, 0 turns).

## Benchmarks

### Official TeoBench Easy-Bench (24 Tasks, Live `gpt-6-luna` `reasoning_effort=high`)

| Metric | `Sky 5.0.10` | **`sky-turbo`** | Delta |
|---|---:|---:|---:|
| Passed (strict grader) | 22 / 24 (91.7%) | **24 / 24 (100%)** | **+2 tasks** |
| Worker calls | 85 | **26** | **−69.4% (3.3× fewer)** |
| Total tokens | 297,839 | **30,995** | **−89.6% (9.6× fewer)** |
| API cost (Luna rates) | $0.01765 | **$0.00610** | **−65.5% (2.9× cheaper)** |
| Wall-clock (24 tasks) | 435.5 s | **170.0 s** | **−61.0% (2.6× faster)** |
| Binary size | 7.01 MB | **2.4 MB** | **2.9× smaller** |
| CLI startup (med/25) | 3.14 ms | **2.12 ms** | **1.5× faster** |

### Built-in Offline A/B (`sky-turbo bench`)

- Turns: `22 → 5` (**−77%**)
- Tokens: `18,732 → 1,448` (**−92%**)
- Cost: `61,272 → 6,087 µ$` (**−90%**)
- Local time: `1,035 → 211 ms` (**−79%**)
- E2E time: `19,522 → 5,597 ms` (**−71%**)

## Run Locally

```sh
cargo test --locked
cargo build --release --locked
./target/release/sky-turbo doctor
./target/release/sky-turbo bench
```
