<h1 align="center"><img src="site/assets/sky-logo.svg" width="280" alt="Sky"></h1>
<p align="center"><strong>Beyond the limits.</strong><br>Scoped workers. Explicit checks. Verifiable delivery.</p>
<p align="center"><a href="docs/PLATFORMS.md">Platforms</a> · <a href="docs/RESEARCH.md">Research</a> · <a href="docs/DEVELOPMENT.ru.md">Development</a> · <a href="site/">Website source</a></p>

Sky is an experimental execution layer for AI coding agents. A parent delegates a bounded task to a worker with a dedicated context and workspace, then receives the artifact and verification evidence.

## Closed beta

**[Download Sky / Установить Sky](https://github.com/teo-nex/Sky/releases/tag/v0.1.0-beta.3-rc.3%2Bchatgpt.1)**

Choose the archive for Windows x64, macOS Apple Silicon or Linux x64. Extract it, open the installer and sign in with ChatGPT in your browser. Python is included. Running a task requires an eligible ChatGPT plan with available usage and a running Docker engine. On macOS, an existing Podman machine also works.

### Manual gateway setup

**Gateway beta — `0.1.0-beta.3-rc.3+audit.3`.** Use this route when you already run a local OpenAI-compatible gateway. [Download from Actions](https://github.com/teo-nex/Sky/actions/runs/45280046217#artifacts) · [Installation (EN)](https://github.com/teo-nex/Sky/blob/27caf5009200f2d7b6e7e4d5920d2c25c183ab42/beta/README.en.md) · [Установка (RU)](https://github.com/teo-nex/Sky/blob/27caf5009200f2d7b6e7e4d5920d2c25c183ab42/beta/README.ru.md).

**Study 2 release — `0.1.0-beta.3-rc.2+study.2`.** This build pins selected research input files to their study hashes. [GitHub release and checksums](https://github.com/teo-nex/Sky/releases/tag/v0.1.0-beta.3-rc.2%2Bstudy.2) · [Installation guide](beta/README.en.md) · [Установка и первая задача](beta/README.ru.md).

| Host | Archive suffix | Runtime for checks |
| --- | --- | --- |
| macOS Apple Silicon | `macos-arm64.tar.gz` | Existing Podman machine |
| Windows x86-64 | `windows-x86_64.zip` | Docker Desktop in Linux containers mode |
| Linux x86-64 | `linux-x86_64.tar.gz` | Docker |

Install Python 3.11+ and have a local OpenAI-compatible gateway with streaming tool calls. Verify the archive against `SHA256SUMS`, extract it, and run `install.py --prefix` with a new directory. Use `sky.py setup` and `sky.py doctor` before connecting your first project. On Windows, add the directory containing `docker.exe` to PATH before setup if Docker Desktop is installed outside Program Files.

## Connect Codex

Use the command shown by the installer and add `agent-init --codex` with the project path, writable files and an acceptance check. Then run `agent-doctor`. Reload the trusted project in Codex and call `sky_policy` to confirm the MCP server loaded. For a first task, delegate a small change through `sky_run` and review the returned candidate and check results. [Project setup](https://github.com/teo-nex/Sky/blob/6eb9787c39216e9ddbc3c5efa5cf81595014a317/beta/CHATGPT-INSTALL.md).

## How it works

1. **Contract** — define the task, inputs, allowed changes and checks.
2. **Execution** — the worker reads its inputs, edits in a scoped workspace and runs checks.
3. **Delivery** — retain the result and evidence for independent review.

In the v359 Sky/mini-SWE-agent comparison, the parent was deterministic and used no model tokens. Both workers received identical public files and read them independently with source preloading disabled.

## Platform snapshots

| Platform | Agent | Research executor | Source branch |
| --- | --- | --- | --- |
| macOS | Original research runtime | Dedicated OCI research environment | [`research/sky-mini-oci-fullfeatures-v349`](https://github.com/teo-nex/Sky/tree/research/sky-mini-oci-fullfeatures-v349) |
| Linux | Native ELF, project-capable v359 | Linux OCI | [`research/sky-linux-project-v359`](https://github.com/teo-nex/Sky/tree/research/sky-linux-project-v359) |
| Windows | Native PE and Python 3.13, project-capable v359 | Linux OCI through Docker Desktop | [`research/sky-windows-project-v359`](https://github.com/teo-nex/Sky/tree/research/sky-windows-project-v359) |

These historical snapshots remain unchanged. The current beta combines their platform implementations in `crates/sky` with a relocatable runtime in `beta/`. The Windows agent runs natively; its executor is **Linux OCI**, not native Windows isolation. See [platform details](docs/PLATFORMS.md).

The default branch now contains the unified beta source. Historical source and outcomes remain on their named research branches. The separately qualified [Windows cleanup update](docs/WINDOWS-CLEANUP-v355.md) is published on [`research/sky-windows-cleanup-v355`](https://github.com/teo-nex/Sky/tree/research/sky-windows-cleanup-v355), with exact source and runtime helper hashes. Historical branches remain unchanged.

## Research edition — English + Русский

**[Read the full report](docs/research/REPORT.en.md)** · **[Полная русская версия](docs/research/REPORT.ru.md)**

[Research website source](site/research/en/index.html) · [Сайт на русском](site/research/ru/index.html) · [English PDF](site/research/downloads/sky-research.en.pdf) · [PDF на русском](site/research/downloads/sky-research.ru.pdf)

Fourteen chapters cover tasks, matched conditions, accounting, quality, token mechanisms, historical experiments, platform failures and validity limits. Both languages use the same [accepted aggregate dataset](research/evidence.json).

The **v359** controlled engineering cohort has **24 authored Python tasks**, 192 executions and 96 pairs, comparing Sky with mini-SWE-agent using Luna and DeepSeek on Windows and Linux hosts. Both agents receive identical public files and read them independently, without source preload.

| Host / model | Sky logical tokens | mini logical tokens | Sky / mini ratio [pointwise 95% CI] | Functional Sky / mini | Strict Sky / mini |
| --- | ---: | ---: | --- | --- | --- |
| Windows / Luna | 309,713 | 449,152 | 0.690× [0.539–0.856] | 24/24 · 24/24 | 24/24 · 24/24 |
| Windows / DeepSeek | 483,398 | 1,352,492 | 0.357× [0.246–0.514] | 24/24 · 24/24 | 24/24 · 22/24 |
| Linux / Luna | 227,103 | 434,387 | 0.523× [0.456–0.606] | 24/24 · 24/24 | 24/24 · 23/24 |
| Linux / DeepSeek | 395,883 | 1,058,090 | 0.374× [0.314–0.448] | 24/24 · 24/24 | 24/24 · 22/24 |

**Read the ratio:** `Sky tokens ÷ mini tokens`. `0.690×` means 69% of mini’s total, or 31% fewer logical tokens. It is not a version number. The four rows repeat the same task identities on distinct host/platform configurations; they do not measure a causal Windows-versus-Linux effect.

Task-cluster bootstrap: 20,000 samples, seed 359332; four strata analysed separately. The five strict failures were mini bytecode writes outside the permitted scope, **not functional failures**. All functional checks passed, creating a ceiling: equal population quality is not established. Logical tokens are not financial cost. The authored bank is not a clean external holdout or a real-repository benchmark.

The [historical chapter](site/research/en/lineage.html) also inventories recovered campaigns from **8–16 October 2026**, including original result/grade artifacts and older source copies. [Archive inventory](research/historical-index.json) · [CSV](site/research/downloads/historical-index.csv). These counts are preservation evidence, not newly audited performance results or measurements of the current beta. The first-ever canonical Sky source has not been established.

The report also includes the earlier 2,113-pair native-worker study, separate MBPP function cohorts, negative results and preserved unknown usage. These belong to different versions and are not pooled. For that historical research cohort, five external repository evaluators were qualified and **external model results were zero**. The multilingual repository integration record covers beta.2. [Beta.2 integration record](docs/CLOSED-BETA.md).

Exact project-capable sources: [Linux v359](https://github.com/teo-nex/Sky/tree/research/sky-linux-project-v359) (`23da18a`) and [Windows v359](https://github.com/teo-nex/Sky/tree/research/sky-windows-project-v359) (`21557e5`). These research measurements remain tied to those historical snapshots; they are not measurements of the unified beta.

Raw model traces, credentials, private graders, complete task banks and reference patches are excluded from this edition. Aggregate publication does not imply a fully independently reproducible benchmark release. [Methods and release boundaries](docs/RESEARCH.md).

## Development and presentation

Start with the [development notes](docs/DEVELOPMENT.ru.md), [native build provenance](docs/RESEARCH-NATIVE-v351.ru.md) and [original snapshot notes](docs/RESEARCH-BUILD-v348.ru.md).

The [static website](site/) follows the supplied space/gold design direction and uses original SVG art. It contains no tracking, fabricated benchmark numbers or fake signup flow. Preview from the repository root with `python3 -m http.server 8080 --bind 127.0.0.1`, then open `/site/`. [Design tokens and assets](docs/DESIGN.md).
