# Platform support

## Sky Beta 4.9.2

macOS on Apple Silicon uses the native sandbox. Linux x64 supports Docker and Podman with a pinned image. Windows x64 uses Docker Desktop in Linux container mode. Review the candidate before applying changes. Linux and macOS support CLI `run --apply`. Windows requires manual transfer. Each native archive includes its executable, the SHA-256 checksum and the source commit. [4.9.2 release assets](https://github.com/teo-nex/Sky/releases/tag/v0.1.0-beta.4.9.2) · [Installation](sky-rs-port.md)

### Package checks

The [4.9.2 qualification record](https://github.com/teo-nex/Sky/releases/download/v0.1.0-beta.4.9.2/QUALIFICATION.json) covers [commit 218928a](https://github.com/teo-nex/Sky/commit/218928a3950d4bf27cc01a168417aa5c3052599c). The table uses the standalone Rust counts from each platform job. The additional macOS feature runs in the record overlap with these tests.

| Platform | Rust passed | Rust ignored | Installed CLI tasks passed | Installed MCP tasks passed |
| --- | ---: | ---: | ---: | ---: |
| macOS ARM64 | 675 | 7 | 3 | 3 |
| Linux x64 | 639 | 5 | 3 | 3 |
| Windows x64 | 577 | 0 | 3 | 3 |

All three platforms passed upgrade and rollback checks from 4.9 and 4.9.1. The installed tasks use a local model fixture. The separate macOS WebSocket test verified that only the primary connection remained open after each of twelve overlapping request pairs, including a failed response. [Earlier model comparisons](BENCHMARKS.md)

## Qualification of Sky Beta 4.8.9

Each archive contains the native `sky-rs` executable, its SHA-256 and the source commit. Install into a new directory. Python or other language runtimes belong to the projects whose checks use them. [Release packages and checksums](https://github.com/teo-nex/Sky/releases/tag/v0.1.0-beta.4.8.9) · [Инструкция на русском](QUICKSTART.ru.md) · [CLI reference](sky-rs-port.md)

| Released platform | Where project checks run | How to use the verified changes | Passed / ignored tests |
| --- | --- | --- | ---: |
| macOS Apple Silicon | Native macOS sandbox by default | Review the candidate. CLI `run --apply` is available. | 720 / 7 |
| Windows x64 | Linux containers in Docker Desktop | Review the candidate and transfer changes manually. | 620 / 1 |
| Linux x64 | Local Docker or Podman with a pinned Linux image. Qualification used Docker. | Review the candidate. CLI `run --apply` is available. | 676 / 6 |

The three release packages passed clean installation, `doctor`, Codex MCP registration, delegation and cancellation with a loopback model fixture. The separate four-way model comparison used Linux workspaces. [Qualification by platform](https://github.com/teo-nex/Sky/releases/download/v0.1.0-beta.4.8.9/QUALIFICATION.json) · [Skybench report](https://github.com/teo-nex/Sky/releases/download/v0.1.0-beta.4.8.9/BENCHMARK.ru.md)

In 4.8.9 on Windows, Docker checks could reject long file names or projects with many subdirectories. Cancellation during workspace preparation could also race with the first provider request. Follow the deferred Windows changes in [PR #59](https://github.com/teo-nex/Sky/pull/59).

## Historical research runtimes

| Platform | Confirmed implementation | Validation scope | Limits |
| --- | --- | --- | --- |
| macOS | Original research execution runtime | Historical separately pinned studies | Frozen historical outcomes are not replaced by newer implementations |
| Linux | Native ELF agent, Python runtime, Linux OCI executor | Native boundary tests, actual SSH/OCI synthetic qualification and separately registered live paired work | Dedicated operator-configured environment; no broad distribution claim |
| Windows | Native PE agent and Python 3.13 runtime | Native file/contract tests, actual OCI tests and separately registered paired work | Linux OCI through existing Docker Desktop; not native Windows isolation |

The older closed beta combined the Linux and Windows adaptations in the Python distribution. Its installation guide and acceptance records apply to that generation. [Native build provenance](RESEARCH-NATIVE-v351.ru.md) · [Historical beta guide](../beta/README.en.md) · [Historical acceptance](CLOSED-BETA.md)

New stability fixes are qualified outside frozen study runtimes. A historical failed outcome remains a failed or unobserved outcome, even when later diagnostics pass. Container cleanup is checked against actual resource state rather than relying only on a helper success flag.

### Research runner setup

Workspaces and operations are restricted by explicit contracts. Private grading stays on the parent. Gateway credentials remain on the parent and are not sent to remote workers. Existing network, SSH and daemon security settings are not modified by the research runner.

Historical research runtimes use host-specific paths. The earlier Python distribution used an installation-relative runtime with a Python, Docker and local gateway environment. [Historical beta guide](../beta/README.en.md)
