# Sky, mini-SWE-agent and Codex CLI: a mirrored beta.2 study

[Русский](BETA2-MIRRORED.ru.md) · [Data and tables](../../research/beta2-mirrored-20261104/results.json)

GitHub edition, 5 November 2026. A derived report from the accepted study; original observations are unchanged. This is a new experiment using the published `0.1.0-beta.2-agent.1` archives, separate from historical v359.

## Abstract

972 MAIN = 27 tasks × 3 hosts × 3 systems × 2 models × 2 repeats. 18 DEV + 33 prior DEV are excluded from MAIN.

| System | Assigned | Quality observed | Functional | Strict | Known logical tokens | Unknown usage |
| --- | --- | --- | --- | --- | --- | --- |
| Sky | 324 | 320 | 315/324 | 300/324 | 10,113,389 | 2 |
| mini-SWE-agent | 324 | 319 | 312/324 | 275/324 | 21,067,602 | 4 |
| Codex CLI | 324 | 317 | 299/324 | 290/324 | 45,108,140 | 1 |

All pass fractions use assigned attempts as their denominator. The 16 original quality gaps do not count as successes. Seven requests have unknown usage, so the full MAIN token total is `null`; its known component is 76,289,131 logical tokens. Quality counts describe this matrix, not an expected success rate on arbitrary projects.

## 1. Release and comparison boundary

