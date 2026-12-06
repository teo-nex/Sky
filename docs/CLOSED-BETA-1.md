# Closed beta 0.1.0-beta.1

> Historical acceptance record. For a new installation, use the [current native client guide](sky-rs-port.md).

[English installation guide](https://github.com/teo-nex/Sky/blob/v0.1.0-beta.1/beta/README.en.md) · [Полная инструкция на русском](https://github.com/teo-nex/Sky/blob/v0.1.0-beta.1/beta/README.ru.md) · [Packages for this historical release](https://github.com/teo-nex/Sky/releases/tag/v0.1.0-beta.1)

This release brings the Linux and Windows project implementations into one source
tree. The release tag, `crates/sky`, and the installation-relative `beta/runtime`
describe the current beta. Historical research branches, inputs and outcomes stay
unchanged. The research report measures its named snapshots, not this release.

## What is accepted

Acceptance was performed on 2–3 November 2026 from the actual distribution archives,
with new installation and project directories on two already configured hosts.
This was not a clean operating-system installation.

| Check | Windows x86_64 | Linux x86_64 |
| --- | --- | --- |
| Package | Native PE, Python launcher | Native ELF, Python launcher |
| Fresh install, setup and doctor | Passed | Passed |
| Real model | `codex/gpt-6-luna` | `commandcode/deepseek/deepseek-v4.1-flash` |
| Actual upstream requests | 3, usage present for all 3 | 3, usage present for all 3 |
| Onboarding task | Two-file Python ledger implementation | Same task and starter |
| Starter | Included tests fail before model execution | Included tests fail before model execution |
| Delivered and applied result | 15/15 independent host tests pass | 15/15 independent host tests pass |
| Container boundaries | 5 actual probes pass | 5 actual probes pass |
| Installer / removal lifecycle | 8 checks pass | 8 checks pass |

The onboarding example is authored for installation acceptance. It is not an
external holdout, a real-repository benchmark, or evidence of a token-saving ratio.
Both workers read their project files themselves. The two live tasks ran at the
same time. Their gateway was on the operator's Mac, reached through an authenticated
SSH stdio relay; the gateway key stayed in Mac memory. This acceptance covers that
transport, rather than a separately installed gateway service on each remote PC.
Ordinary local use requires the local gateway described in the installation guide.

The boundary probes check nonroot UID 1000, denied root-filesystem writes, denied
read-only project writes, denied external network access, and command timeout.
Cleanup receipts are retained, and actual owned-container absence is checked.
Windows uses the existing Docker Desktop **Linux OCI** backend; this is not native
Windows process isolation.

Lifecycle checks cover a new install, refusal to overwrite an existing install,
setup, missing credentials without model dispatch or source changes, refusal to
delete retained run evidence without `--purge`, refusal to delete unexpected files,
removal of only the owned installation with the external project preserved, and
rejection of a deliberately damaged package.

Source-level checks also passed: Linux 263 library tests (4 environment-dependent
tests ignored), Windows 9 native contract tests and 8 native filesystem tests,
and 8 launcher/installer regression tests on the build operator's Mac. These are
local native-host checks, not a claim of hosted CI or broad OS coverage.

## Exact packages

The prerelease contains both archives and a `SHA256SUMS` file. Each archive also
contains `MANIFEST.json` with payload hashes, and `SOURCE.json` with native source
hashes, build features and release-tag provenance.

| Archive | SHA-256 |
| --- | --- |
| `sky-0.1.0-beta.1-windows-x86_64.zip` | `4840858f5f3776af155963d715e6a8e5c4efeb2fb231dfdd91f93c8c328e3095` |
| `sky-0.1.0-beta.1-linux-x86_64.tar.gz` | `a97f259777f95b06857bb034fa2c733ddf52939ab8149a71e0cf3891541d40b2` |

Native PE SHA-256: `96711d5febd47a67cee7ea964e9cafc428eaa27fb8a45c08f2d6ae96b08b7555`.
Native ELF SHA-256: `64f8cb6e1cf8a7f88a05c90905f30a616de547cbc46c94fa55259ee6be0e9c1d`.
The binaries are built from the same Rust source files and Cargo metadata. The
platform branches are selected by compilation configuration.

To build from source with an already provisioned Rust toolchain and cached
dependencies:

```sh
cargo build --release --locked --offline --manifest-path crates/sky/Cargo.toml --features study-source-prefill,study-identity-home-stability,study-fused-verify,study-post-write-receipt,study-stream-budget,study-batch-complete,study-denied-read-recovery
python3 -B beta/build_package.py --binary crates/sky/target/release/sky --platform linux-x86_64 --output /existing-parent/new-output
```

For Windows, build natively and use `sky.exe` and `--platform windows-x86_64`.
Use the actual Cargo target directory if overridden by the build environment.
The feature names are inherited from the research core; the beta configuration
explicitly disables source and reference preloading.

## Known limits and retained failures

This is an **operator-assisted closed beta for bounded Python projects**. It needs
Python 3.11+, working Docker access, the pinned Linux Python image and a compatible
local model gateway. It is not a self-contained installer. Packages are unsigned;
do not disable platform security controls to use them.

Only existing explicitly writable files can be edited. The default retains a
candidate; `--apply` is explicit, keeps original copies and rejects source drift.
Applying several files is not a single filesystem transaction. Keep projects in
version control. Project filtering is not a secret detector: inspect selected files
before sending them to a model. Installation and task artifacts may contain code
and model output and should stay private.

An experimental native Windows AppContainer test failed during integration with
`EPHEMERAL_APPCONTAINER_CREATE_FAILED` / Windows error 2. That backend is outside
this beta and is explicitly ignored pending separate host qualification. It is
not counted as a passing check. The supported Windows execution path is Docker
Linux OCI. Initial integration failures involving a historical Windows workspace
anchor and a Linux CLI platform gate were corrected before the accepted archives
were built. Earlier failed attempts remain in the operator's private evidence.

Both accepted live tasks have complete observed request usage. That does not
remove unknown usage from historical studies, certify equality of quality, or
establish financial savings. Broader repository compatibility, native Windows
sandboxing, signed installers and unattended long-duration use remain outside
this release's acceptance.

## Feedback

Use the private repository's [beta bug report template](../.github/ISSUE_TEMPLATE/beta-bug.md).
Include platform versions, archive checksum, the relevant error and redacted run
evidence. Never attach credentials, environment dumps, or private project traces
without inspecting them. The repository and prerelease remain private; the website
source is included, but public hosting has not been deployed by this release.
