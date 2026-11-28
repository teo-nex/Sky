# sky-rs: draft Rust port of `beta/sky.py`

Status: **draft**. This document is the Stage 1 blueprint for replacing the
Python launcher with a native Rust launcher while reusing the `sky` library
already in this repository.

Base: `origin/main` `57b694e` (post-4.6) with the owner's native-runtime
commits `f040313` (pure-Rust native macOS sandbox, MCP stdio server, live
observability) and `8039f8e` (custom HTTPS OpenAI-compatible provider bridge
and opencode-go preset) merged in. The merge keeps main's newer macOS sandbox
and post-4.6 fixes while adding the MCP server, live log, native CLI, and custom
provider bridge. The `sky-rs` port is layered on top.

## Problem

`beta/sky.py` is the operator launcher around the Rust core. It owns argument
parsing, project selection/snapshot, contract drafting, sealing, the model
invocation, candidate validation, apply, and the interactive/agent commands.

The launcher wraps operator checks with `runtime/check_runner.py:wrapper()`
before sealing except on the macOS native path. That wrapper copies the
workspace into `/scratch/check-project`, which is correct for an OCI worker but
wrong for host/native execution: the non-native `model` backend executes the
sealed argv in a host process, so a wrapped argv looks for `/work` and
`/scratch` and fails. `code_verify` then reports `INTEGRITY_ERROR`.

The port fixes this by making check argv a property of the execution engine:

- **Host/native engine**: seal and execute the operator's raw argv. On macOS
  the merged core runs that raw argv inside Seatbelt (`sandbox-exec`), with a
  disposable writable copy of the workspace.
- **Container engine** (Podman on macOS; rootless Podman or Docker on Linux):
  seal the raw argv too, and let the engine layer perform any
  workspace-to-sandbox translation at execution time.

The model loop, sealed envelope, workspace, checks, and apply primitives stay in
the existing Rust core; the launcher does not reimplement them.

## Architecture

```
crates/sky/src/bin/sky-rs/
  main.rs        argument parsing + dispatch + top-level error envelope
  engine.rs      execution-engine abstraction and detection (native/host/podman/docker)
  config.rs      setup/doctor/config validation and per-worker model routes
  provider.rs    per-run authenticated HTTPS/SSE adapter for API-key providers
  selection.rs   project walk, scoped inputs, path and size admission
  contract.rs    draft/operator construction, seal, model request
  worker.rs      internal `__model-worker` entry point (model loop child)
  runner.rs      run orchestration, model child, result assembly
  receipt.rs     verified-candidate receipt validation and apply/rollback
  stubs.rs       commands that are deliberately not ported yet
```

Reused core modules:

- `contract` (path syntax), `sealed` (`Draft`, `Policy`, `Budgets`,
  `PolicyRow`), `envelope::seal/validate`
- `model_cli_input::{load, Inputs}` and `model_cli_runtime::run`
- `json`, `native_fs::Root`, `sha256`
- `model_client` for the optional `doctor --check-model` probe

`crates/sky/src/bin/sky-rs/main.rs` carries `#![forbid(unsafe_code)]`. The
library it links is platform code; the only launcher-driven library change is
the opt-in host-check adapter described below.

## Execution engine

The launcher never assumes Docker.

| Platform | Default for this draft | Future engine |
| --- | --- | --- |
| macOS | `native_macos` (Seatbelt, raw argv) | Podman `sky-podman` machine |
| Linux | No implicit host execution; use `--engine host` for trusted checks | rootless Podman or Docker |
| Windows | Not validated | existing OCI helper path |

`setup --native-sandbox` selects the macOS Seatbelt path; on other platforms it
is an error. `--engine auto|native|host|podman|docker` is accepted by `run`.
`auto` resolves to `native_macos` when the installed `runtime/engine.json` says
so. A missing or invalid marker fails closed; host execution requires explicit
`--engine host` even when setup recorded a host installation. Selecting `podman`/`docker` fails with a clear
"engine execution not ported yet" error instead of silently running on the
host. `doctor` reports which engines are present (including
`/opt/homebrew/bin/podman` on macOS) but does not require one.

