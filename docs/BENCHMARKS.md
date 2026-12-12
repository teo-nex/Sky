# Sky benchmarks and historical releases

[Documentation](README.md) · [Current platform checks](PLATFORMS.md) · [Research methods](RESEARCH.md)

Each study below describes a specific version, client and set of tasks. For Beta 4.9.2, see the [package qualification record](https://github.com/teo-nex/Sky/releases/download/v0.1.0-beta.4.9.2/QUALIFICATION.json). It covers installations, checks and upgrades. A model comparison for an earlier build cannot establish savings for this one.

## Skybench results for 4.9

Pi + Sky 4.9 passed **47 of 49 attempts (95.9%)** across 19 tasks. Pi alone passed 49, Pi + Sky 4.8.9 passed 47, and both Codex controls passed 49. At the study's fixed API rates, Pi + Sky 4.9 cost **54.1–54.6% less than Pi alone** across all attempts, including failed attempts and worker calls. Cached input accounted for 56.2–62.2% of its input tokens.

The original grader scored Pi + Sky 4.9 at 41/49. It rejected supported wording and citations in six answers. The corrected rules were applied to every client. Two fresh booking runs passed and are reported separately. [Study report (RU)](https://github.com/teo-nex/Sky/releases/download/v0.1.0-beta.4.9/BENCHMARK.ru.md) · [Results and costs (JSON)](https://github.com/teo-nex/Sky/releases/download/v0.1.0-beta.4.9/BENCHMARK.json)

## Skybench results for 4.8.9

The four configurations ran the same 19 tasks on Linux, with 49 attempts each. [Input and output token totals](RESEARCH.md#tokens-and-cost) include both parent and worker for Sky. Costs use fixed API rates and include unsuccessful attempts. Both Sky rows include the Sol 6.2 parent (`xhigh`) and Luna 6 worker (`high`). Both Codex profiles ran Sol 6.2 at `xhigh`.

| Configuration | Passed public and hidden checks | Total API-equivalent cost | Median time including waits |
| --- | ---: | ---: | ---: |
| Sky 4.8.9 | 45/49 | $0.79945–$0.80342 | 44.3 s |
| Sky 4.8.8 | 38/49 | $1.09038–$1.10600 | 56.1 s |
| Codex, clean profile | 44/49 | $1.80947 | 55.3 s |
| Codex, personal profile (Bloated) | 45/49 | $4.50621 | 54.1 s |

4.8.9 passed every case 4.8.8 passed and seven more. On this set it cost 26.3–27.7% less than 4.8.8 and 55.6–55.8% less than clean Codex. All four misses were in document research. The price ranges reflect missing cache-read counts in some Luna responses. The release includes the full report and per-request data. [Report (RU)](https://github.com/teo-nex/Sky/releases/download/v0.1.0-beta.4.8.9/BENCHMARK.ru.md) · [Data (JSON)](https://github.com/teo-nex/Sky/releases/download/v0.1.0-beta.4.8.9/BENCHMARK.json)

Package qualification for 4.8.9 covered clean installation, `doctor`, MCP registration, delegation and cancellation on all three platforms. Those checks use a local model fixture. On Windows, Docker checks in 4.8.9 could reject projects with long file names or many subdirectories. [Platform details](PLATFORMS.md) · [Qualification (JSON)](https://github.com/teo-nex/Sky/releases/download/v0.1.0-beta.4.8.9/QUALIFICATION.json)

<details>
<summary>Earlier beta releases and studies</summary>

In 4.8.8, the worker can inspect read-only binary inputs in small pages of hex bytes with offsets. This lets it identify a file format from the data in the project. A run started before setup now reports the missing setup even when disk space is low.

Sky 4.8.7 introduced checked glTF animation-track edits. It preserves Responses history while the worker model stays the same and reduces parent calls while waiting for a terminal result. Worker promotion to Terra is experimental. Include a format validator and a check of the requested behavior when generating assets.

On the four Linux Skybench practical tasks, Sky 4.8.7 and solo Codex both passed all four independent checks. Recorded usage priced at standard API rates totaled $0.10268 for Sky and $0.19386 for solo. Two overloaded parent requests returned no provider usage. Both waits are included in the observed timings. [Benchmark and limitations](https://github.com/teo-nex/Sky/releases/download/v0.1.0-beta.4.8.7%2Brelease.1/BENCHMARK.ru.md).

The [4.6 release](https://github.com/teo-nex/Sky/releases/tag/v0.1.0-beta.4.6) retains the Python-based distribution. Historical savings in [RC2 Study 2](https://github.com/teo-nex/Sky/releases/tag/v0.1.0-beta.3-rc.2%2Bstudy.2) apply to that version and its study tasks.

</details>

## Controlled comparisons

In the historical v359 Sky/mini-SWE-agent comparison, the parent is deterministic and uses no model tokens. Both workers receive identical public files and read them independently. Source preloading is disabled. This setting measures the execution systems under matched task conditions, separately from broader parent-agent studies.

## Historical platform snapshots

| Platform | Agent | Research executor | Source snapshot |
| --- | --- | --- | --- |
| macOS | Original research runtime | Dedicated OCI research environment | [`research/sky-mini-oci-fullfeatures-v349`](https://github.com/teo-nex/Sky/tree/c4cbb58db03fa20c83d2fb923451ab41df5db4ea) |
| Linux | Native ELF, project-capable v359 | Linux OCI | [`research/sky-linux-project-v359`](https://github.com/teo-nex/Sky/tree/23da18aef0b19d7c444bbf147b4e982979832e54) |
| Windows | Native PE and Python 3.13, project-capable v359 | Linux OCI through Docker Desktop | [`research/sky-windows-project-v359`](https://github.com/teo-nex/Sky/tree/21557e58f9f58cee3f14259c5be3a1c636eb292e) |

The native packages ship the Rust client from `crates/sky`. The `beta/` directory contains the earlier Python distribution. On Windows the current client runs natively and executes container checks in Linux. [Current platform details](PLATFORMS.md)

The table links to the original commits. The repository also contains source manifests for Linux and Windows and a separate qualification record for the Windows cleanup update. [Linux manifest](../research/project-v359-linux/SOURCE-PROOF.json) · [Windows manifest](../research/project-v359-windows/SOURCE-PROOF.json) · [Windows cleanup record](WINDOWS-CLEANUP-v355.md)

## Research edition — English + Русский

**[Read the full report](research/REPORT.en.md)** · **[Полная русская версия](research/REPORT.ru.md)**

[Archived HTML in English](../site/research/en/index.html) · [Архивный HTML на русском](../site/research/ru/index.html) · [English PDF](../site/research/downloads/sky-research.en.pdf) · [PDF на русском](../site/research/downloads/sky-research.ru.pdf)

Fourteen chapters cover tasks, matched conditions, accounting, quality, token mechanisms, historical experiments, platform failures and validity limits. Both languages use the same [accepted aggregate dataset](../research/evidence.json).

The historical **v359** controlled engineering cohort has **24 authored Python tasks**, 192 executions and 96 pairs, comparing Sky with mini-SWE-agent using Luna and DeepSeek on Windows and Linux hosts. Both agents receive identical public files and read them independently, without source preload.

| Host / model | Sky logical tokens | mini logical tokens | Sky / mini ratio [pointwise 95% CI] | Functional Sky / mini | Strict Sky / mini |
| --- | ---: | ---: | --- | --- | --- |
| Windows / Luna | 309,713 | 449,152 | 0.690× [0.539–0.856] | 24/24 · 24/24 | 24/24 · 24/24 |
| Windows / DeepSeek | 483,398 | 1,352,492 | 0.357× [0.246–0.514] | 24/24 · 24/24 | 24/24 · 22/24 |
| Linux / Luna | 227,103 | 434,387 | 0.523× [0.456–0.606] | 24/24 · 24/24 | 24/24 · 23/24 |
| Linux / DeepSeek | 395,883 | 1,058,090 | 0.374× [0.314–0.448] | 24/24 · 24/24 | 24/24 · 22/24 |

The ratio is `Sky tokens ÷ mini tokens`. `0.690×` means 69% of mini’s total, or 31% fewer logical tokens. The four rows repeat the same task identities on distinct host/platform configurations. They do not measure a causal Windows-versus-Linux effect.

The task-cluster bootstrap used 20,000 samples with seed 359332. The four strata were analysed separately. The five strict failures were mini bytecode writes outside the permitted scope, with all functional checks passing. All functional checks passed, creating a ceiling: equal population quality is not established. Logical token counts and financial costs measure different things. The authored bank is not a clean external holdout or a real-repository benchmark.

The [historical chapter](../site/research/en/lineage.html) also inventories recovered campaigns from **8–16 October 2026**, including original result/grade artifacts and older source copies. [Archive inventory](../research/historical-index.json) · [CSV](../site/research/downloads/historical-index.csv). These counts describe preserved materials. The first-ever canonical Sky source has not been established.

The report also includes the earlier 2,113-pair native-worker study, separate MBPP function cohorts, negative results and preserved unknown usage. These belong to different versions and are not pooled. For that historical research cohort, five external repository evaluators were qualified and **external model results were zero**. The multilingual repository integration record belongs to Beta.2. [Historical integration record](CLOSED-BETA.md)

Exact project-capable sources: [Linux v359](https://github.com/teo-nex/Sky/tree/23da18aef0b19d7c444bbf147b4e982979832e54) (`23da18a`) and [Windows v359](https://github.com/teo-nex/Sky/tree/21557e58f9f58cee3f14259c5be3a1c636eb292e) (`21557e5`). These research measurements remain tied to those historical snapshots.

Raw model traces, credentials, private graders, complete task banks and reference patches are excluded from this edition. Aggregate publication does not imply a fully independently reproducible benchmark release. [Methods and release boundaries](RESEARCH.md).
