# Context. Execution. Evidence.
An experimental report on Sky and coding-agent efficiency.
RESEARCH EDITION / 03 NOVEMBER 2026
In the controlled engineering cohort, Sky used 31.0–47.7% fewer logical tokens with Luna and 62.6–64.3% fewer with DeepSeek than mini. Both systems passed every functional check. The study also documents mixed earlier results, incomplete accounting and the limits of what this comparison can establish.

## 01. What the evidence says
A measured reduction in tokens, within a specific experimental boundary.

Sky is an experimental execution layer for coding agents. This report asks whether its scoped worker workflow can complete the same coding work with fewer model tokens than a lightweight agent. It brings together a fully audited engineering-task comparison, separate function-level cohorts, earlier parent/worker experiments and mechanical platform tests. Each has its own version, unit of analysis and limits.

### The current controlled comparison

The v359 main cohort contains 24 authored Python engineering tasks, executed by Sky and mini-SWE-agent with Luna and DeepSeek on two hosts: 192 executions and 96 execution pairs. Every functional evaluation passed. Sky satisfied the full strict contract in 96/96 executions; mini did so in 91/96. The five differences were file-scope violations, not failing functional solutions.

| Model | Fewer logical tokens, Sky / mini |
| --- | --- |
| Luna | 31.0–47.7% |
| DeepSeek | 62.6–64.3% |

Observed range across the two tested configurations for each model: minimum and maximum reductions of total logical tokens versus mini. These are not confidence intervals, a pooled estimate, or a guaranteed saving. Configuration-level results and uncertainty remain in the methods.

| Comparison | Status | Condition |
| --- | --- | --- |
| Sky / mini-SWE-agent | Measured · v359 | 24 tasks · 192 executions · Luna and DeepSeek |
| Sky / Codex CLI · clean | No matched result yet | Separate minimal profile; no personal MCP servers, skills or memory. |
| Sky / Codex · daily profile | No matched result yet | Frozen daily profile with MCP servers, skills and instructions; all deviations disclosed. |

Separate historical evidence: 704 matched Codex-parent pairs on MBPP functions used 180,745,271 known logical tokens with the native worker versus 84,048,526 with Sky (53.5% fewer); strict successes were 597 versus 594. This used the historical configured native worker and Sky v177, not clean Codex or the current daily profile. Parent plus worker totals are counted. The wider programme is partial with 13 unresolved operational usage attempts; the secondary readout did not freshly reparse every raw SSE stream. It is not a result for the v359 tasks or the current beta.

### Configuration-level evidence

| Host / model | Sky tokens | mini tokens | Ratio [95% CI] | Reduction | Strict Sky · mini |
| --- | --- | --- | --- | --- | --- |
| PC1 · Windows / Luna | 309 713 | 449 152 | 0.690× [0.539–0.856] | 31.0% | 24/24 · 24/24 |
| PC1 · Windows / DeepSeek | 483 398 | 1 352 492 | 0.357× [0.246–0.514] | 64.3% | 24/24 · 22/24 |
| PC2 · Linux / Luna | 227 103 | 434 387 | 0.523× [0.456–0.606] | 47.7% | 24/24 · 23/24 |
| PC2 · Linux / DeepSeek | 395 883 | 1 058 090 | 0.374× [0.314–0.448] | 62.6% | 24/24 · 22/24 |

The per-model ranges above summarize configuration-level point estimates. All four pointwise task-cluster bootstrap intervals are below a ratio of 1. These are results for this authored bank and these configurations. They do not establish a universal saving, financial price reduction, equal population quality or repository-scale effectiveness.

### The important counterevidence

The earlier complete Linux function cohort did not establish a Luna token reduction: its confidence interval crossed 1. DeepSeek used fewer tokens but had fewer strict successes with Sky. Earlier skill and feedback interventions also include regressions. The report retains these results because the useful question is where an execution design helps, and what it gives up.

Research status: the v359 main cohort is complete and audited. External repository model evaluation has not been run. This publication does not start a new model experiment.


## 02. What is being compared
Separate the worker workflow from claims about a whole agent system.

A Sky parent defines a bounded contract: task, input files, permitted edits, execution limits and delivery conditions. A worker acts in a dedicated context and workspace. The retained output includes the candidate, verification evidence and request receipts. In the current comparison the parent is deterministic; it consumes zero model tokens inside the registered experiment.

The baseline is mini-SWE-agent at a pinned source commit, adapted to the common research executor and metering boundary. Both arms receive the same model route, task and public files. Neither receives source-file contents preloaded into its initial prompt. Each must inspect the workspace itself. This is a comparison of complete execution workflows under matched task conditions, rather than an ablation of one Sky feature.

### What is held constant

Task identity, starting public bytes, permitted solution scope, model route, root budgets, independent hidden evaluation and the execution environment within each host are matched. Pair membership and order are registered before model requests. Runs are not silently retried after quality failures, budget exhaustion or infrastructure errors.

### What still differs

