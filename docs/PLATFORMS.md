# Platform status

Status is evidence-bounded: a native executable, a successful test, an end-to-end qualification and a portable release are different milestones.

| Platform | Confirmed implementation | Validation scope | Limits |
| --- | --- | --- | --- |
| macOS | Original research execution runtime | Historical separately pinned studies | Frozen historical outcomes are not replaced by newer implementations |
| Linux | Native ELF agent, Python runtime, Linux OCI executor | Native boundary tests, actual SSH/OCI synthetic qualification and separately registered live paired work | Dedicated operator-configured environment; no broad distribution claim |
| Windows | Native PE agent and Python 3.13 runtime | Native file/contract tests, actual OCI tests and separately registered paired work | Linux OCI through existing Docker Desktop; not native Windows isolation |

Exact source snapshots are recorded in [native build provenance](RESEARCH-NATIVE-v351.ru.md) and its JSON companion. Linux and Windows branches contain different source adaptations; combining them into one release requires a separate build and acceptance effort.

New stability fixes are qualified outside frozen study runtimes. A historical failed outcome remains a failed or unobserved outcome, even when later diagnostics pass. Container cleanup is checked against actual resource state rather than relying only on a helper success flag.

## Safety and operation

Workspaces and operations are restricted by explicit contracts. Private grading stays on the parent. Gateway credentials remain on the parent and are not sent to remote workers. Existing network, SSH and daemon security settings are not modified by the research runner.

A passing qualification is not a guarantee for all workloads. This repository is a research preview, with host-specific paths and pinned runtimes documented in the build notes.
