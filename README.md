<h1 align="center"><img src="site/assets/sky-logo.svg" width="280" alt="Sky"></h1>
<p align="center"><strong>Beyond the limits.</strong><br>Scoped workers. Explicit checks. Verifiable delivery.</p>
<p align="center"><a href="docs/PLATFORMS.md">Platforms</a> · <a href="docs/RESEARCH.md">Research</a> · <a href="docs/DEVELOPMENT.ru.md">Development</a> · <a href="site/">Website source</a></p>

Sky is an experimental execution layer for AI coding agents. A parent delegates a bounded task to a worker with a dedicated context and workspace, then receives the artifact and verification evidence.

**Download Sky Beta 4.8.9** for macOS Apple Silicon, Windows x64 or Linux x64. Verify the archive against the published `SHA256SUMS`, then follow the native installation and MCP instructions. [Release packages](https://github.com/teo-nex/Sky/releases/tag/v0.1.0-beta.4.8.9) · [Installation and MCP](docs/sky-rs-port.md).

Beta 4.8.9 recovers reported usage after an interrupted worker and records whether the ChatGPT route can be reused after repeated cache misses. Long-running workers receive budget reminders. Repeated searches reuse earlier results while they remain in context. The native CLI can verify that the tools required by a project are installed in its container image.

In 4.8.8, the worker can inspect read-only binary inputs in small pages of hex bytes with offsets. This lets it identify a file format from the data in the project. A run started before setup now reports the missing setup even when disk space is low.

Sky 4.8.7 introduced checked glTF animation-track edits. It preserves Responses history while the worker model stays the same and reduces parent calls while waiting for a terminal result. Worker promotion to Terra is experimental. Include a format validator and a check of the requested behavior when generating assets.

On the four Linux Skybench practical tasks, Sky 4.8.7 and solo Codex both passed all four independent checks. Recorded usage priced at standard API rates totaled $0.10268 for Sky and $0.19386 for solo. Two overloaded parent requests returned no provider usage. Both waits are included in the observed timings. [Benchmark and limitations](https://github.com/teo-nex/Sky/releases/download/v0.1.0-beta.4.8.7%2Brelease.1/BENCHMARK.ru.md).

Install in a fresh prefix, configure an engine and sign in to ChatGPT or configure an API gateway. Run `doctor`, then register Sky once with `agent-config --codex`. For other MCP clients use the settings printed by `agent-config`. Open your existing project and ask the agent to use Sky.

macOS uses the native sandbox by default. Linux and Windows run checks in a local container backed by a pinned Linux image. Sky returns a verified candidate for review. Windows supports candidate delivery and manual application.

The [4.6 release](https://github.com/teo-nex/Sky/releases/tag/v0.1.0-beta.4.6) retains the Python-based distribution. Historical savings in [RC2 Study 2](https://github.com/teo-nex/Sky/releases/tag/v0.1.0-beta.3-rc.2%2Bstudy.2) apply to that version and its study tasks.

## Agent First · headless

With shared registration, the parent calls `sky_delegate` with the active project and task scope. Sky returns a candidate for explicit review. The [project-local MCP setup](docs/sky-rs-port.md#task-and-mcp-commands) lets the operator pin scope, checks and budgets ahead of time.

For short questions that can be answered from the conversation, the parent can answer directly when delegation is optional. For a requested Sky task, pass the scope and acceptance check once. A terminal receipt identifies the candidate and the checks that ran. Verify the delivered content against any additional user requirements.

## How it works

1. **Contract** — define the task, inputs, allowed changes and checks.
2. **Execution** — the worker reads its inputs, edits in a scoped workspace and runs checks.
3. **Delivery** — retain the result and evidence for independent review.

In the historical v359 Sky/mini-SWE-agent comparison, the parent is deterministic and uses no model tokens. Both workers receive identical public files and read them independently; source preloading is disabled. This setting measures the execution systems under matched task conditions, separately from broader parent-agent studies.

## Platform snapshots

| Platform | Agent | Research executor | Source branch |
| --- | --- | --- | --- |
| macOS | Original research runtime | Dedicated OCI research environment | [`research/sky-mini-oci-fullfeatures-v349`](https://github.com/teo-nex/Sky/tree/c4cbb58db03fa20c83d2fb923451ab41df5db4ea) |
| Linux | Native ELF, project-capable v359 | Linux OCI | [`research/sky-linux-project-v359`](https://github.com/teo-nex/Sky/tree/23da18aef0b19d7c444bbf147b4e982979832e54) |
| Windows | Native PE and Python 3.13, project-capable v359 | Linux OCI through Docker Desktop | [`research/sky-windows-project-v359`](https://github.com/teo-nex/Sky/tree/21557e58f9f58cee3f14259c5be3a1c636eb292e) |

These historical snapshots remain unchanged. The current beta combines their platform implementations in `crates/sky` with a relocatable runtime in `beta/`. The Windows agent runs natively; its executor is **Linux OCI**, not native Windows isolation. See [platform details](docs/PLATFORMS.md).

The default branch now contains the unified beta source. Historical source and outcomes remain on their named research branches. The separately qualified [Windows cleanup update](docs/WINDOWS-CLEANUP-v355.md) is published on [`research/sky-windows-cleanup-v355`](https://github.com/teo-nex/Sky/tree/82728aa08fd0f338f7798f438d804c32e9a6f5ca), with exact source and runtime helper hashes. Historical branches remain unchanged.

## Research edition — English + Русский

**[Read the full report](docs/research/REPORT.en.md)** · **[Полная русская версия](docs/research/REPORT.ru.md)**

[Research website source](site/research/en/index.html) · [Сайт на русском](site/research/ru/index.html) · [English PDF](site/research/downloads/sky-research.en.pdf) · [PDF на русском](site/research/downloads/sky-research.ru.pdf)

Fourteen chapters cover tasks, matched conditions, accounting, quality, token mechanisms, historical experiments, platform failures and validity limits. Both languages use the same [accepted aggregate dataset](research/evidence.json).

The historical **v359** controlled engineering cohort has **24 authored Python tasks**, 192 executions and 96 pairs, comparing Sky with mini-SWE-agent using Luna and DeepSeek on Windows and Linux hosts. Both agents receive identical public files and read them independently, without source preload.

| Host / model | Sky logical tokens | mini logical tokens | Sky / mini ratio [pointwise 95% CI] | Functional Sky / mini | Strict Sky / mini |
| --- | ---: | ---: | --- | --- | --- |
| Windows / Luna | 309,713 | 449,152 | 0.690× [0.539–0.856] | 24/24 · 24/24 | 24/24 · 24/24 |
| Windows / DeepSeek | 483,398 | 1,352,492 | 0.357× [0.246–0.514] | 24/24 · 24/24 | 24/24 · 22/24 |
| Linux / Luna | 227,103 | 434,387 | 0.523× [0.456–0.606] | 24/24 · 24/24 | 24/24 · 23/24 |
| Linux / DeepSeek | 395,883 | 1,058,090 | 0.374× [0.314–0.448] | 24/24 · 24/24 | 24/24 · 22/24 |

**Read the ratio:** `Sky tokens ÷ mini tokens`. `0.690×` means 69% of mini’s total, or 31% fewer logical tokens. It is not a version number. The four rows repeat the same task identities on distinct host/platform configurations; they do not measure a causal Windows-versus-Linux effect.

Task-cluster bootstrap: 20,000 samples, seed 359332; four strata analysed separately. The five strict failures were mini bytecode writes outside the permitted scope, **not functional failures**. All functional checks passed, creating a ceiling: equal population quality is not established. Logical tokens are not financial cost. The authored bank is not a clean external holdout or a real-repository benchmark.

The [historical chapter](site/research/en/lineage.html) also inventories recovered campaigns from **8–16 October 2026**, including original result/grade artifacts and older source copies. [Archive inventory](research/historical-index.json) · [CSV](site/research/downloads/historical-index.csv). These counts are preservation evidence, not newly audited performance results or measurements of the current beta. The first-ever canonical Sky source has not been established.

The report also includes the earlier 2,113-pair native-worker study, separate MBPP function cohorts, negative results and preserved unknown usage. These belong to different versions and are not pooled. For that historical research cohort, five external repository evaluators were qualified and **external model results were zero**. The current beta has a separate [multilingual repository integration record](docs/CLOSED-BETA.md); it is not pooled into those research measurements.

Exact project-capable sources: [Linux v359](https://github.com/teo-nex/Sky/tree/23da18aef0b19d7c444bbf147b4e982979832e54) (`23da18a`) and [Windows v359](https://github.com/teo-nex/Sky/tree/21557e58f9f58cee3f14259c5be3a1c636eb292e) (`21557e5`). These research measurements remain tied to those historical snapshots; they are not measurements of the unified beta.

Raw model traces, credentials, private graders, complete task banks and reference patches are excluded from this edition. Aggregate publication does not imply a fully independently reproducible benchmark release. [Methods and release boundaries](docs/RESEARCH.md).

## Development and presentation

Start with the [development notes](docs/DEVELOPMENT.ru.md), [native build provenance](docs/RESEARCH-NATIVE-v351.ru.md) and [original snapshot notes](docs/RESEARCH-BUILD-v348.ru.md). For the current beta, follow the [native installation guide](docs/sky-rs-port.md). Historical instructions still apply only to their named snapshots.

The [static website](site/) follows the supplied space/gold design direction and uses original SVG art. It contains no tracking, fabricated benchmark numbers or fake signup flow. Preview from the repository root with `python3 -m http.server 8080 --bind 127.0.0.1`, then open `/site/`. [Design tokens and assets](docs/DESIGN.md).