Prompts, tool interfaces, history accumulation, editing patterns, checking and submission behavior are part of the systems and differ. mini can issue multiple tool calls; it is not artificially restricted to one call per turn. Its default interaction encourages reasoning and an explicit submission step. Such differences can affect later input and output tokens. Their individual causal contributions remain unmeasured.

The experiment does not test a learned planner deciding how to decompose unfamiliar projects, automatic selection among model tiers, cooperation between several model agents or long-lived project memory. Evidence about a deterministic worker harness must not be promoted into evidence for those broader capabilities.


## 03. The research is a lineage, not one number
Thousands of comparisons exist, but they answer different questions.

The programme did not begin with mini-SWE-agent. It includes parent batching, configured native workers, changes to specifications and skills, feedback after invalid edits and later matched-file agent comparisons. Pooling their token percentages would mix different interventions and baselines. Reusing an old candidate for an offline audit creates a new analysis, not a new model result.

### Three different kinds of number

v359 names an experiment/source snapshot; 0.1.0-beta.2 names the later unified release; 0.690× is a token ratio. They are not one version sequence. The prominent four-row table is one matched comparison split by host and model. The earlier studies below answer other questions and cannot become extra replications of that table.

### Recovered campaigns, 8–16 October 2026

A read-only inventory of recovered storage found earlier original tasks, responses, grades, freeze files and source archives. The first campaigns catalogued here date to 8 October, well before the later v2xx study IDs. The previous report began with the accepted comparisons already mapped to their sources; it was not a claim that research started at v250.

| Archived campaign | Result / grade files | Status |
| --- | --- | --- |
| research-v3-20261008 | 1 437 / 1 151 | Model/reasoning and orchestration experiments. Archived partial summary predates many result files; no final success rate inferred. |
| research-v3.1-20261009 | 1 184 / 1 184 | Reasoning-only variant. Archived progress is an early snapshot, not a running job or final analysis. |
| research-gemini-v1-20261009 | 251 / 251 | Partial Gemini campaign; incomplete accounting. Distinct model and protocol. |
| research-unlimited-v1-20261010 | 2 207 / 1 532 | Budget/orchestration campaign; grades and usage are incomplete. Historical replay records are not new independent tasks. |
| research-gemini-return-v2-20261012 | 445 / 444 | Stopped with error; incomplete grades and usage. No outcome replay or final-rate claim. |
| sky-multimodel-20261016-v1 | Nested runs; see status | Nested run layout: root cell counts are inapplicable. Earlier audit: 921/1,500 terminal, 3 issues; a later snapshot reports more progress. Overlap/exact-once mapping unresolved. |

These are counts of original result and grade files, not successful solutions or independent comparisons. Selected preservation checks verified 118 primary files and the two source archives against original recovery manifests. A fresh full raw-stream/usage audit and cross-campaign deduplication have not been completed. Early model/reasoning/orchestration studies are not measurements of the current Sky beta. Stale partial summaries must not be substituted for later final totals.

The source archives contain copies labelled source62–119 and rejected copies source121–122, including intentionally altered negative fixtures. Their presence does not identify a canonical first release, prove continuous source history from v1, or justify executing archived runners. The sanitized archive inventory is downloadable separately from the performance results.

### Previously accepted comparison lineage

| Series | Intervention | Scale | Result / limit |
| --- | --- | --- | --- |
| v225 | Parent batching / Sky v177 | 24 jobs/arm; 8 paired bundles | Logical −48.65%; uncached +2.39%; both delivered 24/24. |
| v252 | Configured Codex worker vs Sky v177 | 48 jobs/arm; 6 families | Logical −81.81%; late content-only 42→37/48. |
| v212 / v327 | Specification & feedback; offline reanalysis | 4 pairs; one known task | Strict 0→1/4; logical +50.93%. |
| v274 | Specification clarification | 16 pairs; 2 known tasks + pilots | Strict 12→15/16; uncached 21,033→45,972. |
| v281 / v331 | Invalid-edit feedback / experimental v272 | 4 pairs + pilots | Strict 0→1/4; not release v177. |
| v295 / v299 | Skill-loop pilots | 2 pilots; main 0 | Driver failure; 522,051 operational logical tokens. |
| v300 / v302 | Skill-loop intervention | 12 jobs/arm; 6 families | Strict 8→11/12; logical −26.24%. |
| v313 / v314 | Separate skill-loop replication | 6 jobs/arm; same families | Strict 6→4/6; logical −27.95%; quality hold. |
| v324 / v325 | Stronger public checks; offline export | 12 pairs; 3 tasks + pilots | Strict 11→10/12; logical +12.21%; not promoted. |
| v332–v345 / v347 | Native CLI workers vs Sky v177 | 2,113/2,400 pairs; 200 task IDs | Logical −56.8%; strict 1,800→1,790; partial, 13 unknown. |
| v351–v357 | Sky / mini, function cohorts | 400 + 400 + 1,600 executions | Cohorts separate; quality tradeoffs and missingness retained. |
| v359 | Sky / mini, authored engineering bank | 192 executions; 24 tasks | Main complete; zero unknown; all functional checks pass. |