Container image provisioning (`setup --pull-image`, image profile, OCI
self-test) is not ported yet. `setup` records `runtime/engine.json` with the
selected non-container engine and `container_profile: "not_ported"` so the
limitation is visible in artifacts rather than hidden.

### Draft compatibility change in the core

The existing non-native `model` backend otherwise reaches the Python OCI helper,
which is why the raw-argv fix cannot be exercised on a host without a host
adapter. This draft adds an opt-in host adapter in
`crates/sky/src/command.rs`, enabled only by `SKY_HOST_CHECKS=1`, on Linux and
macOS. It:

- copies the sealed workspace to a disposable scratch directory,
- executes the sealed raw argv with no shell and no container,
- bounds output, timeout, and process group, and
- still relies on `Prepared::verify` / `workspace_revision` to reject mutation.

The launcher sets that variable only for `--engine host` on Linux/macOS. On
macOS the default `native_macos` engine instead sets `SKY_NATIVE_SANDBOX=1` and
uses the merged core's Seatbelt path. This adapter is a small, explicitly gated
library change and is the main review point against the core security boundary;
host checks are unsandboxed by design in this draft.

## Model execution

The parent launcher spawns itself as an internal `__model-worker` child with a
small allowlisted environment. That child loads `config.json` + `request.json`
through `model_cli_input::load` and calls `model_cli_runtime::run`. This mirrors
the Python launcher's bounded subprocess, avoids mutating the launcher's
environment (Rust 2024 `set_var` is unsafe and this crate forbids unsafe), and
lets the parent set `SKY_NATIVE_SANDBOX=1` only for the worker.

External OpenAI-compatible Chat Completions providers use a Rust HTTPS/SSE
adapter in the launcher. Configure an operator-trusted endpoint:

```sh
sky-rs setup --base "$install" --provider custom \
  --base-url https://example.org/v1 --model MODEL --key-env SKY_PROVIDER_KEY
```

`--provider opencode-go` selects `https://opencode.ai/zen/go/v1`,
`deepseek-v4.1-flash` and `OPENCODE_API_KEY`. Setup does not contact the
provider or save the key. `run` and `doctor --check-model` use the same
route. The core worker connects to an ephemeral loopback listener with
a random credential; only the parent authenticates to the upstream using
Rustls. No system proxy, HTTP redirects or automatic HTTP retries. Upstream
error bodies are not forwarded. A run permits at most 32 authenticated
turns, 512,000 request bytes and 16 MiB of response body per turn.
The existing `http://127.0.0.1:PORT/v1` local gateway needs no adapter.

## Run pipeline (ported)

1. Resolve `--base` (installation root), project, config, and engine.
2. Admit task (`--task` or `--task-file`), writable paths, and 1..16 checks.
3. Select the project snapshot (whole project or `--scoped` inputs), applying
   the public boundary (no private dirs, symlinks, hard links, >4 MiB files,
   >32 MiB total, >2048 files, case collisions).
4. Snapshot selected files into the run's public project.
5. Build draft and operator JSON with **raw check argv**, then call
   `sky::envelope::seal`.
6. Spawn the model worker; capture `stdout.json` and `stderr.log`.
7. Require `state/VERIFIED-CANDIDATE.json`, validate the candidate workspace
   against the receipt, and optionally apply to the source project with
   `Root::create`/`Root::replace` plus rollback.
8. Write `RESULT.json` and exit 0 only for a verified (and, if requested,
   applied) result.

## Command status

### Standalone MCP registrations

`sky-rs agent-init` registers a fixed manual MCP policy without editing
`AGENTS.md`, Codex configuration, or the project. The immutable policy is
written under `<base>/policies/`. For example, after standalone `setup`:

```sh
sky-rs agent-init --base "$install" --project "$project" --scoped \
  --read TASK.md --check-input acceptance.py --write calc.py \
  --check "python3 -I -B -c \"import runpy; runpy.run_path('acceptance.py')\""
```

On Linux add `--engine host` **only for trusted acceptance commands**.
Use the returned `mcp.command`, `mcp.args`, and `mcp.env_vars` in a stdio
client. `agent-doctor --policy PATH --policy-sha256 HASH` rechecks the
policy and installation pins without a model request. Keep the hash in
the calling client's configuration, not under control of the model.
`serve --standalone` runs schema-2 jobs through the same `sky-rs` binary;
it does not locate or spawn `sky.py`. Python may be an operator-selected
acceptance tool. Legacy package policies (schema 1) continue to use
the packaged launcher; no fallback occurs between policy formats.

`connect --policy PATH --policy-sha256 HASH` starts a real stdio server and
checks its handshake and policy reply without inference. With the same scope
arguments as `agent-init`, it registers and verifies in one step. `onboard`
prompts for a fixed scope and confirms before writing a policy. Neither
command modifies the user's global client configuration.
`agent-remove --base BASE --policy-sha256 HASH --yes` revokes that native
registration, not active work or saved evidence. `demo --allow-model-calls`
uses a generated project, one MCP job and an independent file check. Retain
the demo directory for review. As with `run`, host execution is opt-in.

Ported: `run` (host/native engine), `setup` (local gateway or HTTPS API key),
`doctor` (config/key/engine report, optional model probe), `serve` (native MCP
stdio server), `--version`.

Stubbed with an explicit error: `setup --chatgpt`,
`chatgpt-login`, `chatgpt-logout`, `uninstall`,
the live Codex comparison (`benchmark`), container-engine
execution, and container/image provisioning.

`setup --chatgpt` fails with `not ported yet`; a full Rust OAuth/SSE bridge is
out of scope for this draft. The Python launcher keeps both ChatGPT and custom
provider support.

## Tests

Measured during the standalone MCP port (before the shared delivery-validator
change); these are not timings of the final PR head. Release builds use the
package features. [Raw samples, binary hashes and live usage](../benchmarks/results/pr22-linux-macos.json).

| Accepted task, wall time | Linux x86_64, explicit host | macOS arm64, Seatbelt |
| --- | ---: | ---: |
| Direct `run`, two-turn fixture, median of 10 | 155.22 ms | 145.48 ms |
| MCP `sky_run`, same fixture, median of 10 | 161.23 ms | 151.01 ms |
| MCP `sky_run`, real `gpt-6.2-sol`, one job per OS | 8.153 s | 7.680 s |

Both live jobs used `medium`, two model calls and an existing Python ChatGPT
OAuth bridge. The scoped synthetic task required exactly `OK\n` in a new
candidate file; the harness checked the bytes and that the source did not
change. These jobs do not measure OAuth-port performance or establish a
platform speedup. Reproduce offline with `python3 -I -B benchmarks/standalone_task.py
--binary PATH_TO_RELEASE_SKY_RS`. Live use is opt-in.

The author's unmodified `benchmarks/native_rust_bench.py` also ran on the Mac:
native doctor 10.39 ms, four MCP RPCs 3.67 ms, full sample task 231.73 ms
(medians). Its native probes use the newly built `sky`; its Python and E2E
arms use its pre-existing beta.4 package, not the standalone `sky-rs` build.

- Unit tests for command parsing, path admission, contract shape (raw argv),
  engine resolution, and receipt validation.
- Existing `cargo test --manifest-path crates/sky/Cargo.toml --lib` must stay
  green.
- Run `python3 -B crates/sky/tests/launcher_apply_cli.py --binary PATH_TO_SKY_RS`
  with a package-feature build on Linux or macOS. A deterministic loopback
  fixture checks preview, rejection of a stale task, and successful apply.
  It selects host explicitly on Linux and Seatbelt on macOS; no provider
  credentials, container or external network connection are needed.
