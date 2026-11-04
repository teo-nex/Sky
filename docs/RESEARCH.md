# Sky research editions

## Current published-release study — completed 4 November 2026

**[English white paper](research/BETA2-MIRRORED.en.md)** · **[Русский отчёт](research/BETA2-MIRRORED.ru.md)** · [Machine-readable results](../research/beta2-mirrored-20261104/results.json) · [990 MAIN+DEV outcome rows](../research/beta2-mirrored-20261104/attempts.csv)

972 MAIN assignments compare Sky, mini-SWE-agent and official clean Codex CLI 0.166.0: 27 tasks, three hosts, two exact models and two repeats. Sky uses the downloadable `0.1.0-beta.2-agent.1` archives; [asset identities and platform source commits](../research/beta2-mirrored-20261104/release-assets.json) identify the measured builds. Codex CLI runs in Linux OCI on every host; a personal daily-profile Codex condition is not measured.

The 24 authored Python tasks are replication, not unseen holdout; three public upstream Go/JavaScript/Rust regressions are descriptive only. MAIN has 956 observed quality outcomes, 926 functional passes and 865 strict passes. Seven usage-unknown requests keep the complete token total null; 16 original quality gaps and one original missing parent summary remain. Eighteen current DEV and 33 earlier DEV stay excluded. Load and parent-guard timing phases remain separate. No money, equal-quality, pooled-speedup or causal-architecture claim is made.

This new editorial edition derives from the accepted v383 technical reports. [Provenance and source hashes](../research/beta2-mirrored-20261104/provenance.json) distinguish derived publication from frozen raw evidence. Raw traces, private graders, full task payloads, reference patches and credentials remain excluded. The original technical acceptance did not automatically approve public claims. The repository's existing visibility and website are unchanged by these documentation updates.

## Historical edition — v359 and earlier

The complete report is available in **[English](research/REPORT.en.md)** and **[Russian](research/REPORT.ru.md)**. The static research website starts at [English](../site/research/en/index.html) or [Русский](../site/research/ru/index.html).

This edition presents accepted aggregate results and methods. It does not publish raw traces, private graders, full task payloads, reference repairs or credentials. The repository stays private; no public hosting deployment is implied.

## Cohorts stay separate

- v359: 24 authored engineering tasks, 192 main executions, 96 pairs; fully audited logical accounting, zero unknown usage; all functional checks pass, strict Sky 96/96 and mini 91/96. Not a clean external holdout.
- Linux function 400: complete accounting and quality; Luna token reduction unconfirmed by its interval; DeepSeek has lower tokens with a quality tradeoff.
- Windows function 400: complete accounting, two original unobserved quality outcomes; later diagnostic grades do not replace them.
- Additional function repeats: 800 per host, all quality outcomes observed; one unknown-usage attempt per host, all-attempt totals null.
- Native worker v332–v345: 2,113 closed pairs out of 2,400 planned, 200 task identities, operational unknown 13; historical partial study, not the v359 runtime.
- Historical official SWE-bench Multilingual evaluator sample: five qualified cases, zero agent model results on those issues. Later beta.2 Go/JavaScript/Rust real-repository integration is a separate acceptance record, not paired research or a SWE-bench score.
- Recovered archives: six campaigns dated 8–16 October 2026; original file counts and selected preservation hashes, no fresh full raw/usage re-audit or current-beta performance claim. [Inventory](../research/historical-index.json).

## Rebuild the historical presentation

Run `python3 research/build.py` from the repository root. It uses only the standard library and builds both languages from shared aggregates and authored bilingual text. To rebuild PDF editions, use `python3 research/render_pdf.py` in an environment with ReportLab. The HTML/CSS site needs no JavaScript or build service.

The analysis and raw audit were performed before this presentation build. Regenerating pages does not rerun agents or graders. Aggregate data: [evidence.json](../research/evidence.json); result table: [CSV](../site/research/downloads/results.csv).

The v359 measurements stay tied to their historical platform snapshots. The default branch now contains unified beta.2 source and native Windows/Linux packages with a separate repository-integration acceptance record. The Agent First adapter does not inherit v359 performance estimates; the separately measured published-release study is linked above. No universal savings claim is made.

Ratios are `Sky logical tokens / mini logical tokens`: 0.690× means approximately 31% fewer tokens, not a release version. Host-specific estimates do not establish an operating-system effect. Experiment IDs, source snapshot IDs and semantic release tags are distinct.

The archive inventory is available as [JSON](../research/historical-index.json) and [CSV](../site/research/downloads/historical-index.csv); its counts must not be summed into the matched experiment.


The new `beta2-mirrored-20261104` edition is maintained as separate Markdown and derived data. The historical `research/build.py` does not regenerate it or update its measurements.