### The 2,113-pair study

The v332–v345 programme planned 2,400 pairs across 200 function task IDs, repeated with three parent CLI systems. It closed 2,113 pairs. The v347 matched readout reports logical tokens of 311,989,817 for native workers versus 134,667,180 for Sky, a 56.8% reduction; strict successes were 1,800 versus 1,790. There are 13 unresolved operational usage attempts. The study remains partial and qualification-blocked.

The historical native worker started with much heavier instructions and memory. Approximately 95.1% of the logical-token difference was in the worker and 90.7% in cached input. Parent uncached input was almost unchanged. This decomposition supports a context-overhead explanation; it does not isolate a uniquely Sky mechanism. The matched readout verified pair/result/proof artifacts, but it is not a fresh reparse of every historical raw SSE stream.

The v177 native-worker results and the v359 project results belong to different source snapshots and protocols. Their percentages are not additive. 2,113 pairs are not 2,113 independent tasks.


## 04. The 24-task engineering bank
More varied than a single function; still smaller than a real repository.

The main bank has six families with four tasks each. Every task starts from four public source modules plus its public task and acceptance material. Twelve tasks require meaningful changes in two modules; twelve are single-edit, multi-read tasks. The latter can exercise cross-module understanding, but should not be described as multi-file repair.

Tasks target API compatibility, state and idempotency, byte/stream boundaries, filesystem CLI behavior, graph scheduling and cache lifecycle. They were authored for controlled evaluation. No claim is made that they are a clean external holdout, drawn randomly from production work or representative of all coding languages. The same task identities appear on both hosts and with both models.

### Task catalogue

Across the 24 main tasks there are 24 public and 75 private unittest test methods. A method may contain several assertions or cases; these counts are not a coverage estimate or a count of independent checks. Per-task counts below come from the passing reference-repair qualification. No hidden test code is included.

### API compatibility

#### 01 · Layered configuration compatibility

Merge nested layers without input mutation; preserve legacy lookup behavior.

api_layered_config · One module; read multiple

Test methods: 1 public / 4 private.

#### 02 · Cursor pagination API migration

Keep cursor traversal and compatibility entry points coherent.

api_cursor_pages · One module; read multiple

Test methods: 1 public / 3 private.

#### 03 · Alias registry with compatibility lookup

Resolve aliases while preserving the specified public API.

api_alias_registry · One module; read multiple

Test methods: 1 public / 3 private.

#### 04 · Invoice rounding and legacy totals

Reconcile rounding rules with the legacy totals interface.

api_invoice_rounding · One module; read multiple

Test methods: 1 public / 3 private.

### State & idempotency

#### 05 · Revisioned event projection

Apply event revisions with stable projection semantics.

state_revision_projection · One module; read multiple

Test methods: 1 public / 3 private.

#### 06 · Retry inbox with delivery tokens

Handle retried deliveries without duplicate state changes.

state_retry_inbox · One module; read multiple

Test methods: 1 public / 4 private.

#### 07 · Logical-clock fenced leases

Reject stale lease operations using logical-clock fencing.

state_fenced_leases · One module; read multiple

Test methods: 1 public / 3 private.

#### 08 · Subscriber checkpoint journal

Maintain subscriber progress through checkpoint operations.

state_checkpoint_journal · One module; read multiple

Test methods: 1 public / 3 private.

### Serialization & streams

#### 09 · Incremental UTF-8 length frames

Preserve framing when UTF-8 data arrives in chunks.

stream_length_frames · One module; read multiple

Test methods: 1 public / 3 private.

#### 10 · CSV table boundary preservation

Preserve row and field boundaries through CSV processing.

serialization_csv_table · One module; read multiple

Test methods: 1 public / 3 private.

#### 11 · UTF-8 byte-range edit engine

Apply byte-range edits without corrupting UTF-8 boundaries.

serialization_utf8_edits · One module; read multiple

Test methods: 1 public / 3 private.

#### 12 · Canonical duplicate-preserving query codec

Canonicalize query encoding without dropping duplicate entries.

serialization_query_codec · One module; read multiple

Test methods: 1 public / 3 private.

### CLI & filesystems

#### 13 · Content manifest CLI

Connect filesystem traversal with a deterministic content-manifest CLI.

cli_tree_manifest · Two-module repair

Test methods: 1 public / 3 private.

#### 14 · Atomic versioned JSON update CLI

Connect a versioned state update with atomic CLI behavior.

cli_json_compare_swap · Two-module repair

Test methods: 1 public / 3 private.

#### 15 · Preflighted selected-file copy CLI

Validate selected-file copy operations before applying changes.

cli_preflight_copy · Two-module repair

Test methods: 1 public / 3 private.

#### 16 · Dry-run literal tree replacement CLI

