# Agent First adapter acceptance

The `0.1.0-beta.2-agent.1` add-on uses the unchanged `0.1.0-beta.2` native core. Its headless MCP server adds project-local onboarding, five tools and bounded delegation. [English setup](../beta/AGENT-FIRST.en.md) · [Полная инструкция на русском](../beta/AGENT-FIRST.ru.md).

## What was exercised

Fresh package installation and the actual MCP → native Sky → Docker/OCI verification chain passed on both test hosts. Windows uses native PE and host Python with Linux OCI checks through Docker Desktop; Linux uses native ELF and Docker. This does not establish native Windows sandboxing.

| Check | Windows | Linux |
| --- | --- | --- |
| Fresh package installation and manifest verification | Passed | Passed |
| MCP initialization and five declared tools | Passed | Passed |
| Native core ran the declared check in OCI | Passed | Passed |
| Duplicate request ID did not execute again | Passed | Passed |
| Submission could not add `apply` authority | Rejected | Rejected |
| Cancellation of a native worker while its SSE response was held | Passed, about 0.28 s | Passed, about 0.27 s |
| Server EOF drained and exited with code 0 | Passed | Passed |
| Project stayed unchanged; removing integration restored original files | Passed | Passed |

The response server in this acceptance test was a **deterministic local protocol fixture**, with two fixture requests per host and **zero provider/model inference calls**. It emitted a verification tool call and held the cancellation response. These are real installation, process, protocol and OCI checks, not new measurements of model quality, token savings or task-solving ability. The separate beta.2 real-repository integration record remains in [CLOSED-BETA.md](CLOSED-BETA.md).

Sixteen offline adapter tests cover scope/configuration conflicts, exact restoration, changed-policy refusal, request idempotence, lifetime limits, concurrency, child cancellation, exclusive server ownership and unfinished-job refusal. Seventeen existing beta wrapper tests also passed. Native source and binary hashes remain tied to beta.2.

## Client loading and enforcement limits

The generated project configuration declares the `sky` stdio MCP server, disables both native multi-agent feature flags and sets `[agents] enabled = false`. The installed Codex CLI accepted the two false feature overrides. A separate app-server `config/read` check confirmed that **an untrusted project's configuration is skipped**; no home/global trust setting was edited to make that check pass. Actual desktop client loading and a user session's effective tool list have **not** been accepted by this test.

The operator must trust and reload the project in the client, then call `sky_policy`. Writing files or running `agent-doctor` does not prove that the client has loaded them. Client policy and command-line overrides can take precedence. The MCP gateway must be available on the server's own host; this adapter does not add a remote gateway tunnel.

The parent instructions require every additional coding agent to use Sky. They do **not** provide an OS boundary for a parent with unrestricted shell/network access. Worker scope, checks and budgets are enforced by Sky; parent bypass prevention is not claimed. Candidates are never auto-applied, and failed/unfinished jobs are never silently replayed.

## Package fingerprints

| Package | SHA-256 |
| --- | --- |
| `sky-0.1.0-beta.2-agent.1-windows-x86_64.zip` | `3a3fa2e012b1f9dc37cea23f22ca2afdde390384f92905c45328080cc2d61abe` |
| `sky-0.1.0-beta.2-agent.1-linux-x86_64.tar.gz` | `92f8fb1cf6bcf2fde4ce26179e34f997fa784238b0030d59f0b915f53069c876` |

Preserved failed fixture attempts are retained in the private local provenance, not counted as passing runs. No research task bank, private grader, credential or raw model response is included in these packages or this acceptance summary.
