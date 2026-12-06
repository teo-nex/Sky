# Repository closed beta 0.1.0-beta.2

> Historical acceptance record. For a new installation, use the [current native client guide](sky-rs-port.md).

[English installation](https://github.com/teo-nex/Sky/blob/v0.1.0-beta.2/beta/README.en.md) · [Установка на русском](https://github.com/teo-nex/Sky/blob/v0.1.0-beta.2/beta/README.ru.md) · [Полная русская приёмка](CLOSED-BETA.ru.md) · [Historical release](https://github.com/teo-nex/Sky/releases/tag/v0.1.0-beta.2)

The unified source and native Windows/Linux packages support operator-defined
repository checks. The agent reads selected files itself, changes only explicitly
allowed paths and delivers only after the declared checks and final verification
pass. Go, Rust/Cargo, Node/JavaScript and TypeScript tools can be supplied in a
pinned Linux OCI image; Python remains supported. This is an operator-assisted,
unsigned closed beta, with the limits below.

## Actual upstream repository integration

Acceptance used fresh installation and project directories on two already
configured x86_64 PCs on 2–3 November 2026. It did not reinstall either OS.
The native agents are PE on Windows and ELF on Linux. Both execute checks in Linux
OCI; Windows uses existing Docker Desktop, not native Windows isolation.

The model was `codex/gpt-6-luna`. Each task began from an upstream repository
snapshot with a restored bug and public regression tests. The worker received the
task and inventory, then read files itself: no source, reference patch or solution
preload. These are known historical integration cases, not random holdout tasks.

| Language / repository | Full declared suite | Windows | Linux |
| --- | --- | --- | --- |
| Go / [go-chi/chi](https://github.com/go-chi/chi) | `go test ./...` | Applied; 2 requests | Applied; 2 requests |
| JavaScript / [d3/d3-array](https://github.com/d3/d3-array) | `npm test`: Mocha + ESLint | Applied; 6 requests | Applied; 5 requests |
| Rust / [dtolnay/semver](https://github.com/dtolnay/semver) | `cargo test --offline` | Applied; 11 requests | Applied; 24 requests |

All six compatibility cells have an applied model-produced patch, preserved
read-only inputs and an independently repeated full project suite using the final
package runtime. The matrix combines separately registered product regression
runs; it is not a first-attempt success-rate estimate. Go and Rust model tasks ran
on the preceding beta.2 candidate; their applied patches were checked again with
the final runtime. JavaScript model tasks ran directly from the final archives.
The preceding candidate differed in helper wire encoding, helper hashes and guide
links; its Go/Rust execution code was retained.

Cases and exact upstream changes:

- `chi`: CORS/preflight handling must not alter the active route context. Fix
  [`3a33ba5`](https://github.com/go-chi/chi/commit/3a33ba578e0dd93444e0ff386cc26e665d92e31e).
- `d3-array`: quantile index must preserve original positions when values are
  filtered. Fix [`f005cf8`](https://github.com/d3/d3-array/commit/f005cf8581fd23b1e98be69a84f6535873df10c4).
- `semver`: partial less-than requirements must exclude inappropriate prerelease
  versions. Fix [`5742fc2`](https://github.com/dtolnay/semver/commit/5742fc2f584dc14b46199d797de65305fe9b5144).

The `chi` public TLS fixtures were renamed from excluded PEM names to `.fixture`,
with exact bytes preserved and test paths adjusted. The historical semver debug
NUL expectation was adapted to current compiler escaping; matcher logic and
assertions were not removed. The d3 suite contains one upstream pending test.
These adaptations and starter-fails/reference-passes evidence are retained in the
private acceptance record. They limit comparisons with unmodified upstream runs.

## Failures are retained

Seventeen live integration attempts were made across three declared product
regression stages. Nine produced applied, checked results; eight did not. The
final compatibility matrix above does not replace those eight failures. All
132 actual upstream requests have observed terminal usage; missing cache fields
remain unknown. No success-rate, equal-quality, financial or token-saving claim
is derived from this selected integration set.

The earlier failures exposed an unconditional `TASK.md` prompt instruction and a
check-log display limit incorrectly treated as lost capture. Both were fixed.
A later Windows JavaScript failure exposed locale-sensitive JSON output: CP1251
could not encode a checkmark in test logs. A zero-model subprocess reproduction
failed at serialization. Helpers now emit ASCII-escaped JSON, which is valid
UTF-8 and preserves decoded Unicode. Actual CLI checks with Unicode output and
exit codes 0 and 7 passed on both PCs. The new JavaScript runs were registered
separately and use new packages/projects. Original failed runs remain unchanged.
Initial DeepSeek repository attempts included a Go success and two failures;
this release does not certify all repositories or models from those attempts.

## Installation, boundaries and source checks

Both final archives were SHA-verified, installed into new directories, configured
with exact local image IDs, and passed `doctor` with an actual container lifecycle.
Image IDs differ between Docker daemons; the transferred image's full Config and
18 RootFS layers were verified equal. Dependencies were prepared before model
execution; checks had no registry access or host mounts.

Actual boundary probes on both PCs checked UID 1000, denied rootfs writes, denied
source writes, denied external networking and bounded timeout. Cleanup receipts
and actual absence of the exact owned containers were checked. TypeScript 5.9.3
compiled a good input and rejected a bad input on both PCs; this is a compiler
smoke, not a TypeScript upstream model task. Verbose passing/failing logs and the
real capture limit were tested. Complete captured logs have SHA receipts and a
labelled display excerpt; timeout, nonzero exit, real capture truncation, scope
violation or failed cleanup still prevents acceptance.

Source checks passed: Linux 267 library tests, with 4 environment-dependent tests
ignored; Windows 9 native contract and 8 filesystem tests; 17 launcher/runtime
regressions on the build operator's Mac. These are native/local checks, not hosted
CI or broad distribution coverage. The earlier beta's authored two-file Python
onboarding and install/removal record is preserved in [beta.1 acceptance](CLOSED-BETA-1.md).

Remote live acceptance used existing strict SSH and a stdio relay to local Mac
OmniRoute. The gateway key stayed in Mac memory. This verifies that transport;
it is not a separately deployed gateway on either PC. No SSH, network, security,
Docker daemon, global authentication or VM configuration was changed.

## Exact packages and reproducibility

| Archive | SHA-256 |
| --- | --- |
| `sky-0.1.0-beta.2-windows-x86_64.zip` | `16dbaba1a6f0f127bda7646cec790e245ca5b7ffc2b6a87cfdfe6b8e6ab9379d` |
| `sky-0.1.0-beta.2-linux-x86_64.tar.gz` | `44bb96be639bfce886dc9918efb1daf6f36f2e26cb79add7f8664691ed48b961` |

Each archive contains `MANIFEST.json`, payload hashes, `SOURCE.json` with native
source hashes and feature pins, English/Russian guides, installer, runtime,
example and toolchain Dockerfile. The prerelease also has `SHA256SUMS` and a
sanitized `BETA-ACCEPTANCE.json`. Research raw data, task snapshots, credentials,
images and private graders are excluded. The repository and release stay private.

Build natively with provisioned toolchains and cached dependencies:

```sh
cargo build --release --locked --offline --manifest-path crates/sky/Cargo.toml --features study-source-prefill,study-identity-home-stability,study-fused-verify,study-post-write-receipt,study-stream-budget,study-batch-complete,study-denied-read-recovery
python3 -B beta/build_package.py --binary crates/sky/target/release/sky --platform linux-x86_64 --output /existing-parent/new-output
```

Windows uses `sky.exe` and `--platform windows-x86_64`. Respect an overridden
Cargo target directory. Feature names are inherited from the research core;
source/reference preloading is explicitly disabled in the beta configuration.
The optional polyglot image pins base/toolchain registry digests; apt packages
resolve at build time, so the Dockerfile is not a bit-reproducible image recipe.
The already accepted image was transferred to Windows: networked image building
from its SSH session remains unverified because the existing Docker credential
helper requires its Windows logon context. No credential settings were changed.

## Compatibility limits

- Requires x86_64, Python 3.11+, working Docker access, an operator-prepared Linux
  image with dependencies and a compatible local streaming gateway. No Rust
  toolchain is needed to install a binary package. Packages are unsigned.
- At most 2048 selected files, 4 MiB/file, 32 MiB total and 256 writable/created
  paths. Public config allowlists and secret/cache filters do not detect every
  secret: review selected files before sending them to a provider.
- Explicit `--write`, `--create` and repeated `--check` argv; no host shell.
  New files need an existing parent directory. Applying several files is not a
  single transaction. Use version control and inspect the diff.
- Read-only, nonroot, networkless checks run in a disposable build copy, with
  2 CPUs, 2 GiB RAM, 128 processes and a 1 GiB executable scratch tmpfs.
  Toolchains/dependencies must fit; no download or fallback occurs during checks.
- No general support claim for monorepos, symlinks/submodules, LFS, native npm
  addons, arbitrary workspace dependency layouts, native Windows builds, signed
  installers or fresh-OS/unattended operation. TypeScript has compiler smoke
  coverage, not the same model-task coverage as Go/JavaScript/Rust.

Historical research snapshots and outcomes are unchanged and do not measure this
beta. For issues use the [private bug template](../.github/ISSUE_TEMPLATE/beta-bug.md)
and attach only inspected, redacted evidence. Public hosting is not deployed.
