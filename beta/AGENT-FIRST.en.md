# Sky Agent First 0.1.0-beta.3 — headless integration

On macOS Apple Silicon the native core uses an existing local Linux arm64 OCI VM. On Windows x86-64, checks run through Docker Desktop. On Linux x86-64, they use Docker.

Each platform package includes the native core and the project-local MCP adapter. Python 3.11+ and an operator-pinned toolchain image are required.

Install into a **new** directory using `install.py`, then run `sky.py setup` as described in README.en.md. Provide a local OpenAI-compatible gateway and its key through the environment. The gateway must be available on the same machine as this MCP server. A remote gateway bridge for MCP is not included; the separate `run --stdio` operator transport remains available. Never put keys in project configuration or prompts.

## Project onboarding

Replace absolute paths and choose acceptance commands and writable paths for your repository:

```sh
python -I -B /absolute/sky/sky.py agent-init --project /absolute/project --write src/example.py --check 'python3 -I -B tests.py' --check-input tests.py --max-jobs 8 --max-parallel 2 --codex
python -I -B /absolute/sky/sky.py agent-doctor --project /absolute/project
```

On Windows use `python -I -B C:\path\sky\sky.py` and Windows absolute paths; acceptance commands still name tools in the pinned Linux image. The commands are parsed into argv, without a shell. Add repeated `--write`, `--create` and `--check` options as needed. `--create` accepts only absent files beneath existing directories.

Repeat `--check-input` for acceptance files that must remain unchanged across jobs. Each must be outside the writable scope. Sky rejects a changed acceptance input before registering the job. List any additional files that define your acceptance criteria.

Successful results carry a revision and the SHA-256 of `state/VERIFIED-CANDIDATE.json`. Sky checks the candidate again on retrieval. A missing or modified candidate returns `CANDIDATE_INVALIDATED`. Following an interrupted server, saved unfinished jobs report `INTERRUPTED` and keep their evidence and consumed slots.

The terminal result summarizes worker token usage as complete, partial, or unknown.
`worker_telemetry` reports measured worker request body bytes and, when available,
the context limit or symbolic protocol failure. Match `request_id` in MCP with
`run_id` in the launcher receipt. Parent-client usage is recorded by the client.

Use the compact `sky_run` response or pass `summary_only: true` to `sky_result`.
`summary_json_bytes` measures the compact JSON before that size field is added.
Retain raw evidence on disk. Capture acceptance logs to disk and read a bounded
excerpt when reviewing a failure. For parallel sibling candidates on one baseline,
review the combined diff and run acceptance on an integration branch before
transferring the changes to the source project.

Add `--include-build-file build/source.txt` at `agent-init` to select an exact
read-only file from a normally excluded `build` directory.

`agent-init` writes a bounded `.sky-agent/policy.json` and appends parent instructions to `AGENTS.md`, retaining exact originals for removal. `--codex` also adds `.codex/config.toml`: a stdio `sky` MCP server and both `features.multi_agent = false` and `features.multi_agent_v2 = false`. Existing `[features]` settings or an existing Sky server cause an explicit merge conflict before any write. Home/global configuration, PATH, auth and services are never edited. Trust/reload the project in the client, then call `sky_policy`; a file written or a successful doctor is not proof that the client loaded it. Client policies and command-line overrides may take precedence.

## MCP tools

| Tool | Operation |
| --- | --- |
| `sky_policy` | Inspect the operator-fixed model/configuration hashes, writable scope, checks and limits. |
| `sky_run` | Submit once and receive the terminal state, candidate and evidence location when the worker finishes. The candidate is never applied automatically. Available unless parent feedback is enabled. |
| `sky_submit` | Submit `{request_id, task}`; no authority overrides. |
| `sky_status` | Poll RUNNING, SUCCEEDED, FAILED or CANCELLED. |
| `sky_cancel` | Request cooperative cancellation; poll to a terminal receipt. |
| `sky_result` | Retrieve the candidate and evidence paths; inspect before applying. |

The policy can declare up to 64 writable paths and 16 checks. A task may contain up to 1,000 Unicode characters. Validation failures are returned before a job is registered. Terminal failures include an actionable diagnostic when Sky emits one.

Submission IDs are idempotent for the same task, persist across normal server restarts and reject reuse for a different task. The lifetime job budget is not reset by restarting. Concurrency is bounded; full admission fails instead of hiding a queue. No automatic retry, fallback, nested worker or auto-apply is offered. EOF/SIGTERM requests cooperative cancellation and drains owned workers. Abandoned locks or jobs without final receipts require inspection; they are not silently retried. Evidence remains under the installation's `runs` directory.

The operator fixes files, checks and model before delegation. Per worker: 32 requests, 96 tool calls, 600 seconds, 192,000 UTF-8 context bytes and 12,000 output tokens per request. This is an upper bound, not a reservation or financial price. Use `sky_result` to distinguish verified delivery from a failed/cancelled attempt.

## Enforcement boundary

The parent instructions require every additional coding agent to go through Sky, with no direct model/agent fallback. Codex configuration disables its native multi-agent tools in clients that honor the documented setting. **This is not an OS sandbox for the parent.** A parent with shell/network access can bypass an editable project policy. Sky enforces the worker's sealed file scope, checks and budgets; stronger parent bypass prevention needs a separately restricted client/tool gateway. This package does not claim it.

To undo the integration:

```sh
python -I -B /absolute/sky/sky.py agent-remove --project /absolute/project
```

Removal refuses edited policy/configuration/backups or unknown integration files, restores exact originals and keeps job evidence. Stop the client/server before removal.

Compatibility references: [Codex configuration](https://learn.chatgpt.com/docs/config-file/config-reference), [subagent settings](https://learn.chatgpt.com/docs/agent-configuration/subagents), [MCP stdio](https://modelcontextprotocol.io/specification/2025-11-25/basic/transports). This is a headless tool named Sky in the client, with no separate desktop window. Both native multi-agent backends are disabled explicitly because an enabled v2 feature can take precedence over legacy settings. Reloading/trusting the actual client remains a separate acceptance step.