Keep preview and applied literal tree replacements consistent.

cli_replace_tree · Two-module repair

Test methods: 1 public / 3 private.

### Graph & workflow

#### 17 · Dependency waves with target closure

Schedule dependency waves over the requested target closure.

graph_capacity_waves · Two-module repair

Test methods: 1 public / 3 private.

#### 18 · Critical-path timing and target explanation

Connect critical-path timing with target explanations.

graph_critical_path · Two-module repair

Test methods: 1 public / 4 private.

#### 19 · Retryable dependency workflow

Maintain dependency workflow state across retry operations.

graph_retry_workflow · Two-module repair

Test methods: 1 public / 3 private.

#### 20 · Deterministic resource-constrained scheduler

Produce deterministic scheduling under resource constraints.

graph_resource_schedule · Two-module repair

Test methods: 1 public / 3 private.

### Cache & lifecycle

#### 21 · Logical-clock TTL LRU with loader integration

Combine TTL, LRU ordering and loader integration.

cache_ttl_lru · Two-module repair

Test methods: 1 public / 3 private.

#### 22 · Cancellation-safe asynchronous singleflight cache

Share asynchronous work safely when callers cancel.

cache_async_singleflight · Two-module repair

Test methods: 1 public / 3 private.

#### 23 · Resource-pool lease lifetime and context manager

Connect resource leasing, release and context-manager lifetime.

cache_resource_pool · Two-module repair

Test methods: 1 public / 3 private.

#### 24 · Dependency cache and stale-build rejection

Invalidate dependent cache entries and reject stale builds.

cache_dependency_invalidation · Two-module repair

Test methods: 1 public / 3 private.

### Bank acceptance before model execution

The offline bank qualification covered 180 cases: starters failed intended checks, reference repairs passed, meaningful mutants failed, and 24 partial-repair cases failed for the twelve two-edit tasks. Reference solutions were also checked with the unchanged isolated grader. These checks establish that the bank can distinguish certain defects and incomplete repairs; they do not prove that its tests capture every semantic error.

This catalogue publishes task identities and descriptions, not private tests, reference solutions or the full task payload. Withholding the bank protects its evaluation boundary but limits independent replication.


## 05. Matched conditions and execution
Same files, independent reading, preserved outcomes.

Each main task is run once in each host/model/arm cell. The 24 tasks therefore generate 192 roots: 24 × 2 hosts × 2 models × 2 arms. Within each host/model stratum, each task supplies a Sky/mini pair. The task is the cluster for statistical resampling. It is not legitimate to treat all roots as independent task samples.

Arm order is balanced within host/model strata and fixed before requests. Eight paired blocks may run per host; the two arms of each pair execute serially. Sixteen active global blocks can include staging, validation, model waiting and grading. That is not evidence that sixteen upstream model computations occur simultaneously.

| Parameter | Matched condition |
| --- | --- |
| Models | codex/gpt-6-luna; commandcode/deepseek/deepseek-v4.1-flash |
| Limits | 32 requests · 96 tools · 600 s · 192,000 UTF-8 bytes |
| Mode / output | high / default · 12,000 output tokens |
| Files | Identical public starting files; independent reading; no source preload. |
| Concurrency | 8 paired blocks/host; arms serial. |
| Retries | No quality retries, fallback or claimed-outcome replacement. |

### A failed attempt remains an attempt

Quality failures, file-scope violations, budget exhaustion and infrastructure failures retain their original result. Technical continuation is separately registered and admits only untouched assignments; it never replaces a claimed outcome. DEV and synthetic fixtures are labelled separately from main results. Offline qualification can reuse existing DEV evidence, but cannot count it as a new live model success.

Free-space and physical-memory guards precede each root. The experiment preserves frozen runtime, source, public files and private graders through hash validation. The engineering bank and the registered main cohort are not edited in response to main outcomes. Resource limits and validation overhead remain part of the measured workflow.

### Development evidence is separate

The original v359 DEV cohort had sixteen executions, fifteen strict successes and one infrastructure failure with unknown usage. A separate, disjoint four-root technical recovery had four strict successes and no unknown usage. Neither cohort is included in the 192-root main estimate. Research authoring, debugging and this publication also sit outside the registered main token ledger.


## 06. What a token number means
Receipts first; missing data remains missing.

Logical tokens are authoritative input plus output tokens reported for model requests. Input includes both cached and uncached input where the provider exposes that breakdown. Logical tokens are a workload measure, not a bill. Subscription plans, cache tariffs, route-specific pricing and provider accounting can make their monetary value differ.

### The evidence chain

The audit connects assignment and registration to request intent, dispatch, receipt and retained SSE bytes. It checks request identifiers, hashes, terminal usage, candidate and grading evidence. The main cohort contains 1,036 authoritative upstream requests, zero unknown-usage attempts and 4,710,218 logical tokens. A diagnostic RPC usage summary is not added again to upstream usage.

