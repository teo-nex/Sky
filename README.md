<h1 align="center"><img src="site/assets/sky-logo.svg" width="280" alt="Sky"></h1>
<p align="center"><strong>Beyond the limits.</strong><br>Scoped workers. Explicit checks. Verifiable delivery.</p>
<p align="center"><a href="docs/PLATFORMS.md">Platforms</a> · <a href="docs/RESEARCH.md">Research</a> · <a href="docs/DEVELOPMENT.ru.md">Development</a> · <a href="site/">Website source</a></p>

Sky is an experimental execution layer for AI coding agents. A parent delegates a bounded task to a worker with a dedicated context and workspace, then receives the artifact and verification evidence.

**Closed beta: 0.1.0-beta.2-agent.1** — Agent First packages for macOS ARM64, Windows x86-64 and Linux x86-64.
[Download the measured prerelease](https://github.com/teo-nex/Sky/releases/tag/v0.1.0-beta.2-agent.1) · [macOS ARM64 guide](https://github.com/teo-nex/Sky/blob/bb807ad6b1ff1f3bcdf04f32df07d5a6bf203988/docs/MACOS-BETA.md) · [Install / first task](beta/README.en.md) · [Установка и первая задача](beta/README.ru.md).

**Optional local diagnostics:** [English](docs/DIAGNOSTICS.en.md) · [Русский](docs/DIAGNOSTICS.ru.md) · [Standalone exporter](beta/sky-diagnostics.py). One Python file for macOS, Linux and Windows; manual ZIP export, no upload. The measured release archives remain unchanged.

The beta supports bounded repositories with explicit writable paths and operator-defined checks, including Go, Rust and Node/JavaScript toolchains as well as Python. Checks build in a disposable copy, using an explicitly pinned image with dependencies prepared before execution. It requires Python 3.11+ on the host, a compatible local gateway, and Docker on Windows/Linux or the separately qualified Podman setup on macOS ARM64. Windows checks run in Linux OCI through Docker Desktop. See the [acceptance record and limits](docs/CLOSED-BETA.md); integration tasks do not establish token savings or universal repository compatibility.

## Agent First · headless

The [Agent First add-on](beta/AGENT-FIRST.en.md) ([Русский](beta/AGENT-FIRST.ru.md)) provides project-local MCP onboarding over the same beta.2 native core. The operator fixes writable files, checks and budgets; the parent receives five Sky tools for submission, status, cancellation and candidate review. No extra desktop window, nested worker, automatic retry or auto-apply is needed. Instructions require delegation through Sky; project-local client settings disable native subagents where supported. They do not sandbox the parent or prevent bypass through unrestricted shell/network tools. [macOS / Windows / Linux packages](https://github.com/teo-nex/Sky/releases/tag/v0.1.0-beta.2-agent.1) · [Tested behavior and client-loading limits](docs/AGENT-FIRST-ACCEPTANCE.md).

## How it works

1. **Contract** — define the task, inputs, allowed changes and checks.
2. **Execution** — the worker reads its inputs, edits in a scoped workspace and runs checks.
3. **Delivery** — retain the result and evidence for independent review.

In the current Sky/mini-SWE-agent/Codex CLI comparison, the parent is deterministic and uses no model tokens. All three systems receive identical public files and read them independently; source preloading is disabled. This setting measures the execution systems under matched task conditions, separately from broader parent-agent studies.

## Platform snapshots

| Platform | Agent | Research executor | Source branch |
| --- | --- | --- | --- |
| macOS | Original research runtime | Dedicated OCI research environment | [`research/sky-mini-oci-fullfeatures-v349`](https://github.com/teo-nex/Sky/tree/research/sky-mini-oci-fullfeatures-v349) |
| Linux | Native ELF, project-capable v359 | Linux OCI | [`research/sky-linux-project-v359`](https://github.com/teo-nex/Sky/tree/research/sky-linux-project-v359) |
| Windows | Native PE and Python 3.13, project-capable v359 | Linux OCI through Docker Desktop | [`research/sky-windows-project-v359`](https://github.com/teo-nex/Sky/tree/research/sky-windows-project-v359) |

These historical snapshots remain unchanged. The current beta combines their platform implementations in `crates/sky` with a relocatable runtime in `beta/`. The Windows agent runs natively; its executor is **Linux OCI**, not native Windows isolation. See [platform details](docs/PLATFORMS.md).

The default branch now contains the unified beta source. Historical source and outcomes remain on their named research branches. The separately qualified [Windows cleanup update](docs/WINDOWS-CLEANUP-v355.md) is published on [`research/sky-windows-cleanup-v355`](https://github.com/teo-nex/Sky/tree/research/sky-windows-cleanup-v355), with exact source and runtime helper hashes. Historical branches remain unchanged.

## Current release study — 972 MAIN attempts

**[Read the white paper](docs/research/BETA2-MIRRORED.en.md)** · **[Полный отчёт на русском](docs/research/BETA2-MIRRORED.ru.md)** · [Results and original contrasts](research/beta2-mirrored-20261104/results.json) · [Outcome metadata CSV](research/beta2-mirrored-20261104/attempts.csv)

The completed mirrored study evaluates the published **0.1.0-beta.2-agent.1** packages: **27 tasks × 3 hosts × 3 systems × 2 models × 2 repeats = 972 MAIN attempts**. Another 18 DEV and 33 prior DEV attempts stay separate. Models are `codex/gpt-6-luna` and `commandcode/deepseek/deepseek-v4.1-flash`.

| System | Functional / assigned | Strict / assigned | Quality unobserved | Unknown-usage requests |
| --- | ---: | ---: | ---: | ---: |
| Sky | 315/324 (97.2%) | 300/324 (92.6%) | 4 | 2 |
| mini-SWE-agent | 312/324 (96.3%) | 275/324 (84.9%) | 5 | 4 |
| Official clean Codex CLI | 299/324 (92.3%) | 290/324 (89.5%) | 7 | 1 |

These are descriptive counts for this matrix; unobserved outcomes do not count as passes. Strict requires functional checks, scope preservation and submission. The 24 authored Python tasks are a **replication bank, not an unseen holdout**; three upstream Go/JavaScript/Rust regressions are descriptive only. Codex CLI 0.166.0 runs in **Linux OCI on all three hosts**, with built-ins retained and no personal profile. A configured daily-profile comparison remains unmeasured.

On authored DeepSeek tasks, complete logical-token totals are Sky **2,696,291**, mini **7,853,690**, Codex **17,498,419**: descriptive Sky/baseline ratios **0.3433** and **0.1541**. Pooled quality gaps prevent formal pooled intervals; this is not a money-saving or equal-quality claim. On the three upstream tasks, Codex has more strict passes (27/36) than Sky (21/36).

All failures remain: **16 original quality gaps and 7 requests with unknown usage**. Full MAIN logical-token usage is therefore **null**, with a known subtotal of **76,289,131** across 6,951 requests. Timing remains separated by host, load and parent-guard phase; no pooled speedup or causal architecture claim is made.

[Exact measured archives and SHA-256](research/beta2-mirrored-20261104/release-assets.json) · [Methods, failure record and limits](docs/research/BETA2-MIRRORED.en.md) · [Происхождение и ограничения](docs/research/BETA2-MIRRORED.ru.md)

## Historical research edition — v359 and earlier

**[Read the full report](docs/research/REPORT.en.md)** · **[Полная русская версия](docs/research/REPORT.ru.md)**

[Research website source](site/research/en/index.html) · [Сайт на русском](site/research/ru/index.html) · [English PDF](site/research/downloads/sky-research.en.pdf) · [PDF на русском](site/research/downloads/sky-research.ru.pdf)

Fourteen chapters cover tasks, matched conditions, accounting, quality, token mechanisms, historical experiments, platform failures and validity limits. Both languages use the same [accepted aggregate dataset](research/evidence.json).

The historical **v359** controlled engineering cohort has **24 authored Python tasks**, 192 executions and 96 pairs, comparing Sky with mini-SWE-agent using Luna and DeepSeek on Windows and Linux hosts. Both agents receive identical public files and read them independently, without source preload.

| Model | Fewer logical tokens with Sky vs mini |
| --- | ---: |
| Luna | **31.0–47.7%** |
| DeepSeek | **62.6–64.3%** |

Observed min–max reductions across the two tested configurations per model. These are not confidence intervals, a pooled estimate or a guaranteed saving.

**The historical v359 protocol proposed two Codex baselines:** clean native CLI and a frozen daily profile with MCP servers, skills and instructions. That cohort has no matched Codex result. The newer study above supplies a separate clean CLI-in-OCI comparison; the daily-profile condition remains unmeasured. [Protocol and qualification gates](docs/research/CODEX-COMPARISON.md) · [Coverage data](research/comparators.json). The older configured native-worker results are separate evidence, not a substitute for either baseline.

<details>
<summary>Configuration-level results and confidence intervals</summary>

| Host / model | Sky logical tokens | mini logical tokens | Sky / mini ratio [pointwise 95% CI] | Functional Sky / mini | Strict Sky / mini |
| --- | ---: | ---: | --- | --- | --- |
| Windows / Luna | 309,713 | 449,152 | 0.690× [0.539–0.856] | 24/24 · 24/24 | 24/24 · 24/24 |
| Windows / DeepSeek | 483,398 | 1,352,492 | 0.357× [0.246–0.514] | 24/24 · 24/24 | 24/24 · 22/24 |
| Linux / Luna | 227,103 | 434,387 | 0.523× [0.456–0.606] | 24/24 · 24/24 | 24/24 · 23/24 |
| Linux / DeepSeek | 395,883 | 1,058,090 | 0.374× [0.314–0.448] | 24/24 · 24/24 | 24/24 · 22/24 |

**Read the ratio:** `Sky tokens ÷ mini tokens`. `0.690×` means 69% of mini’s total, or 31% fewer logical tokens. It is not a version number. The four rows repeat the same task identities on distinct host/platform configurations; they do not measure a causal Windows-versus-Linux effect.

</details>

Task-cluster bootstrap: 20,000 samples, seed 359332; four strata analysed separately. The five strict failures were mini bytecode writes outside the permitted scope, **not functional failures**. All functional checks passed, creating a ceiling: equal population quality is not established. Logical tokens are not financial cost. The authored bank is not a clean external holdout or a real-repository benchmark.

The [historical chapter](site/research/en/lineage.html) also inventories recovered campaigns from **8–16 October 2026**, including original result/grade artifacts and older source copies. [Archive inventory](research/historical-index.json) · [CSV](site/research/downloads/historical-index.csv). These counts are preservation evidence, not newly audited performance results or measurements of the current beta. The first-ever canonical Sky source has not been established.

The report also includes the earlier 2,113-pair native-worker study, separate MBPP function cohorts, negative results and preserved unknown usage. These belong to different versions and are not pooled. For that historical research cohort, five external repository evaluators were qualified and **external model results were zero**. The current beta has a separate [multilingual repository integration record](docs/CLOSED-BETA.md); it is not pooled into those research measurements.

Exact project-capable sources: [Linux v359](https://github.com/teo-nex/Sky/tree/research/sky-linux-project-v359) (`23da18a`) and [Windows v359](https://github.com/teo-nex/Sky/tree/research/sky-windows-project-v359) (`21557e5`). These research measurements remain tied to those historical snapshots; they are not measurements of the unified beta.

Raw model traces, credentials, private graders, complete task banks and reference patches are excluded from this edition. Aggregate publication does not imply a fully independently reproducible benchmark release. [Methods and release boundaries](docs/RESEARCH.md).

## Development and presentation

Start with the [development notes](docs/DEVELOPMENT.ru.md), [native build provenance](docs/RESEARCH-NATIVE-v351.ru.md) and [original snapshot notes](docs/RESEARCH-BUILD-v348.ru.md). For the current beta, follow the [installation guide](beta/README.en.md) and [beta acceptance record](docs/CLOSED-BETA.md). Historical instructions still apply only to their named snapshots.

The [static website](site/) follows the supplied space/gold design direction and uses original SVG art. It contains no tracking, fabricated benchmark numbers or fake signup flow. Preview from the repository root with `python3 -m http.server 8080 --bind 127.0.0.1`, then open `/site/`. [Design tokens and assets](docs/DESIGN.md).

