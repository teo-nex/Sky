# Research methods and claim boundaries

The current comparison asks what Sky contributes beyond reducing the initial context. Sky and mini-SWE-agent receive the same task, starter solution and public check files, and read those files themselves. Neither receives a preloaded source solution. Private tests are not supplied to either model.

The scope is MBPP Python functions. Models are evaluated separately: `codex/gpt-6-luna` and `commandcode/deepseek/deepseek-v4.1-flash`. Fixed per-root budgets cover model requests, tool calls, elapsed time, context bytes and output. Arms run serially within a pair. Newly authorized repetitions have new registrations and identities; they do not replace historical outcomes.

## Accounting

- Deterministic parent orchestration uses zero model tokens in this comparison; worker usage is combined model usage.
- Original upstream requests, dispatch records, response streams and receipts are the accounting evidence. RPC diagnostics are not added a second time.
- Logical usage, cached/uncached input, output and time are different measures. Missing usage and missing cache fields are not zero.
- All assigned outcomes are retained, including scope, budget, quality and infrastructure failures. Quality failures are not retried for a better score.
- Functional success and strict delivery success are reported separately. Infrastructure-unobserved quality is not replaced by later diagnostic grading.

## Interpretation

Analysis is model- and host-specific. Repeated trials of one task are clustered by task rather than treated as independent tasks. Statistical estimates require complete raw and mapping acceptance; a stopped or partially audited run is not a final statistical result.

A lower token count alone does not establish equivalent quality, monetary savings, repository-scale generalization or superiority over other agents. No percentages from the visual design reference are benchmark claims. Current detailed results remain local pending acceptance.

## Provenance

Platform snapshots and build manifests are documented separately. Historical runs retain their original code, configuration and outcomes. Raw traces, task banks, private graders and credentials are not part of this repository.
