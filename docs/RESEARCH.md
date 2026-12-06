# Sky research and benchmarks

## Skybench for Beta 4.8.9

The four configurations each ran 49 attempts on the same 19 Linux tasks. Sky 4.8.9 passed 45 strict checks, Sky 4.8.8 passed 38, clean Codex passed 44 and the personal Codex profile passed 45. Independent regrading of delivered files agreed on all 196 outcomes. The release report includes failed attempts in its API-equivalent costs. It breaks down parent and worker usage, cached input, output and elapsed time. The report and data are public release downloads. [Report (RU)](https://github.com/teo-nex/Sky/releases/download/v0.1.0-beta.4.8.9/BENCHMARK.ru.md) · [Machine-readable results](https://github.com/teo-nex/Sky/releases/download/v0.1.0-beta.4.8.9/BENCHMARK.json)

### Tokens and cost

| Configuration | Input tokens (including cached reads) | Output tokens | Input + output |
| --- | ---: | ---: | ---: |
| Sky 4.8.9, parent and worker | 2,669,582 | 60,167 | 2,729,749 |
| Codex, clean | 3,866,060 | 81,739 | 3,947,799 |
| Codex, personal profile | 12,598,502 | 112,935 | 12,711,437 |

Across all attempts, Sky used 30.9% fewer tokens than clean Codex and 78.5% fewer than the personal profile. Against clean Codex the corresponding API-equivalent cost reduction was 55.6–55.8%. Model rates and the cached share of input affect that figure. The project targets 50–99% token savings on suitable tasks. This comparison measures aggregate usage across the 19 tasks and does not establish a 99% reduction.

## Historical research edition

The complete report is available in **[English](research/REPORT.en.md)** and **[Russian](research/REPORT.ru.md)**. The local HTML editions are available in [English](../site/research/en/index.html) or [Русский](../site/research/ru/index.html).

The November research edition was prepared before Sky opened its repository. It publishes the accepted aggregates and methods. The underlying raw traces, private graders, full task payloads and reference repairs remain outside the edition.

## Cohorts stay separate

- v359: 24 authored engineering tasks, 192 main executions, 96 pairs; fully audited logical accounting, zero unknown usage; all functional checks pass, strict Sky 96/96 and mini 91/96. Not a clean external holdout.
- Linux function 400: complete accounting and quality; Luna token reduction unconfirmed by its interval; DeepSeek has lower tokens with a quality tradeoff.
- Windows function 400: complete accounting, two original unobserved quality outcomes; later diagnostic grades do not replace them.
- Additional function repeats: 800 per host, all quality outcomes observed; one unknown-usage attempt per host, all-attempt totals null.
- Native worker v332–v345: 2,113 closed pairs out of 2,400 planned, 200 task identities, operational unknown 13; historical partial study, not the v359 runtime.
- Historical official SWE-bench Multilingual evaluator sample: five qualified cases, zero agent model results on those issues. Later beta.2 Go/JavaScript/Rust real-repository integration is a separate acceptance record, not paired research or a SWE-bench score.
- Recovered archives: six campaigns dated 8–16 October 2026; original file counts and selected preservation hashes, no fresh full raw/usage re-audit or current-beta performance claim. [Inventory](../research/historical-index.json).

## Rebuild the presentation

Run `python3 research/build.py` from the repository root. It uses only the standard library and builds both languages from shared aggregates and authored bilingual text. To rebuild PDF editions, use `python3 research/render_pdf.py` in an environment with ReportLab. The local HTML edition needs no JavaScript or build service.

The analysis and raw audit were performed before this presentation build. Regenerating pages does not rerun agents or graders. Aggregate data: [evidence.json](../research/evidence.json); result table: [CSV](../site/research/downloads/results.csv).

The v359 measurements belong to their historical platform snapshots. Beta.2 subsequently unified the sources and recorded its own repository-integration results. The 4.8.9 comparison above measures the current native client.

Ratios are `Sky logical tokens / mini logical tokens`: 0.690× means approximately 31% fewer tokens, not a release version. Host-specific estimates do not establish an operating-system effect. Experiment IDs, source snapshot IDs and semantic release tags are distinct.

The archive inventory is available as [JSON](../research/historical-index.json) and [CSV](../site/research/downloads/historical-index.csv); its counts must not be summed into the matched experiment.