| Metric | Definition / boundary |
| --- | --- |
| Parent tokens | 0 in the deterministic registered parent; research development is excluded. |
| Worker = combined | All registered model requests belong to the worker in this protocol. |
| Input / output | 3,758,289 / 951,929 main tokens, summed across systems and strata. |
| Cached / uncached | Complete for DeepSeek; partially unavailable for Luna. Null is not zero. |
| Worker time | Includes model waiting and execution; excludes some staging/grading overhead. |
| Root time | Includes staging, validation, queueing and grading. Parallel sums are not elapsed wall time. |

### Unknown is not zero

HTTP 200 only establishes that a stream was opened. A timeout or disconnect can happen before terminal usage arrives. An upstream record with zero database tokens and no usage body cannot establish zero consumption. Such an attempt is retained as unknown; the all-attempt total is null. Known subtotals may be shown only with that explicit qualification.

Cache fields may be missing even when total input and output are known. This is a different kind of missingness from an entirely unknown request. The main logical comparison is complete, but a complete Luna uncached-token comparison is unavailable. The paper never fills missing cache fields with zeros.


## 07. Functional correctness and strict delivery
A working candidate and a compliant execution are different endpoints.

Functional quality asks whether the submitted candidate passes the public and private functional checks. Strict quality additionally requires the delivery and protocol conditions: permitted files, budget, accepted proof and other contract checks. These endpoints answer different questions and are reported separately.

All 192 main candidates passed functional checks. Strict delivery passed for all 96 Sky executions and 91 mini executions. Each of mini’s five strict failures created Python bytecode outside the allowed writable scope with an explicit py_compile command. Python’s -B flag does not suppress an explicit py_compile request. The scope violation stays recorded even if the extra file is later removed.

| Host | Model | Task | Observed result |
| --- | --- | --- | --- |
| PC1 | DeepSeek | graph_retry_workflow | Functional pass; strict scope fail |
| PC1 | DeepSeek | cache_resource_pool | Functional pass; strict scope fail |
| PC2 | DeepSeek | state_fenced_leases | Functional pass; strict scope fail |
| PC2 | DeepSeek | cli_json_compare_swap | Functional pass; strict scope fail |
| PC2 | Luna | cli_tree_manifest | Functional pass; strict scope fail |

### What the perfect functional score does not prove

A 100% pass rate on this bank creates a ceiling. The tests may be too easy for these models, fail to expose important defects or simply miss harder types of work. When every paired functional difference is zero, an empirical bootstrap can return [0, 0]. That interval describes the resampled observed bank; it is not a proof of equal population quality.

No non-inferiority margin or power claim was established. A future quality-equivalence argument requires more discriminating tasks, a declared acceptable loss, enough independent task clusters and appropriate paired analysis. Counting bytecode violations as evidence of better algorithms would overstate the present data.


## 08. Main results, by host and model
Four separate estimates from a complete 192-execution cohort.

The primary token statistic is the ratio of aggregate Sky logical tokens to aggregate mini logical tokens in a host/model stratum. A ratio below 1 favors Sky on this workload measure. Confidence intervals resample task clusters, retaining the paired arms, with 20,000 bootstrap samples and seed 359332. The four strata remain separate.

Read 0.690× as 309,713 ÷ 449,152: Sky used about 69% of mini’s logical tokens, or 31% fewer. 0.357× means about 64.3% fewer. These are ratios, not release versions or money. The same task identities were repeated on two different host/platform configurations with stochastic model trajectories. This was not a randomized, otherwise-identical Windows-versus-Linux trial. Different host ratios therefore do not establish an operating-system advantage or invalidate the paired agent comparison.

| Host / model | Sky tokens | mini tokens | Ratio [95% CI] | Reduction | Strict Sky · mini |
| --- | --- | --- | --- | --- | --- |
| PC1 · Windows / Luna | 309 713 | 449 152 | 0.690× [0.539–0.856] | 31.0% | 24/24 · 24/24 |
| PC1 · Windows / DeepSeek | 483 398 | 1 352 492 | 0.357× [0.246–0.514] | 64.3% | 24/24 · 22/24 |
| PC2 · Linux / Luna | 227 103 | 434 387 | 0.523× [0.456–0.606] | 47.7% | 24/24 · 23/24 |
| PC2 · Linux / DeepSeek | 395 883 | 1 058 090 | 0.374× [0.314–0.448] | 62.6% | 24/24 · 22/24 |

### Request, time and cache detail

| Host / model | Requests S / m | Worker seconds S / m | Root seconds S / m | Cached S / m | Uncached S / m |
| --- | --- | --- | --- | --- | --- |
| PC1 · Windows / Luna | 103 / 140 | 711.3 / 1295.6 | 1772.2 / 2409.2 | Unavailable | Unavailable |
| PC1 · Windows / DeepSeek | 92 / 205 | 1138.0 / 2610.4 | 2166.3 / 3660.9 | 263 936 / 768 640 | 84 522 / 283 776 |
| PC2 · Linux / Luna | 83 / 137 | 633.0 / 1216.3 | 1697.3 / 2221.0 | Unavailable | Unavailable |
| PC2 · Linux / DeepSeek | 84 / 192 | 921.4 / 2284.6 | 1900.1 / 3368.3 | 214 144 / 575 616 | 72 906 / 226 263 |

