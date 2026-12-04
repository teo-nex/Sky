# Standalone Rust client

For a first installation of Beta 4.8.9, the Russian quick start includes archive verification, ChatGPT sign-in, a check engine for each supported OS and MCP registration. [Пошаговая установка](QUICKSTART.ru.md) · [Platform support](PLATFORMS.md)

`sky-rs` is the user-facing binary in the standalone Sky beta. Install it into a **new** prefix. It contains the launcher, worker, provider adapters, checks and MCP server. No bundled Python, `sky.py`, or separate Sky core executable is required. Python is a project dependency only when a selected check uses it. Do not install this binary over a packaged beta installation or point its uninstaller at one.

## Build and install

Get the [Beta 4.8.9 packages](https://github.com/teo-nex/Sky/releases/tag/v0.1.0-beta.4.8.9) or open the [Latest release](https://github.com/teo-nex/Sky/releases/latest). Choose your OS, compare the archive digest with that release’s `SHA256SUMS`, then extract it. Run `./sky-rs install --prefix "$HOME/.sky-native"` (on Windows PowerShell, `.\sky-rs.exe install --prefix "$env:USERPROFILE\.sky-native"`).

To build from source, use a current stable Rust toolchain:

```sh
cargo build --release --locked --manifest-path crates/sky/Cargo.toml --features standalone-client --bin sky-rs
crates/sky/target/release/sky-rs install --prefix "$HOME/.sky-native"
SKY="$HOME/.sky-native/bin/sky-rs"
"$SKY" verify
```

For a downloaded binary, compare its SHA-256 with an independently trusted digest **before executing it**. `install --sha256 DIGEST` also checks the running binary before creating the prefix. `verify` detects changes relative to the local installation receipt; it is not a publisher signature. On Windows the executable name ends in `.exe`.

When upgrading, use a fresh prefix and run `setup` there. If `agent-config --codex` reports `Existing Sky registration differs; merge manually`, run `agent-config` from the new installation. Update the existing `[mcp_servers.sky]` entry using the returned `codex_toml`, then repeat registration and open a fresh client session. Both `command` and the `--base` argument should point to the new installation.

## Configure a check engine and model

On macOS, for example:

```sh
"$SKY" setup --native-sandbox --chatgpt --reasoning-effort medium
"$SKY" doctor
"$SKY" agent-config              # Print MCP settings without modifying a client
```

New ChatGPT installations select `gpt-6-luna` when listed, then `gpt-6.1-terra`. To select Sol or another listed model, pass its exact name with `--model`. Existing installations keep their configured model. ChatGPT setup opens the browser if no session exists and checks the requested model against the account's catalog. `chatgpt-login`, `chatgpt-models` and `chatgpt-logout` manage the same installation-local session. Doctor checks catalog membership without generating a completion. For an API-key installation, `doctor --check-model` does send one completion and can consume quota. The worker receives a per-run token, not the gateway key or OAuth access token.

On Linux, select Docker or Podman, a local socket, and an immutable, volume-free Linux toolchain image. The image must include `/usr/bin/timeout`, `/bin/sh`, `tar`, and the tools needed by the checks. For example, with an existing local Docker daemon:

```sh
"$SKY" setup --engine docker --image "$PINNED_IMAGE" --pull-image \
  --provider custom --base-url "$PROVIDER_URL" --key-env SKY_API_KEY --model "$MODEL"
"$SKY" doctor
```

`PINNED_IMAGE` must be `repository@sha256:<digest>` to pull; an already installed `sha256:<image-id>` works without `--pull-image`. Podman and macOS container users must also pass `--engine-endpoint unix:///absolute/path/to/socket`. Windows uses the Docker Desktop Linux engine pipe. Runtime checks use a disposable container and a streamed workspace archive, not a host bind mount. Networked `prepare-image` and privileged `prepare-engine --install-engine` are separate **operator-only** actions; neither runs on behalf of the worker. `--engine host` is not a sandbox: use it explicitly only for trusted checks.

On Windows, pull the pinned image in a PowerShell session that has access to Docker Desktop. Once `docker image inspect` finds it, pass the same image reference to `setup --engine docker --image … --chatgpt`. This also works for remote sessions where Docker's credential helper cannot open the interactive user's registry credentials.

## Verifying that a check image has the tools a project needs

`prepare-image` knows nothing about `policy.checks`: a policy belongs to a project and is created separately. A run therefore discovers a missing tool only through its pre-flight probe, after the task has been admitted. For a large project that can mean rebuilding an image, or fixing the engine marker, per attempt.

`verify-image` closes that gap as a separate operator action:

```sh
"$SKY" verify-image --image sky-project:beta2 \
  --check "cargo test --offline" --check "npm test"
```

It resolves each declared command's `argv[0]` inside one restricted container, using the same probe a run performs, so a passing result matches what the run will observe. It does not execute the acceptance commands themselves.

Exit status and the final JSON line:

- `0` with `"ok":true`, `checked` and `executables` — every tool is present.
- `1` with `"error":"CHECK_EXECUTABLE_MISSING"`, `check_id`, `executable`, `affected_checks` and `next_step` — the image lacks a tool. `affected_checks` lists every declared check that resolves to the same executable, so a multi-check policy is diagnosed in one pass.
- `2` for usage or image-resolution errors.

`--image` accepts a tag (`sky-project:beta2`) or a full `sha256:<id>`. A tag is resolved through the local engine first, so the report and the probe always refer to the same image.

## Output budget and `OUTPUT_LIMIT`

`max_output_tokens` is the ceiling for a **single model response**, and a reasoning model charges its thinking against that same budget. The default is 12000, which is enough for a small edit and not enough for a task that has to emit a large file.

When the reply is cut at `finish_reason: length`, the run ends as `OUTPUT_LIMIT`. Read the run's telemetry before assuming the task was too hard:

```sh
sky-rs watch --follow        # then inspect events.jsonl
```

A `model_response` event carrying `output_tokens` equal to the configured ceiling together with a high `reasoning_tokens` means the budget, not the model, was the limit. Roughly half the reply budget can go to reasoning on a reasoning model, so a 12000 ceiling can leave only ~5000 tokens for the deliverable.

Raise it at installation time, or change it later on the existing installation
without rebuilding anything:

```sh
"$SKY" config --max-output-tokens 32000
```

`setup` is deliberately one-shot, so this command exists for the case where the
installation is already in service. It changes only the output budget and
leaves the model, engine, image and key untouched.

Or at installation time:

```sh
"$SKY" setup ... --max-output-tokens 40000
```

Accepted range is 1-64000. The value is validated before the installation is written, and the ceiling is enforced in one place (`MAX_OUTPUT_TOKENS_CEILING`) so the config parser and the model catalog cannot disagree.

The default deliberately stays at 12000: raising it changes what a run is allowed to spend, so it is an explicit operator decision rather than a silent change.

## Reading binary inputs

For a read-only input containing a NUL byte or invalid UTF-8, the worker's `code_read` displays hexadecimal bytes with their offsets. Each numbered row covers up to 16 bytes. Use `start` and `end` for a row range, or follow `next` for another page. Each binary page contains at most 1,024 display characters.

## ChatGPT cache diagnostics

With ChatGPT sign-in, read the run's `events.jsonl`. Each `responses_prefix` event reports the matching leading input items and their serialized size compared with the preceding request. Each `responses_usage` records the token counts the provider returned. Only the provider's cached-input count measures a cache hit. Compare the first and subsequent turns separately, and record the worker model and provider. In 4.8.7, `model_unchanged` in the prefix event identifies whether the model stayed the same. A change of model excludes model-specific response IDs and encrypted reasoning from local replay. Budget the first call to the new model at its uncached input rate until its receipt reports a hit. An absent count is unknown. The direct Responses adapter uses automatic cache routing by default. An operator can supply `SKY_PROMPT_CACHE_KEY` to group requests explicitly. Prefix diagnostics contain counts and flags and omit message bodies and key values.

For a ChatGPT worker with a stable prefix and at least 1,024 previously reported input tokens, two consecutive reported zero reads trigger a bounded recovery attempt if the server provided a turn-routing token. Sky echoes that token on the next ordinary tool round trips. Two further consecutive misses suppress the attempt for the rest of that user turn. A new task, model or credential resets routing state. No additional inference requests are made. `turn_state_sent` and `turn_state_available` are booleans. Use `previous_input_is_prefix` to distinguish a changed request from a provider miss on a reusable prefix.

Per-run receipts include reported cache writes and their 30-minute and 12-hour breakdown when available. `known_tokens` can recover paid work from the event stream after an interrupted worker. A missing counter stays unknown. Input includes cached tokens. Cache writes and reads are distinct subsets of input.

## Task and MCP commands

For a short text deliverable, set `--return-file PATH` on `agent-init` or pass `return_file` to `sky_delegate`. The path must be in the job's exact write or create scope. After successful verification the terminal reply includes `verified_artifact` with the path, byte count, SHA-256 and UTF-8 `untrusted_content`. Clients can display it without a second read. Binary files, missing files and content over 4096 bytes use the standard candidate receipt. Treat artifact text as project data.

For Docker and Podman, Sky checks that each required check command exists in the pinned image before calling the worker model. If the receipt reports `CHECK_EXECUTABLE_MISSING`, use `check_id` and `executable` to identify the check. Choose an equivalent command supplied by the image, or configure an image containing the required tool and rerun. For a check such as `sh -c ...`, Sky can confirm the shell up front. Commands inside the script run during verification. If the session ends after a check fails, `last_failed_check` can carry its ID and exit code alongside the session error.

- `run --project DIR --task TEXT --write FILE --check COMMAND` returns the verified candidate. `--task-file`, `--task-stdin`, `--scoped` and explicit read/create paths are supported. On macOS and Linux, add `--apply` only if source edits are intended. On Windows, review and transfer the verified candidate yourself.
- `work --prepare` creates a dedicated `Inputs` directory; add `TASK.md` and use `work` to produce a Markdown report. `watch [RUN_ID] [--follow]` reads local run evidence.
- `agent-config --codex` registers the session-scoped MCP server. `agent-init` instead generates a fixed-project policy; `--project-local` or `--codex` also installs project integration files. Use `agent-doctor` / `agent-remove` for the corresponding project or policy. Remove project integrations before uninstalling their prefix.
- `connect --codex --codex-handoff-only` with an explicit project scope installs the read-only plan profile. Reconnect with the project or the policy path and digest. Connection checks use zero model calls.
- Codex integration places the Sky block at the start of the active root instructions, including a nonempty `AGENTS.override.md`. After editing that file, remove the whole block from its opening through closing HTML comment and keep your own changes. Run `agent-remove --project PATH` again to finish removal. Project removal preserves independently issued fixed policies. For older registrations with uncertain policy ownership, the operator can explicitly revoke a leftover policy by digest.
- `serve --session-projects` supports bounded delegation to the active project, using the configured worker model and a default ceiling of 192,000 context bytes. The operator can append `--allow-model NAME` (repeat per permitted model) and `--max-context-bytes N` (1–512,000) to the MCP server launch arguments. Each `sky_delegate` request may select a granted model and a context limit within the ceiling. With no requested limit it receives the smaller of 192,000 and the operator ceiling. `serve --policy PATH --policy-sha256 HASH` launches only native workers. `connect`, `onboard`, and `demo --allow-model-calls` provide fixed-policy setup and a disposable task.
- `benchmark --against codex --codex-home DIR --model NAME --allow-model-calls` runs **two real model-backed arms** and writes `BENCHMARK.json`. It is not part of installation or readiness checks. The author's [core benchmarks](NATIVE-RUST-BENCHMARKS.md) remain development tools, not installation dependencies. The report exposes coverage in `usage.state` and origin in `usage.usage_evidence`. When both arms pass, `sky_minus_codex_tokens` includes each input, output or cached-input delta for which all three participants report that counter on every attempt. A missing output count can leave input and cache deltas intact. The arm receipts retain any partial sums and estimates. The legacy `worker_reasoning_effort` and the explicit `worker_reasoning.configured` both contain the configured worker effort. `worker_reasoning.recorded_request_fields` counts included levels, omitted fields and unknown values across recorded worker requests. With no route receipts this field is `null`. The provider’s actual choice is unknown and appears as `worker_reasoning.provider_selected: null`.
- `uninstall --yes` requires a verified installation receipt. Nonempty run evidence requires explicit `--purge`. On Windows invoke uninstall from the original binary outside the installation.

## Verification boundary

The [stage-one notes](sky-rs-stage1.md) and [recorded benchmark results](../benchmarks/results/pr22-linux-macos.json) describe earlier revisions. They do **not** establish OAuth interoperability, container isolation, performance or parity for this revision. The release notes list the qualification for the downloadable artifacts. Old release archives, research scripts and comparison harnesses are retained; they are not repackaged as native releases.

Current local optimization measurements are in [sky-rs-optimization-20261129.md](sky-rs-optimization-20261129.md). They cover an earlier candidate’s dependency count, footprint, large-tree A/B, startup and macOS native-task performance.
