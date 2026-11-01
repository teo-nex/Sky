<p align="center"><img src="site/assets/star.svg" width="60" alt="Sky star"></p>
<h1 align="center">Sky</h1>
<p align="center"><strong>Beyond the limits.</strong><br>Scoped workers. Explicit checks. Verifiable delivery.</p>
<p align="center"><a href="docs/PLATFORMS.md">Platforms</a> · <a href="docs/RESEARCH.md">Research</a> · <a href="docs/DEVELOPMENT.ru.md">Development</a> · <a href="site/">Website source</a></p>

Sky is an experimental execution layer for AI coding agents. A parent delegates a bounded task to a worker with a dedicated context and workspace, then receives the artifact and verification evidence.

The repository contains **operator-configured research snapshots**, rather than a general-purpose production release. Platform branches have separate runtime dependencies and acceptance records. No universal token saving or quality guarantee is claimed.

## How it works

1. **Contract** — define the task, inputs, allowed changes and checks.
2. **Execution** — the worker reads its inputs, edits in a scoped workspace and runs checks.
3. **Delivery** — retain the result and evidence for independent review.

In the current Sky/mini-SWE-agent comparison, the parent is deterministic and uses no model tokens. Both workers receive identical public files and read them independently; source preloading is disabled. This setting measures the execution systems under matched task conditions, separately from broader parent-agent studies.

## Platform snapshots

| Platform | Agent | Research executor | Source branch |
| --- | --- | --- | --- |
| macOS | Original research runtime | Dedicated OCI research environment | [`research/sky-mini-oci-fullfeatures-v349`](https://github.com/teo-nex/Sky/tree/research/sky-mini-oci-fullfeatures-v349) |
| Linux | Native ELF | Linux OCI | [`research/sky-linux-native-v351`](https://github.com/teo-nex/Sky/tree/research/sky-linux-native-v351) |
| Windows | Native PE and Python 3.13 | Linux OCI through Docker Desktop | [`research/sky-windows-native-v351`](https://github.com/teo-nex/Sky/tree/research/sky-windows-native-v351) |

These are separate snapshots. The Windows agent runs natively; its research executor is **Linux OCI**, not native Windows isolation. The platform branches are not presented as a unified, portable release. See [platform details](docs/PLATFORMS.md).

The default branch retains the original v177 source snapshot. Current platform builds live on the named research branches. The separately qualified [Windows cleanup update](docs/WINDOWS-CLEANUP-v355.md) is published on [`research/sky-windows-cleanup-v355`](https://github.com/teo-nex/Sky/tree/research/sky-windows-cleanup-v355), with exact source and runtime helper hashes. Historical branches remain unchanged.

## Research

The active comparison uses MBPP Python functions, matched models and budgets, preserved failures, authoritative request usage, and separate functional/strict quality measures. These tasks do not establish repository-scale effectiveness. Unknown usage and unavailable cache data are retained as unknown. Read [methods and claim boundaries](docs/RESEARCH.md).

Raw model requests, credentials, private graders, task banks, machine-specific state and unreleased results are excluded from Git. Historical experiments keep their original pinned runtime and outcomes.

## Development and presentation

Start with the [development notes](docs/DEVELOPMENT.ru.md), [native build provenance](docs/RESEARCH-NATIVE-v351.ru.md) and [original snapshot notes](docs/RESEARCH-BUILD-v348.ru.md). Build instructions apply to the named snapshot and its operator-configured environment; clone-and-run portability is not yet claimed.

The [static website](site/) follows the supplied space/gold design direction and uses original SVG art. It contains no tracking, fabricated benchmark numbers or fake signup flow. Preview from the repository root with `python3 -m http.server 8080 --bind 127.0.0.1`, then open `/site/`. [Design tokens and assets](docs/DESIGN.md).
