<h1 align="center"><img src="site/assets/sky-logo.svg" width="280" alt="Sky"></h1>
<p align="center"><strong>Beyond the limits.</strong><br>Scoped workers. Explicit checks. Verifiable delivery.</p>
<p align="center"><a href="docs/PLATFORMS.md">Platforms</a> · <a href="docs/RESEARCH.md">Research</a> · <a href="docs/DEVELOPMENT.ru.md">Development</a> · <a href="site/">Website source</a></p>

Sky is an experimental execution layer for AI coding agents. A parent delegates a bounded task to a worker with a dedicated context and workspace, then receives the artifact and verification evidence.

**Guided installer candidate 0.1.0-beta.3-rc.3+onboarding.5.** Download your platform archive from a successful [candidate build on this branch](https://github.com/teo-nex/Sky/actions/workflows/sky-guided-onboarding.yml?query=branch%3Afeature%2Fsky-full-onboarding-release). [Installation and first task](beta/CHATGPT-INSTALL.md).

**[Audit 2 closed beta 0.1.0-beta.3-rc.3+audit.2](https://github.com/teo-nex/Sky/releases/tag/v0.1.0-beta.3-rc.3%2Baudit.2)** targets macOS Apple Silicon, Windows x86-64 and Linux x86-64.
[Install the beta / first task](beta/README.en.md) · [Установка беты и первая задача](beta/README.ru.md).
The [published RC2 Study 2 release](https://github.com/teo-nex/Sky/releases/tag/v0.1.0-beta.3-rc.2%2Bstudy.2) has its own installation notes and downloads.

The beta supports bounded repositories with explicit writable paths and operator-defined checks for Go, Rust, Node/JavaScript and Python. Checks build in a disposable copy, using a pinned image with prepared dependencies. The published Audit 2 beta uses Python 3.11+, a compatible local gateway and a running container engine. Windows uses Docker Desktop in Linux mode. macOS supports a running local Podman machine or Docker Desktop. The [beta.2 acceptance record](docs/CLOSED-BETA.md) covers the older beta. Token savings measured for Study 2 apply to that release and its study tasks.

## Agent First · headless

The package includes [Agent First](beta/AGENT-FIRST.en.md) ([Русский](beta/AGENT-FIRST.ru.md)) for project-local MCP onboarding. The operator fixes writable files, checks and budgets. The parent calls `sky_run` for ordinary delegation or the lifecycle tools for asynchronous jobs. Sky returns a candidate for explicit review. The optional Codex project configuration disables native subagents where the client honors it. Parent shell and network access remain under the host client policy.

## How it works

1. **Contract** — define the task, inputs, allowed changes and checks.
2. **Execution** — the worker reads its inputs, edits in a scoped workspace and runs checks.
3. **Delivery** — retain the result and evidence for independent review.

In the current Sky/mini-SWE-agent comparison, the parent is deterministic and uses no model tokens. Both workers receive identical public files and read them independently; source preloading is disabled. This setting measures the execution systems under matched task conditions, separately from broader parent-agent studies.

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

The current **v359** controlled engineering cohort has **24 authored Python tasks**, 192 executions and 96 pairs, comparing Sky with mini-SWE-agent using Luna and DeepSeek on Windows and Linux hosts. Both agents receive identical public files and read them independently, without source preload.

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

Exact project-capable sources: [Linux v359](https://github.com/teo-nex/Sky/tree/research/sky-linux-project-v359) (`23da18a`) and [Windows v359](https://github.com/teo-nex/Sky/tree/research/sky-windows-project-v359) (`21557e5`). These research measurements remain tied to those historical snapshots; they are not measurements of the unified beta.

Raw model traces, credentials, private graders, complete task banks and reference patches are excluded from this edition. Aggregate publication does not imply a fully independently reproducible benchmark release. [Methods and release boundaries](docs/RESEARCH.md).

## Development and presentation

Start with the [development notes](docs/DEVELOPMENT.ru.md), [native build provenance](docs/RESEARCH-NATIVE-v351.ru.md) and [original snapshot notes](docs/RESEARCH-BUILD-v348.ru.md). For the current beta, follow the [installation guide](beta/README.en.md) and [beta acceptance record](docs/CLOSED-BETA.md). Historical instructions still apply only to their named snapshots.

The [static website](site/) follows the supplied space/gold design direction and uses original SVG art. It contains no tracking, fabricated benchmark numbers or fake signup flow. Preview from the repository root with `python3 -m http.server 8080 --bind 127.0.0.1`, then open `/site/`. [Design tokens and assets](docs/DESIGN.md).