These are sums across 24 executions per arm in each row. Time sums cannot be read as the duration of a parallel experiment. The main execution window ran from 11:04:39 to 11:28:20 UTC on 2 November 2026, approximately 23 minutes 41 seconds. Preparation, earlier experiments, DEV and audit work are excluded from that window.

All four pointwise logical-token intervals exclude 1, supporting a reduction on the observed authored bank. They are not multiplicity-adjusted intervals for a global winner claim. Models share a task bank, and both hosts repeat the same task identities. Cross-host differences therefore do not establish a causal operating-system effect.

Accepted main data: 192/192 assignments, exactly once; 96 execution pairs; 1,036 raw request streams; zero unknown usage, zero infrastructure failures; 22,183 audited input pins. A completed assignment is not automatically a strict success.


## 09. Where the token difference appears
More initial input, fewer later tokens. A decomposition, not an ablation.

The current experiment removes the historical source-preload asymmetry. It still finds a token difference. The accounting decomposition locates that difference: Sky’s first request has more input tokens, while its later input and total output are smaller. A claim that Sky merely starts with less text is inconsistent with this particular first-input measurement.

| Host / model | First input S / m | Later input S / m | Output S / m | Tool calls S / m |
| --- | --- | --- | --- | --- |
| PC1 · Windows / Luna | 39 288 / 18 552 | 251 014 / 371 587 | 19 411 / 59 013 | 236 / 151 |
| PC1 · Windows / DeepSeek | 52 084 / 24 936 | 296 374 / 1 027 480 | 134 940 / 300 076 | 232 / 204 |
| PC2 · Linux / Luna | 39 288 / 18 504 | 171 495 / 358 758 | 16 320 / 57 125 | 211 / 145 |
| PC2 · Linux / DeepSeek | 52 084 / 24 888 | 234 966 / 776 991 | 108 833 / 256 211 | 218 / 194 |

Across the four strata Sky made 362 requests versus mini’s 674. Sky also made more tool calls: 897 versus 694. That combination is possible because a model request and a tool call are different units, and a single response can contain several tool actions. The number of tool calls cannot establish how much useful semantic work an agent performed.

### What can explain the pattern

A shorter interaction trajectory can reduce both the number of generated responses and the amount of history resent in later requests. Different output habits and submission steps can also change totals. This is a plausible explanation consistent with the traces and counts. The study does not independently randomize history policy, prompt verbosity, tool interface and stop behavior, so it cannot assign a causal percentage to any one feature.

The decomposition is post hoc. It reads existing accepted evidence and makes no model or grader calls. It should guide the next controlled experiment, rather than be advertised as proof of a unique compression algorithm or as a monetary saving. A shorter response is useful only if the delivered work remains sufficient.


## 10. What the function studies add
The earlier results are mixed, and belong in the report.

The Sky/mini function studies use MBPP Python functions; they are not SWE-bench repository evaluations. The first complete Linux cohort contains 100 function tasks × two models × two arms: 400 executions. Its 1,332 upstream streams were accepted with no unknown usage and all quality outcomes observed.

| Linux function cohort | Sky / mini logical ratio | 95% interval | Strict Sky / mini |
| --- | --- | --- | --- |
| Luna | 0.939748 | 0.809602–1.096877 | 86/100 · 85/100 |
| DeepSeek | 0.600325 | 0.486317–0.740104 | 84/100 · 88/100 |

For Luna, the interval includes both savings and an increase: token reduction was not established. DeepSeek has a lower token ratio, but Sky has fewer strict successes; functional successes were 86 versus 88. A smaller token total cannot be read as a quality-preserving win.

### Windows and the additional repeats

The original Windows 400-execution cohort was fully closed, with 1,406 streams and no unknown usage, but two original infrastructure outcomes had unobserved quality. Their later diagnostic grades did not replace the original outcomes. Formal complete-cohort analysis was blocked. A local descriptive readout found lower logical totals, not a confirmatory quality-preserving result.

Two further predeclared repetitions per task produced 800 executions on each host, 1,600 in total. All quality outcomes were observed. Each host retained one DeepSeek mini attempt without terminal usage, so the combined all-attempt total remains null with two unknown attempts. Untouched assignments were continued under separate registration; claimed attempts were never replayed.

These repetitions do not become 1,600 independent tasks. They also do not repair earlier unobserved quality or missing usage. Known token subtotals may describe the runs, but omitting the unknown attempts to construct an apparently complete confirmatory comparison would change the analysis population. The current v359 bank is a separate cohort, not an extension that erases these limitations.


## 11. Platform and failure evidence
Native agents, OCI execution and mechanical load tests.

