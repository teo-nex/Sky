# Windows cleanup update — v355

The [Windows cleanup research branch](https://github.com/teo-nex/Sky/tree/82728aa08fd0f338f7798f438d804c32e9a6f5ca) contains the exact Rust source used to build the separately qualified Windows candidate, plus its [Python OCI helpers](https://github.com/teo-nex/Sky/tree/82728aa08fd0f338f7798f438d804c32e9a6f5ca/research/windows-cleanup-v355). The [machine-readable manifest](WINDOWS-CLEANUP-v355.json) records the source inventory, runtime hashes and qualified executable hash. Historical source branches and study runtimes remain unchanged.

A cancellation during container creation could return before the Docker client had settled. The previous helper could report cleanup success after a removal attempt returned “no such container”, while the daemon created the resource later. Stress testing found retained resources; a controlled regression reproduced that mechanism. The original daemon event trace was unavailable, so the exact timing of the historical incident is not asserted as proven.

The updated helper waits for creation to settle, distinguishes a confirmed container ID from an uncertain create, and checks actual resource absence after removal. Cleanup uncertainty fails closed. The workspace and sandbox restrictions are retained. Both Sky and mini use the same updated OCI environment in the new comparison cohort.

Validation completed before new MAIN calls:

- Eight targeted cancellation/cleanup regression tests.
- Thirty native Windows boundary and actual OCI integration tests.
- Forty-eight actual cancellation cases across concurrency 4, 8, 16 and 20; no retained owned containers after acceptance.
- Eight overlapping scripted end-to-end native/OCI executions covering both agents, with zero inference calls.
- A separately registered four-execution live development gate on the two named study models. Raw request/SSE/usage acceptance is kept in the private local provenance store.

These checks do not establish production readiness or performance on arbitrary repositories. The code retains explicit operator-configured Windows paths and runtime hashes; it is not a portable installer. Deploying elsewhere requires a separately reviewed build configuration and fresh qualification, rather than changing the runtime underneath a frozen study. Research tasks, private graders, model traces, credentials and live machine state are excluded from Git.
