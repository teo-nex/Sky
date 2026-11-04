# Platform status

Status is evidence-bounded: a native executable, a successful test, an end-to-end qualification and a portable release are different milestones.

| Platform | Confirmed implementation | Validation scope | Limits |
| --- | --- | --- | --- |
| macOS ARM64 | Agent First package, native coordinator and Podman-backed Linux OCI execution | Published beta.2-agent.1 platform patch and separate mirrored study | Intel Macs and Docker Desktop on macOS are not qualified by this package; historical outcomes stay frozen |
| Linux | Native ELF agent, Python runtime, Linux OCI executor | Native boundary tests, actual SSH/OCI synthetic qualification and separately registered live paired work | Dedicated operator-configured environment; no broad distribution claim |
| Windows | Native PE agent and Python 3.13 runtime | Native file/contract tests, actual OCI tests and separately registered paired work | Linux OCI through existing Docker Desktop; not native Windows isolation |

Exact source snapshots are recorded in [native build provenance](RESEARCH-NATIVE-v351.ru.md) and its JSON companion. Historical Linux and Windows branches preserve different source adaptations. The closed beta source combines them in the default branch; see [the beta guide](../beta/README.en.md) and [current acceptance](CLOSED-BETA.md).

New stability fixes are qualified outside frozen study runtimes. A historical failed outcome remains a failed or unobserved outcome, even when later diagnostics pass. Container cleanup is checked against actual resource state rather than relying only on a helper success flag.

The [completed mirrored release study](research/BETA2-MIRRORED.en.md) adds 324 MAIN assignments per host with exact [archive hashes](../research/beta2-mirrored-20261104/release-assets.json). Sky/mini coordinators are native, generated code runs in OCI, and official Codex CLI itself runs in Linux OCI on every host. This is not a three-native-CLI or OS-isolation comparison.

## Safety and operation

Workspaces and operations are restricted by explicit contracts. Private grading stays on the parent. Gateway credentials remain on the parent and are not sent to remote workers. Existing network, SSH and daemon security settings are not modified by the research runner.

A passing qualification is not a guarantee for all workloads. Historical research runtimes retain their host-specific paths. The closed beta uses an installation-relative runtime and requires an existing Python/Docker/local-gateway environment. See its explicit limits in the beta guide.