The Windows research agent is a native PE binary with native Python 3.13. Its command workload runs in Linux OCI through existing Docker Desktop. The Linux agent is a native ELF binary with Linux OCI execution. This supports a narrower statement than “all workloads are natively isolated on Windows and Linux.” It does not establish Windows-native repository compatibility.

| Acceptance | Observed evidence | Boundary |
| --- | --- | --- |
| Linux load | 2,856 actual processes; 14,448 assertions; concurrency 4/8/16/24/32 | Mechanical runtime stress, not model-quality trials. |
| Windows cleanup | 8 regressions, 30 native/OCI tests, 48 cancellation trials at 4/8/16/20 | Owned resources cleaned; exact historical daemon timing unproven. |
| Main v359 | 192 cleanup/isolation proofs; zero infrastructure failures | Specific registered workload and qualified environment. |

### Failures were investigated, not renamed

An earlier Windows-side result stopped at a Mac public-grader OCI creation failure: a supplementary GID was not mapped. It was not evidence of lost SSH or a NetBird failure on the Windows host. An explicit mapping adapter was qualified outside the frozen runtime with equivalent sandbox checks. The reason the original subordinate-GID lookup changed was not proven.

Later DeepSeek mini runs reached approximately the 600-second root boundary and ended with SSE timeouts before terminal usage. Gateway records showed client-aborted requests. The deadline explanation is consistent with source and timestamps, but the original monotonic deadline was not persisted; a precise timer trace is unavailable. Those attempts remain unknown in accounting and keep their observed candidate quality.

A low-free-space guard also caused a controlled drain in an earlier cohort. These incidents matter operationally even when a later candidate passes an offline diagnostic. Mechanical load tests and successful SSH authentication cannot substitute for end-to-end model, delivery and accounting acceptance.


## 12. Statistics and threats to validity
An honest interpretation is narrower than the strongest headline.

### Sampling and clustering

The v359 bank has 24 distinct task identities for the task-cluster analysis, not 192 independent engineering problems. A bootstrap resamples those task identities within each host/model stratum and retains the paired observations. The interval concerns variability over the observed authored task distribution. It does not estimate performance on an unspecified universe of production repositories. Tasks share six authored families; dependence between tasks within a family is not modelled by this task-level bootstrap.

The published ratio uses sums of tokens, not the average of per-task percentages. Larger trajectories therefore contribute more to the aggregate ratio. An average per-task percentage would be a different estimand. Raw task-level traces are retained locally for audit but are not distributed with this presentation edition.

### Ceiling, selection and shared provenance

Both systems solve all current functional tests, limiting discrimination. The bank was authored during the research programme, rather than collected by an independent blinded curator. There is no clean-holdout claim or training-contamination audit. Cross-host reuse and repeated model routes do not create independent task diversity.

There are multiple endpoints and four reported strata. Intervals are pointwise, not adjusted for a family-wide decision. No non-inferiority margin, equivalence test or universal quality-preserving saving is claimed. Post-hoc component analysis and historical reanalyses remain explicitly exploratory.

### Environment, implementation and reproducibility

The two hosts differ in operating system, hardware, executor stack and platform-specific source snapshot. Provider behavior and cache availability can vary. Source hashes verify which code participated; they do not make the two platform implementations identical or prove a reproducible binary build.

Private graders and task payloads are not released in this edition. Consequently this is an auditable internal experimental report with published aggregates and source lineage, not a fully independently reproducible public benchmark package. Releasing sanitized tasks, evaluator recipes and independent replication would strengthen the evidence.


## 13. The next experiment should be different
External repositories and controlled ablations address the remaining questions.

More repeats on the same easy tasks estimate run variability; they do not create broader external validity. The next useful increase is in independent, discriminating tasks and better controls. More machines can shorten execution, but cannot repair confounded protocols or a quality ceiling.

### External repository qualification: five cases, zero model results

A deterministic six-issue evaluator sample was selected from official SWE-bench Multilingual: two Axios, two jq and two Ruff issues. Five passed the local starter/gold qualification. Axios issue 4738 produced passing gold TAP output but reached the official timeout and remains unqualified. No agent model series has been registered or run on these external issues.

The accepted evaluator cases are axios__axios-4731, jqlang__jq-2235, jqlang__jq-2598, astral-sh__ruff-15309 and astral-sh__ruff-15330. Evaluation ran without network, with dropped capabilities, no-new-privileges, read-only root filesystem and bounded resources. At this historical checkpoint, the full-workspace/patch adapter was not qualified for these five official issues. Later beta.2 integration tasks on Go chi, JavaScript d3-array and Rust semver exercised real repositories on both PCs; they are separate acceptance checks, not paired research or solutions to those five issues. Gold patches and hidden test lists must stay outside model input.

### A proposed control matrix

