# Sky CI on owned machines

`dev/main` is the integration branch. Feature PRs target `dev/main`. The
pre-release PR targets `main` from `dev/main` after integration and release
validation have passed for its head SHA. Feature-branch pushes do not queue
native builds.

The coordinator runs on the macOS user account. Its periodic launchd job reads
the head of `dev/main` from GitHub, fetches that exact SHA and sends the same Git
archive to Linux x86_64, Windows x86_64 and macOS arm64. GitHub displays the
aggregate commit status `ci/sky` and one status per platform. The scheduler
runs only one matrix at a time and uses the latest integration head on its
next poll. Access to the GitHub account stays on the coordinator.

Each runner uses the repository lockfile and the standalone features, runs the
Rust tests, builds a native archive and verifies installation. Integration
builds use the optimized `ci` profile with LTO disabled. Release validation
uses the `release` profile with Fat LTO and one codegen unit. Its commit status
is `ci/sky/release` and its archives are stored separately from integration
archives, which have a `sky-ci-native-` prefix. The installed
smoke exercises doctor, Codex MCP registration, project policy, delegation and
cancellation against a loopback model fixture. macOS uses the native sandbox.
Windows and Linux use a pinned local Docker image with Python. Each run stores
the source SHA, logs, receipts, and SHA-256 of the archives in the configured
state directory.

The receipt records elapsed seconds for test compilation, test execution,
binary build, packaging and installed smoke. For a profile comparison, run
integration and release validation on the same SHA, then compare `timings.build`
and `archive_size` per platform. Record whether each target cache was warm.

## Operator commands

Run `python3 -I scripts/ci/coordinator.py --config /path/to/config.json` for the
current integration head. Use `--ref <40-character SHA>` for a commit you have
reviewed and `--retry` to re-run failed lanes while keeping their previous
evidence. The coordinator trusts code integrated into `dev/main`. Arbitrary
unreviewed PRs are outside the automatic queue.

A busy scheduler skips an ordinary poll. An explicit commit, retry or coverage
request returns exit code 75 when the scheduler is busy. Snapshot preparation
errors produce an error status for runs that publish statuses.

Use `--mode release --ref <SHA>` to validate release archives on all three
platforms. The same SHA can also be validated in integration mode because the
two modes have separate receipts.

The Linux coverage pilot targets edits to `crates/sky/src/sse.rs`. Build a
baseline with `--mode index --ref <BASE_SHA>` on a reviewed ancestor that
includes the indexing tooling. The Linux runner needs the Rust toolchain's
`llvm-tools-preview` component. Indexing uses a separate Cargo target and
publishes no GitHub status. It records covered Rust source lines for each exact
test name, including coverage from child binaries when LLVM emits their profiles.

Run `--ref <SHA> --coverage-base <BASE_SHA>` to compare the selected cases
with the full suite. Compare `selected_tests_passed` and `full_tests_passed`
in the Linux receipt, and see the selected names in `selected-tests.log`.
After reviewing the comparison, `--select-tests` runs only the selected Linux
cases and the installed smoke. Windows and macOS still run their full suite.
The runner compiles the test binaries once and runs at most two selected
cases at a time. Uncovered lines, insertion-only hunks, other changed files,
an altered test inventory and missing baseline evidence fall back to the
full suite. This pilot reports
under `ci/sky/shadow` or `ci/sky/selected`.

The coordinator recalculates the selection before reusing experiment receipts.
A newly available index gets its own selected-lane cache. Other successful
lanes can reuse their evidence within the experiment. Worker scratch directories
are removed when the worker exits normally or handles an error. The coordinator
retains transferred evidence and transport diagnostics.

The configuration has `git`, `gh`, and `state` paths and a `lanes` table keyed
by `linux-x86_64`, `windows-x86_64` and `macos-arm64`. Each lane has `python`,
`cargo` and a shared Cargo `target`. Each worker creates its job directory in
the runner account's temporary directory. SSH lanes also contain a
preconfigured noninteractive SSH argument list. Windows and Linux provide a
cached Docker `image` by immutable ID. The macOS lane uses local paths. Python
3.12 or later and native Rust toolchains are required.