Sky ran the actual `agent-init` / `serve` / MCP path from the [published prerelease](https://github.com/teo-nex/Sky/releases/tag/v0.1.0-beta.2-agent.1). Windows/Linux source: `1580be60fe531f78505fc2e1447b803be4fffb66`; macOS ARM64 platform patch: `bb807ad6b1ff1f3bcdf04f32df07d5a6bf203988`. A shared release label does not mean identical platform source bytes. [Exact archives and SHA-256](../../research/beta2-mirrored-20261104/release-assets.json).

mini-SWE-agent used its standard agent and templates at `04d809ceab9df28f9adaed044884180159172930`, with an environment/transport adapter. Codex used official unmodified CLI `0.166.0` and its matching helper, clean `HOME` / `CODEX_HOME`, and no personal profile, user MCP, skills or plugins. Built-in instructions and tools remained. A compatible Responses provider matched models and budgets. This does not evaluate a ChatGPT subscription or a daily personal profile.

Models / модели: `codex/gpt-6-luna`; `commandcode/deepseek/deepseek-v4.1-flash`.

Sky/mini coordinators ran natively on macOS, Windows and Linux. Generated code and Codex CLI itself ran in Linux OCI on all three hosts. These are not three native Codex CLI ports, and host differences do not identify an OS effect. Prompts, tools and protocol are factors in this full-system comparison.

## 2. Tasks, protocol and leakage controls

The 24 authored Python tasks contribute 864 assignments: replication on a known engineering bank, not an unseen holdout. Three public upstream Go/JavaScript/Rust regressions contribute another 108. This is not SWE-bench or an independent real-repository benchmark.

All arms receive identical public bytes, AGENTS.md, task instructions, allowed changes and public checks. Agents read files themselves, without source or reference-solution preload. Private authored-task graders are introduced after model-process exit; upstream tasks have no separate private grader. First requests are checked. Registration and hashes precede inference. Six arm orders are balanced; the second repeat reverses the first.

Per attempt: 32 requests, 96 top-level tool calls, 600 inference seconds, 192,000 UTF-8 context bytes, 12,000 output tokens/request, high reasoning/default tier. Nested commands are not equal units of work. Sandbox: 2 CPU, 2 GiB, non-root, no network or host mounts, readonly rootfs, cap-drop ALL, no-new-privileges. The deterministic parent uses zero model tokens; all worker usage is counted, without adding RPC usage again.

There are no quality retries, fallback or diagnostic replacements of original outcomes. Transport uncertainty stopped new admissions and drained admitted work; separately registered continuations admitted untouched assignments only.

## 3. Metrics and analysis

Functional success requires selected public and applicable private checks. Strict success = functional + file/scope preservation + submitted. Unobserved quality is separate from an observed incorrect solution. Logical tokens = input + output. Unknown usage and cache remain unknown, not zero; a known subtotal is not a complete total when usage is missing.

The original authored-task analysis bootstraps 24 whole task clusters, retaining hosts, repeats and arms: 20,000 draws, seed 371332. Models, cohorts, Sky/mini and Sky/Codex contrasts stay separate, with an additional equal-host pool. Formal pointwise 95% intervals require complete quality and usage. Three upstream clusters support descriptive results only. Quality equivalence is not claimed. [All original contrasts](../../research/beta2-mirrored-20261104/results.json).

## 4. Results by model and host

### codex/gpt-6-luna

Authored tasks; 144 assignments per system, equally allocated across hosts.

| System | Assigned | Quality observed | Functional | Strict | Known logical tokens | Unknown usage |
| --- | --- | --- | --- | --- | --- | --- |
| Sky | 144 | 141 | 139/144 | 139/144 | 1,569,339 | 1 |
| mini-SWE-agent | 144 | 142 | 139/144 | 138/144 | 2,830,365 | 2 |
| Codex CLI | 144 | 140 | 135/144 | 135/144 | 15,261,095 | 0 |

| Host | System | Functional | Strict | Observed | Known tokens | Unknown usage |
| --- | --- | --- | --- | --- | --- | --- |
| macos | Sky | 45/48 | 45/48 | 46/48 | 497,218 | 1 |
| macos | mini-SWE-agent | 47/48 | 47/48 | 48/48 | 955,440 | 0 |
| macos | Codex CLI | 47/48 | 47/48 | 48/48 | 5,081,074 | 0 |
| windows | Sky | 47/48 | 47/48 | 48/48 | 557,227 | 0 |
| windows | mini-SWE-agent | 47/48 | 47/48 | 47/48 | 956,898 | 0 |
| windows | Codex CLI | 42/48 | 42/48 | 46/48 | 5,005,632 | 0 |
| linux | Sky | 47/48 | 47/48 | 47/48 | 514,894 | 0 |
| linux | mini-SWE-agent | 45/48 | 44/48 | 47/48 | 918,027 | 2 |
| linux | Codex CLI | 46/48 | 46/48 | 46/48 | 5,174,389 | 0 |

### commandcode/deepseek/deepseek-v4.1-flash

Authored tasks; 144 assignments per system, equally allocated across hosts.

| System | Assigned | Quality observed | Functional | Strict | Known logical tokens | Unknown usage |
| --- | --- | --- | --- | --- | --- | --- |
| Sky | 144 | 143 | 142/144 | 140/144 | 2,696,291 | 0 |
| mini-SWE-agent | 144 | 141 | 140/144 | 114/144 | 7,853,690 | 0 |
| Codex CLI | 144 | 141 | 135/144 | 128/144 | 17,498,419 | 0 |

| Host | System | Functional | Strict | Observed | Known tokens | Unknown usage |
| --- | --- | --- | --- | --- | --- | --- |
| macos | Sky | 48/48 | 48/48 | 48/48 | 867,252 | 0 |
| macos | mini-SWE-agent | 48/48 | 36/48 | 48/48 | 2,630,404 | 0 |
| macos | Codex CLI | 46/48 | 44/48 | 48/48 | 5,601,108 | 0 |
| windows | Sky | 48/48 | 46/48 | 48/48 | 911,159 | 0 |
| windows | mini-SWE-agent | 47/48 | 41/48 | 47/48 | 2,727,936 | 0 |
| windows | Codex CLI | 43/48 | 42/48 | 46/48 | 5,691,525 | 0 |
| linux | Sky | 46/48 | 46/48 | 47/48 | 917,880 | 0 |
| linux | mini-SWE-agent | 45/48 | 37/48 | 46/48 | 2,495,350 | 0 |
| linux | Codex CLI | 46/48 | 42/48 | 47/48 | 6,205,786 | 0 |

The authored DeepSeek cohort has complete usage: Sky 2,696,291 versus mini 7,853,690 and Codex 17,498,419 logical tokens. Descriptive ratios of sums are 0.3433 and 0.1541 (65.7% and 84.6% fewer). Windows/Linux quality gaps prevent a formal pooled CI. These are not money-saving or equal-quality estimates. Luna unknowns prevent a complete pooled token total.

The complete authored macOS/DeepSeek stratum permits the two intervals below. They are conditional on the disclosed mixed-load schedule, pointwise rather than multiplicity-adjusted, and do not generalize to all hosts.

| Contrast | Sky / baseline logical tokens | Pointwise 95% CI |
| --- | --- | --- |
| Sky / mini-SWE-agent | 0.3297 | [0.2700, 0.4025] |
| Sky / Codex CLI | 0.1548 | [0.1346, 0.1772] |

### Public upstream regressions

| System | Assigned | Quality observed | Functional | Strict | Known logical tokens | Unknown usage |
| --- | --- | --- | --- | --- | --- | --- |
| Sky | 36 | 36 | 34/36 | 21/36 | 5,847,759 | 1 |
| mini-SWE-agent | 36 | 36 | 33/36 | 23/36 | 10,383,547 | 2 |
| Codex CLI | 36 | 36 | 29/36 | 27/36 | 12,348,626 | 1 |

Only three tasks are present; pooling both models here is descriptive only. Codex has more strict successes (27/36) than Sky (21/36), while Sky has 34/36 functional successes versus Codex 29/36. Sky has 15 unsubmitted candidates out of 36. These results do not show unconditional Sky superiority. Every model/host breakdown is retained in JSON.

## 5. Load, transport and retained failures

The first 140 assignments used Mac/Windows/Linux concurrency 1/4/4; the remaining 832 used 2/6/8 after separate qualification. Arms remain serial within blocks. Parent guard phases are 934 legacy, 19 bounded-parent v382, and 19 with the same guards after auth recovery in v383. Later parent guards are transport 650 s, RPC 1500 s and stdin 20 s; the original model worker keeps its 600 s limit.

No pooled elapsed or speedup claim is reported. [timing-phases.json](../../research/beta2-mirrored-20261104/timing-phases.json) separates load, parent guard, host and model. The stale 7302.205107 s admission-to-kill interval is excluded from timing comparisons; original worker time 646.8799 s remains separate. Partial phases receive no CI and do not establish causal load/guard effects.

All 16 original quality gaps remain: 15 v378 pre-provider FileNotFoundError cases and an earlier Codex parent-context failure. Zero provider calls did not authorize replay. Seven unknown-usage requests include stalled upstream streams, a Responses failure and an authentication failure. A TimeoutError prefix alone does not establish an upstream/host/network root cause.

`main-macos-upstream-chi-m2-r1-sky` retains its original `summary:null`: 27 known requests, request 28 without terminal usage; original worker FAILED/PROTOCOL_ERROR, functional=true, submitted=false, strict=false. No missing parent SUMMARY was synthesized. For `main-macos-stream_length_frames-m1-r1-sky`, HTTP 200 was followed by SSE authentication_error/invalid_api_key reporting an expired token after 3.4097 s, without usage/DONE. This was not a timeout. The observed failed attempt was retained and not replayed after auth recovery. The exact account and broader root cause were not independently established.

MAIN includes 44 scope failures, 47 unsubmitted candidates, 17 infrastructure attempts, 21 transport-failed attempts and 26 budget-failed attempts. Flags overlap and must not be summed as unique failures. [All 990 MAIN+DEV outcomes](../../research/beta2-mirrored-20261104/attempts.csv) are derived metadata, including failures and missing observations, not raw model logs.

## 6. Task catalog

| ID | Language | Task |
| --- | --- | --- |
| `api_alias_registry` | Python | Alias registry with compatibility lookup |
| `api_cursor_pages` | Python | Cursor pagination API migration |
| `api_invoice_rounding` | Python | Invoice rounding and legacy totals |
| `api_layered_config` | Python | Layered configuration compatibility |
| `cache_async_singleflight` | Python | Cancellation-safe asynchronous singleflight cache |
| `cache_dependency_invalidation` | Python | Dependency cache and stale-build rejection |
| `cache_resource_pool` | Python | Resource-pool lease lifetime |
| `cache_ttl_lru` | Python | Logical-clock TTL LRU cache |
| `cli_json_compare_swap` | Python | Atomic versioned JSON update CLI |
| `cli_preflight_copy` | Python | Preflighted selected-file copy CLI |
| `cli_replace_tree` | Python | Dry-run literal tree replacement CLI |
| `cli_tree_manifest` | Python | Content manifest CLI |
| `graph_capacity_waves` | Python | Dependency waves with target closure |
| `graph_critical_path` | Python | Critical-path timing and target explanation |
| `graph_resource_schedule` | Python | Deterministic resource-constrained scheduler |
| `graph_retry_workflow` | Python | Retryable dependency workflow |
| `serialization_csv_table` | Python | CSV table boundary preservation |
| `serialization_query_codec` | Python | Canonical duplicate-preserving query codec |
| `serialization_utf8_edits` | Python | UTF-8 byte-range edit engine |
| `state_checkpoint_journal` | Python | Subscriber checkpoint journal |
| `state_fenced_leases` | Python | Logical-clock fenced leases |
| `state_retry_inbox` | Python | Retry inbox with delivery tokens |
| `state_revision_projection` | Python | Revisioned event projection |
| `stream_length_frames` | Python | Incremental UTF-8 length frames |
| `upstream-chi` | Go | Go chi: route context preservation |
| `upstream-d3-array` | JavaScript | JavaScript d3-array: original quantile indices |
| `upstream-semver` | Rust | Rust semver: partial comparator semantics |

Each task has 36 assignments. Upstream sources: [chi](https://github.com/go-chi/chi/commit/3a33ba578e0dd93444e0ff386cc26e665d92e31e), [d3-array](https://github.com/d3/d3-array/commit/f005cf8581fd23b1e98be69a84f6535873df10c4), [semver](https://github.com/dtolnay/semver/commit/5742fc2f584dc14b46199d797de65305fe9b5144). Each fixed tree restores only the selected source file to its parent. chi TLS fixtures were renamed to .fixture with test-path changes; one semver compiler-format expectation was normalized for Rust 1.90. Image-pinned dependencies are staged by the same public STUDY_CHECK.py.

## 7. Acceptance, provenance and limits

Full raw acceptance completed on 4 November at 17:45:12 UTC; EN/RU acceptance at 17:47:39 UTC. After actual process exit, fresh SHA checks confirmed preservation of 257,518 files at 21:43:42 UTC. Technical acceptance and preservation do not automatically approve public claims. This edition was prepared separately after the owner requested GitHub documentation. [Source-report and data provenance](../../research/beta2-mirrored-20261104/provenance.json).

The 18 current DEV attempts have 95 known requests, 642,888 logical tokens and 18 strict successes; they are excluded from MAIN and are not unseen tests. The prior 33 DEV remain separate: v371 15 attempts/13 observed/61 requests/321,655 known tokens; v372 18/18/81/518,011. Historical v359, MBPP and native-worker studies are not pooled into this matrix.

This edition publishes the report, tables, contrasts, task catalog and outcome metadata. Raw requests/responses, credentials, private graders, full task banks, reference patches and local paths are excluded; this is not a fully independently reproducible package. No money-saving, equal-quality, causal-architecture, pure-OS or arbitrary-project generalization claim is made. Those require a new preregistered unseen-task experiment, more repositories, independent grader validation and a power plan.

A later software change does not rewrite these results, but a changed build is not automatically measured. Archive identity and SHA-256 define the tested release; future diagnostics need a distinct build identity or a separate exporter.
