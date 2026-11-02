# Sky research edition

The complete report is available in **[English](research/REPORT.en.md)** and **[Russian](research/REPORT.ru.md)**. The static research website starts at [English](../site/research/en/index.html) or [Русский](../site/research/ru/index.html).

This edition presents accepted aggregate results and methods. It does not publish raw traces, private graders, full task payloads, reference repairs or credentials. The repository stays private; no public hosting deployment is implied.

## Cohorts stay separate

- v359: 24 authored engineering tasks, 192 main executions, 96 pairs; fully audited logical accounting, zero unknown usage; all functional checks pass, strict Sky 96/96 and mini 91/96. Not a clean external holdout.
- Linux function 400: complete accounting and quality; Luna token reduction unconfirmed by its interval; DeepSeek has lower tokens with a quality tradeoff.
- Windows function 400: complete accounting, two original unobserved quality outcomes; later diagnostic grades do not replace them.
- Additional function repeats: 800 per host, all quality outcomes observed; one unknown-usage attempt per host, all-attempt totals null.
- Native worker v332–v345: 2,113 closed pairs out of 2,400 planned, 200 task identities, operational unknown 13; historical partial study, not the v359 runtime.
- External repositories: five qualified evaluators, zero agent model results. Workspace/patch adapter is not yet qualified.

## Rebuild the presentation

Run `python3 research/build.py` from the repository root. It uses only the standard library and builds both languages from shared aggregates and authored bilingual text. To rebuild PDF editions, use `python3 research/render_pdf.py` in an environment with ReportLab. The HTML/CSS site needs no JavaScript or build service.

The analysis and raw audit were performed before this presentation build. Regenerating pages does not rerun agents or graders. Aggregate data: [evidence.json](../research/evidence.json); result table: [CSV](../site/research/downloads/results.csv).

The main source tree is unchanged by the presentation. Current platform snapshots are named explicitly in the report; no unified portable release or universal savings claim is made.
