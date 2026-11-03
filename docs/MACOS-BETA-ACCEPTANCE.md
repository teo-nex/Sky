# macOS Apple Silicon acceptance — beta.2-agent.1

The additive Mac archive is `sky-0.1.0-beta.2-agent.1-macos-arm64.tar.gz`.
Its source commit is `bb807ad6b1ff1f3bcdf04f32df07d5a6bf203988` on
`release/macos-beta2-agent1-v368`. Documentation may advance independently.
The original release tag and Windows/Linux archives remain unchanged.

| Artifact | SHA256 |
| --- | --- |
| Mac archive | `a843fc47b20659fb4a099d156c1c683ac6f8da5266984a4e4e748c8fe542222c` |
| Native arm64 core | `8d0d749988982f23a31b11c6dbf12edb8c97e26accc3d934071572b954fcc0fe` |

The package records its complete file manifest, 100 native source/config hashes,
seven compiled feature flags and runtime pins. Compared with the original Agent
First tag, the only changed Rust file is the runtime pin table; native model/tool,
prompt, budget and completion logic was not edited.

## Accepted on an Apple Silicon Mac

- Fresh extraction and installation from this archive into a path containing
  spaces, Cyrillic and CJK characters; pinned default arm64 image setup and an
  actual OCI `doctor` lifecycle.
- All five MCP tools, native execution, same-ID idempotence, scope override
  rejection and exact project configuration restoration.
- Actual model-stream cancellation (0.43 seconds); cancellation during a running
  command, stdin EOF and SIGTERM (about 10.2 seconds each), with terminal receipts,
  owned container removal, persisted request IDs and lifetime budget after restart.
- Actual nonroot UID/GID 1000, no host-project/credential mounts, no host gateway
  keys, loopback-only networking, denied egress and denied rootfs/source writes.
  A root-owned readonly snapshot of a host `0600` file remains readable to the
  checker; the host file and its mode remain unchanged.
- Runtime-tamper rejection, refusal to overwrite an installation, refusal to
  discard run evidence without explicit purge and owned uninstall.
- 43 Python tests passed, including negative image, engine, capability, resource,
  namespace and readonly scope checks.
- A new real Luna task through the final native archive changed an existing
  Python source, created a new CLI file, passed eight tests and applied with an
  original backup. Its three actual upstream SSE receipts were checked against
  saved request/response hashes and usage; unknown usage was zero.

Four distinct real-model smoke tasks also passed on the preceding Mac candidate:
Go `go-chi/chi` and Rust `dtolnay/semver` with Luna; JavaScript `d3/d3-array` and a
Python ledger with DeepSeek V4.1 Flash. Three used MCP without applying source
changes; the ledger used explicit CLI apply. All 19 upstream receipts were
verified, with unknown usage zero. Their **retained candidate solutions** were then
checked through fresh installations of the **final archive**, with all registered
checks passing and zero new model calls. These rechecks are not new model results.

## Corrections and limits

Acceptance found and corrected a default image architecture mismatch, unreadable
new `0600` files in the readonly check snapshot, and a SIGTERM traceback after
successful cleanup. Failed runs and harness errors remain in local evidence;
no result from them was rewritten. The failed earlier model-assisted creation
case remains a failed infrastructure acceptance outcome, separate from the new
final-archive task.

The legacy Rust suite is **not completely green**. The library baseline had
293 passing, one failing and six ignored tests; the same
`quick_python_check_runs_with_less_than_the_policy_timeout_remaining` fixture
failed in the configured current run. An earlier integration attempt also lacked
its expected debug runtime directory and failed four tests. These results are
retained; the separate installed-package lifecycle tests above are actual
end-to-end acceptance, not a claim that the entire legacy suite passed.

The host core is native macOS arm64; check programs execute inside an existing
Linux arm64 Podman VM. This does not certify native macOS process isolation.
Docker Desktop on Mac and Intel Mac are unqualified. The binary is ad-hoc signed,
not Developer ID signed or Apple notarized. Existing Python 3.11+, Podman and a
running machine are prerequisites; this is not a fresh-OS provisioning test.
Desktop client loading and prevention of parent-agent bypass were not proved.

These are release acceptance tasks on known public regressions and small authored
projects. They are not holdout research, a quality-equivalence result or evidence
of token savings. Private raw logs, project banks and credentials are not included
in Git. See [setup and platform limits](MACOS-BETA.md) and the packaged bilingual
installation and Agent First guides.