| Question | Proposed control | Required outcome |
| --- | --- | --- |
| Is it only context overhead? | Native CLI with minimal matched context; Sky and mini with no preload | Paired tokens and independently measured quality. |
| Which mechanism matters? | Hold task/model/tools constant; vary history, prompt, stop or submission policy separately | Predeclared ablations; no tuning on the final test set. |
| Does quality hold? | Harder tasks, blind curation, declared non-inferiority margin and power | Functional, regression and strict results with failures retained. |
| Does it generalize? | Qualified real repositories, multiple languages and project sizes | Issue-level paired evaluation; no gold/test leakage. |

This matrix is a proposal, not evidence that these experiments have happened. Any new series needs a frozen task allocation, independent acceptance, an analysis plan and registration before calls. The present report supplies the baseline evidence and names the unresolved questions.


## 14. Source, provenance and references
A reader should be able to tell exactly which claim belongs to which build.

The v359 measurements belong to the separate Linux and Windows project-capable research snapshots named below. They remain unchanged. The default branch now contains unified 0.1.0-beta.2 source and native packages, with a separate Go/JavaScript/Rust repository-integration acceptance record. The Agent First adapter is a later packaging/integration change over that beta core. Neither later build inherits the historical token estimates without a new matched study.

#### Linux

[research/sky-linux-project-v359](https://github.com/teo-nex/Sky/tree/research/sky-linux-project-v359)

Commit: 23da18aef0b19d7c444bbf147b4e982979832e54

Binary SHA-256: f1b53b2e8ce86018228a6ad3a83e37b41fe245c63fdc50f853cba70ef57259d5

124 source files and 6 helper files verified.

#### Windows

[research/sky-windows-project-v359](https://github.com/teo-nex/Sky/tree/research/sky-windows-project-v359)

Commit: 21557e58f9f58cee3f14259c5be3a1c636eb292e

Binary SHA-256: abb7ab8d0ce8cf1da0a4a725b66bc25cd5622e58f629d647e2e1f65329e746e8

142 source files and 6 helper files verified.

mini-SWE-agent source commit: 04d809ceab9df28f9adaed044884180159172930

### Evidence release boundary

This edition publishes aggregate tables, methods, task identities, source commits and SHA-256 fingerprints of accepted local reports. It excludes raw prompts and responses, credentials, private graders, reference patches, complete task banks and operator-specific machine state. A report hash commits to an artifact’s bytes; without the artifact itself it is not independent verification of its contents.

The source and presentation repository is private at publication time. Public web hosting is not deployed by this work. A future public release needs explicit acceptance of both the data boundary and the claims. The numbers in the downloadable aggregate dataset are shared by both language editions, avoiding separate hand-maintained result tables.

### Primary references and related work

[MBPP: Program Synthesis with Large Language Models](https://arxiv.org/abs/2108.07732) introduces a collection of short Python programming tasks. It explains the function-level nature of that benchmark; Sky’s authored engineering bank is a different dataset.

[mini-SWE-agent official source](https://github.com/SWE-agent/mini-swe-agent) documents a lightweight agent with linear message history. [SWE-agent](https://arxiv.org/abs/2405.15793) studies how the agent–computer interface affects software-engineering performance. These are prior examples of treating the execution interface as important. We do not claim that scoped context, lightweight agents or harness optimization originated with Sky.

[Official SWE-bench Multilingual](https://www.swebench.com/multilingual) describes 300 real repository issues across 42 repositories and nine languages. Its repository-level setting motivates the next evaluation stage; five qualified evaluators do not constitute Sky performance on that benchmark. Dataset snapshot: 846e647b9f33c0b51b739d005d13d85493c9af09. Evaluator snapshot: 02e7a74ffd0b707aab73d203fe87bdc7c76afc8e.

### Accepted local artifact fingerprints

| Artifact | SHA-256 |
| --- | --- |
| main-final-audit/SUMMARY.json | e06a6ec4325f1b23dc6da3ad3a8ddafb2f1783f2e75416a4ac391804ce355a39 |
| main-final-audit/ANALYSIS.json | fb4a1240bb7102e395fd1e1364afab981f840476df642a355c62162a471b822d |
| main-mechanism-exploratory/COMPONENTS.json | e4a1a051582d72e522c18522f5e55bd50ddbb682043cf903c37440edbbab1dcb |
| publication/SOURCE-PUSH-VERIFIED.json | c1009f4fb74983f19c3d487ed5cba3579ef5b729e54664523cfa70bdd90bb25f |
| HISTORICAL-RESEARCH.ru.md | 284c43002cce837de1938006478a035c2eff5af4102d70af722bcae32a2d6089 |
| SCIENTIFIC-LIMITS.json | ecf6da8b19b63831796b5d53f8332af02e3ba6ac1be96a3148e03506d872d6b0 |
| external-repos/RESULTS.ru.md | 4b43a5d8d7b287d8d41874429fd2b23b74226a452331898f33d79de9a5661bd6 |
| bank/QUALIFICATION.json | e5fc2885675e8f36c7e7ecc36a28e1432f1f20d0806b1dab9a26657a6282d240 |
