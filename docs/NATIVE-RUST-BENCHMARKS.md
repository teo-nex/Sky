# Native Rust Runtime, MCP Server & Observability Benchmarks

> Historical baseline from the native-runtime study. The current dependency set is `ring`/`rustls`/`webpki-roots` plus Unix `rustix`, and the current measurements are in [sky-rs-optimization-20261129.md](sky-rs-optimization-20261129.md). Do not use the zero-external-crate or 3.16 MB figures below for the current build.

Measured on **macOS ARM64 (`darwin-arm64`, Apple Silicon)** using the reproducible harness in [`benchmarks/native_rust_bench.py`](../benchmarks/native_rust_bench.py).

## What Changed

1. **Direct Native macOS Sandbox (`SKY_NATIVE_SANDBOX=1` / `setup --native-sandbox`)**:
   - Executes checks directly inside Rust via `/usr/bin/sandbox-exec` (Seatbelt: `(deny default)`, no network, read-only sealed `workspace`, disposable copy in `scratch`, `(allow process-fork)`, `setrlimit`, `ProcessGroupGuard`).
   - Eliminates Docker Desktop / Podman VM, base64 stdin/stdout project hydration, and the per-check Python wrapper.
2. **Pure-Rust Headless MCP stdio Server (`sky mcp serve`)**:
   - Zero external crate dependencies (`Cargo.toml` remains std-only; release binary is **3.16 MB**).
   - Implements `initialize`, `ping`, `tools/list`, and `tools/call` (`sky_policy`, `sky_run`, `sky_submit`, `sky_status`, `sky_cancel`, `sky_result`).
   - `sky_status` surfaces live progress (`state/status.json`: current turn, phase, active check, last tools) instead of opaque `RUNNING`.
3. **First-Class Observability (`live_log.rs` + `sky watch`)**:
   - Real-time JSONL event stream (`turn_start`, `reasoning_route`, `check_start`, `check_done`, `turn_done`, `provider_request`/`provider_response`/`provider_http_error`) plus native `sky watch <path> [--once]` human-readable viewer.
   - `chatgpt_provider.py` per-turn deadline raised from 95s → 420s (socket 300s) with explicit timeout vs HTTP vs EOF diagnostics.

## Reproducible Benchmark Results

Command:
```sh
python3 -I -B benchmarks/native_rust_bench.py --package "/path/to/extracted/sky-beta.4-package"
```

| Benchmark | Native Rust (`sky`) | Python Wrapper (`sky.py`) | Speedup |
| --- | ---: | ---: | ---: |
| `doctor` sandbox self-test (median, 10 runs) | **8.77 ms** (p95: 9.95 ms) | 69.83 ms (p95: 169.21 ms) | **7.96×** |
| MCP stdio 4-RPC roundtrip (`initialize` + `ping` + `tools/list` + `sky_policy`, median, 10 runs) | **3.31 ms** (p95: 3.86 ms) | 62.55 ms (p95: 63.46 ms) | **18.92×** |
| Sandboxed `code_verify` check wall time (5 runs, Seatbelt, networkless, disposable copy) | **23.0 ms** (min: 21 ms, p95: 25 ms) | — (OCI Podman VM requires 2 GiB RAM + container lifecycle) | — |
| Full 2-turn E2E through the Python launcher and native worker (snapshot + seal + 2 turns + check + receipt) | — | **235.54 ms** (p95: 237.66 ms) | — |
| Release binary size (`crates/sky/target/release/sky`, zero external crates) | **3.16 MB** | — | — |

### Live Model Verification (`gpt-6.2-sol`, `reasoning_effort=medium`, no Docker/Podman)

- 2-turn bugfix (`clamp()` in `calc.py` + `python3 -B test_calc.py`):
  - **Total wall time:** `6.60 s`
  - **Token usage:** `3,818` input / `123` output
  - **Sandboxed check (`native_macos_sandbox`):** `70 ms` (`exit_code: 0`)

## Test Verification

- Rust library test suite (`cargo test --locked --lib --features ...`): **326 passed, 0 failed, 6 ignored** (2.89 s)
- Python beta test suite (`unittest test_beta test_agent test_chatgpt`): **68 passed, 0 failed, 1 skipped** (0.75 s)
