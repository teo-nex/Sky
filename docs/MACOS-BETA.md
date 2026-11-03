# macOS platform addition — 0.1.0-beta.2-agent.1

The `macos-arm64` package adds an Apple Silicon host build to the existing Agent
First release. It is an additive platform build, not a replacement of the original
Windows/Linux assets or a retagged release. Its `SOURCE.json` identifies the exact
source commit, native source hashes, all seven compiled research features and the
runtime pin table. Model policy, budgets, sealed file scope, completion rules,
manual apply and the five MCP tools retain the beta.2-agent.1 contract.

The host binary is native Mach-O arm64. Checks use a separately pinned Linux arm64
OCI image through an existing rootless Podman VM and its private local Unix socket.
This is **not native macOS process isolation**. Sky neither creates/configures VMs
nor forwards SSH keys, gateway credentials, project bind mounts or registry auth
into checks. Docker Desktop support exists in the transport but is not accepted by
this platform qualification; Intel Mac is not qualified.

For setup, language toolchains and limits, use the packaged
[English guide](../beta/README.en.md) or [Russian guide](../beta/README.ru.md).
The integration is headless and project-local; parent clients must actually load
and honor the MCP and subagent settings. Editable instructions do not constitute
an OS sandbox for the parent.

Acceptance distinguishes source tests, fresh archive installation, native/MCP
execution, actual OCI boundary probes, model-assisted smoke tasks and research.
Protocol fixtures have zero provider/model calls. Public upstream regressions are
known historical tasks, not unseen holdout benchmarks. This platform addition does
not retroactively extend previous Windows/Linux research to macOS or establish a
token-saving claim. Private raw evidence and task banks do not belong in this repo.

The executable is ad-hoc signed. No Developer ID signing or Apple notarization is
claimed. Installation is into a new operator-owned directory, with Python 3.11+
and an existing running engine, without elevation or global configuration edits.

The [Mac acceptance record](MACOS-BETA-ACCEPTANCE.md) identifies the final archive,
actual checks, corrected defects, failed legacy fixtures and qualification limits.
