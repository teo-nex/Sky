<h1 align="center"><img src="site/assets/sky-logo.svg" width="280" alt="Sky"></h1>
<p align="center"><strong>Beyond the limits.</strong><br>Delegate a code change. Check the result. Review it before it lands.</p>
<p align="center"><a href="docs/README.md">Documentation</a> · <a href="docs/QUICKSTART.ru.md">Инструкция на русском</a> · <a href="docs/FIRST-TASK.md">First task</a> · <a href="docs/sky-rs-port.md">CLI &amp; MCP</a> · <a href="https://github.com/teo-nex/Sky/releases/tag/v0.1.0-beta.4.9.2">Beta 4.9.2</a></p>

Sky is a native Rust tool for delegating work from a coding agent or the command line. Pick the files a worker can change, supply the inputs it needs and give it a command to run. The worker edits a separate copy. Your agent gets the proposed files, check results and a record of the run.

For example, you can ask a worker to fix a search filter while keeping the tests read-only. Through MCP, the original project stays untouched until you transfer the changes.

## Install Sky Beta 4.9.2

Download one archive and [SHA256SUMS](https://github.com/teo-nex/Sky/releases/download/v0.1.0-beta.4.9.2/SHA256SUMS) into an empty directory. Allow at least 5 GiB of free space on the installation volume.

| Download | Where checks run | Applying changes |
| --- | --- | --- |
| [macOS · Apple Silicon](https://github.com/teo-nex/Sky/releases/download/v0.1.0-beta.4.9.2/sky-native-0.1.0-beta.4.9.2-macos-arm64.tar.gz) | Native macOS sandbox | Manual transfer or CLI `run --apply` |
| [Linux · x64](https://github.com/teo-nex/Sky/releases/download/v0.1.0-beta.4.9.2/sky-native-0.1.0-beta.4.9.2-linux-x86_64.tar.gz) | Docker or local Podman with a pinned image | Manual transfer or CLI `run --apply` |
| [Windows · x64](https://github.com/teo-nex/Sky/releases/download/v0.1.0-beta.4.9.2/sky-native-0.1.0-beta.4.9.2-windows-x86_64.tar.gz) | Docker Desktop in Linux container mode | Manual transfer |

1. [Verify the archive and install](docs/sky-rs-port.md#build-and-install) into a new directory. No Rust toolchain is required.
2. [Configure a check engine and model](docs/sky-rs-port.md#configure-a-check-engine-and-model). Choose ChatGPT sign-in or an API provider. Run `doctor` and look for `"ok": true`.
3. For Codex, run `"$SKY" agent-config --codex` in the same shell, or `& $sky agent-config --codex` in PowerShell. Open a new session and look for `sky_delegate`. For other clients, [print the MCP settings](docs/sky-rs-port.md#delegate-a-task-through-mcp).

**Upgrading the optional WebSocket bridge?** Replace `sky-responses-ws.mjs` with the copy from the 4.9.2 archive and restart the bridge. This release closes temporary connections when overlapping requests finish. [Release checks](docs/PLATFORMS.md#sky-beta-492)

## Give your agent a task

For a project with `search.py` and `test_search.py`, try this prompt. The check environment needs Python 3. A delegation can send selected content to your model provider and consume quota.

> Use Sky to fix the empty filter in search.py. An empty filter should return every item in its original order. Only edit search.py. Include test_search.py as a check input. Run `python3 -B -m unittest test_search`. Show me the proposed change and check results before applying anything.

**Starting from an empty directory?** [Try a complete example](docs/FIRST-TASK.md) with one test file, a copyable MCP request and an expected result.

| What happened | What to do |
| --- | --- |
| `SUCCEEDED` | Inspect `candidate` and `checks`. Review behavior beyond the supplied tests before transferring the files. |
| Your client disconnected | Call `sky_result` with the original `project` and `request_id`. Look under `final.result` when the job finishes. A new ID can start a second paid run. |
| A check failed | Inspect the command, exit code and inputs. [Read the run record (RU)](docs/RUN-DIAGNOSTICS.ru.md) or [check the tools in your image](docs/sky-rs-port.md#verifying-that-a-check-image-has-the-tools-a-project-needs). |

## How Sky works

CLI and MCP share the rules that turn a task into a contract. Sky snapshots the inputs, runs the worker and checks the proposed result against the recorded revision. The worker has its own model context. The parent can ask for the full result later using the same request ID.

[Architecture (RU)](docs/ARCHITECTURE.ru.md) · [Build and test (RU)](docs/DEVELOPMENT.ru.md) · [CI](docs/ci.md) · [MPL 2.0](LICENSE)

## Benchmarks

In the **4.9** Skybench study, Pi with Sky passed **47 of 49 attempts** across 19 tasks. Pi alone passed **49 of 49**. At the study’s fixed API rates, Pi with Sky cost **54.1–54.6% less** across all attempts, including failed attempts and worker calls. These figures describe that client, workload and version. [Scoring corrections, costs and earlier studies](docs/BENCHMARKS.md) · [Research methods](docs/RESEARCH.md)
