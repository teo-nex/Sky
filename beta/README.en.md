# Sky 0.1.0-beta.4.7 — repository beta candidate

This guide covers the archived Python launcher. For **4.8.7**, download the native package for your OS and follow the `sky-rs` instructions. [4.8.7 prerelease](https://github.com/teo-nex/Sky/releases/tag/v0.1.0-beta.4.8.7) · [Installation and MCP](../docs/sky-rs-port.md).

For guided installation with bundled Python and ChatGPT sign-in, use the [installer guide](CHATGPT-INSTALL.md). This page describes manual setup with a local gateway.

Configure a new installation for `codex/gpt-6-luna` and put the full
specification in a read-only project file such as `TASK.md` (up to 16,000
UTF-8 bytes).

```sh
python3 -I -B /path/to/sky.py run --project /path/to/repo \
  --task-file TASK.md --write src/module.py --check "python3 -B tests.py"
```

The worker reads the task, edits the declared files and runs the sealed checks.
`RESULT.json` records the status, candidate location and task SHA-256. `DONE`
requires successful checks and a candidate within the declared file scope.
Review the candidate before applying it. Packages target Linux and Windows x86-64
and macOS Apple Silicon. The default beta profile uses the operator's project revision.
The separately built `research` profile retains the frozen study input hashes.

A native Windows/Linux/macOS Rust agent with a standard-library Python launcher.
Repository checks can use Go, Rust/Cargo, JavaScript/Node/npm, TypeScript or Python
when their toolchains and dependencies are in the selected Linux OCI image.
On Windows the agent is native PE; checks use Linux containers through Docker
Desktop. This is not native Windows process isolation.
If Docker Desktop lives outside Program Files, add its CLI directory to PATH
before setup. Sky records the resolved docker.exe for doctor and worker checks.
If Docker has moved after setup, configure a new Sky installation.


## macOS Apple Silicon

Use the `macos-arm64` archive. The Rust core runs natively on macOS; checks run
inside an existing Linux arm64 Podman machine. Start your existing machine before
`setup`; Sky does not create, resize, start or reconfigure VMs. The Unix socket is
recorded in the private installation. No SSH keys or registry credentials are
forwarded to workers. If Podman is installed, exactly one machine must be running.
The Docker Desktop transport is implemented but has not been accepted on this Mac.
Intel Mac is not tested and no Intel asset is offered. The executable is ad-hoc
signed. Gatekeeper may block the bundled Python or the installed core because the
package lacks Developer ID signing and Apple notarization. The installer names
the binary whose launch failed. Verify the package checksum and check System
Settings → Privacy & Security for that specific block, then resume with the same
installer and prefix.

If Docker Desktop is still starting, finish its prompts while the installer
reports readiness progress. Sky requires a private socket owned by your user.
If Docker fails the socket policy or the networkless worker self-test, you can
start one compatible rootless Podman machine and set up a fresh Sky prefix.

The dependency-free example uses the pinned default Python image. For other
languages select an existing arm64 toolchain image or build
`images/Dockerfile.polyglot.macos` with Podman. Allow adequate **VM disk space** for
source images and temporary build layers; host SSD space alone is insufficient.
`prepare_image.py` uses the same selected local engine. Toolchain/dependency
preparation is separate from networkless execution. The macOS platform addition
has its own source commit and runtime hash table in `SOURCE.json`; the original
Windows/Linux release archives and tag are unchanged.

## Install

Requirements: Windows/Linux x86_64 or macOS Apple Silicon arm64, Python 3.11+,
a working existing Linux OCI engine, 5 GiB free,
and a local OpenAI-compatible streaming gateway. Binary installation needs no Rust.
Verify the platform archive against the private release's SHA256SUMS, extract it:

```sh
python3 -I -B install.py --prefix "$HOME/sky-beta-rc3"
# For the dependency-free Python example only:
python3 -I -B "$HOME/sky-beta-rc3/sky.py" setup --model codex/gpt-6-luna --pull-image
python3 -I -B "$HOME/sky-beta-rc3/sky.py" doctor
```

On Windows, use `python` and absolute Windows paths. Install into a new directory on a local volume with persistent ACLs, such as NTFS.
No elevation, global PATH, SSH, network, Docker daemon or gateway changes.
Set `SKY_API_KEY` in the current shell through your existing secret manager.
Only its variable name is saved. Never put credentials in a task or repository.

### Verify the local model route

Use the model ID exposed by your local gateway and pass its loopback API URL
as `setup --base-url http://127.0.0.1:PORT/v1`. Both `setup` and plain `doctor`
report `model_route: not_checked`. Once the gateway and key are ready, run
`sky.py doctor --check-model` using the same Python command as above. This
sends one short streaming request and may consume model quota. A failed check
returns a nonzero exit code and a diagnostic in `RESULT.json`.

If OmniRoute uses `codex-app-server` and returns 503, start a local Codex
app-server WebSocket listener with capability-token authentication. Configure
that transport in OmniRoute with the matching WebSocket URL, token-file
reference, and working directory. A model listing checks only the gateway's
catalog. Re-run `doctor --check-model` to check streaming on the selected route.

## Toolchains and dependencies

For non-Python repositories build the supplied `images/Dockerfile.polyglot` on
an existing Docker host. Its Python, Node, Go and Rust sources use registry digests;
build-essential packages resolve at build time. Archive the build log and inspect
output for your exact environment. This optional image is roughly 1.5 GB.

```sh
docker build -f images/Dockerfile.polyglot -t sky-toolchains:beta2 .
docker image inspect sky-toolchains:beta2 --format '{{.Id}}'
```

Use that immutable `sha256:...` ID below. On a TRUSTED project, explicitly prepare
network dependencies before running the agent:

```sh
python3 -I -B prepare_image.py --project /absolute/repository --base sha256:BASE_ID --tag sky-project:beta2 --output /absolute/new-build-evidence
# Select the resulting IMAGE ID, not the mutable tag:
python3 -I -B "$HOME/sky-beta-rc3/sky.py" setup --model codex/gpt-6-luna --image sha256:RESULT_ID
```

Setup is immutable per installation; use a NEW installation to change image/model. Dependency preparation supports root package-lock.json (npm ci), Cargo.lock
(cargo fetch --locked), and go.mod (go mod download). Missing npm/Cargo locks need
explicit `--allow-unlocked`; generated locks stay in the image. Historical npm peer
conflicts need explicit `--legacy-peer-deps`. npm lifecycle scripts are disabled.
Workspaces, native npm addons, Python dependencies and other layouts may require a
custom Dockerfile. Include Python 3 at `/usr/local/bin/python3`, build tools and all
dependencies. Images with declared volumes are rejected. No dependency download
or toolchain fallback occurs during agent checks. Preparation can contact package
registries and retains selected project source in a LOCAL image/context: review it
for secrets, do not publish it. Root manifests are not a universal workspace resolver.

## Work on a repository

```sh
python3 -I -B "$HOME/sky-beta-rc3/sky.py" run --project /absolute/repository --task "Fix the routing regression; preserve existing behavior" --write middleware/router.go --check "go test ./..." --apply
# Other sealed checks: cargo test --offline; npm test; node --test; tsc --noEmit;
# python3 -B -m unittest discover -s tests -v
```

Declare up to 64 writable paths across `--write` and `--create`, and up to 16
checks. Inline tasks can contain up to 1,000 Unicode characters. Every declared check must pass. Use
`--create path/new.ts` for an absent file under an existing directory. Check argv
is parsed without a host shell; use an existing project script for pipelines.
`--check-timeout` is 1–120 seconds per check, default 120. A model receives the task
and inventory, then reads source itself. Source is not preloaded.

Checks run on a disposable `/scratch/check-project` copy so compilers can write
outputs; they cannot alter the attested source. Only explicitly permitted source
changes are candidates for delivery. Build artifacts/caches are not delivered.
The container is nonroot, networkless, read-only rootfs, no host mounts, no extra
capabilities, no new privileges, 2 CPUs, 2 GiB RAM, 128 processes. `/scratch` is a
1 GiB executable tmpfs for compiled tests; `/work` is the attested source snapshot.
Go and Cargo compilation concurrency is capped at two. These are per-check limits,
not a claim that arbitrary build systems fit. Existing Docker access itself is
outside this sandbox.

Captured check logs are retained as `CHECK-OUTPUT.txt` with a SHA256 receipt. Long logs are presented to the model as an explicitly labelled excerpt. A real capture limit, timeout, nonzero exit, scope violation or cleanup failure still fails the check.

## Boundaries and evidence

Use `sky watch [RUN_ID]` to view structured events for a run. Add `--follow` to watch new events while it runs. Events include model requests, token counts when reported, tools, checks, and the final status.

For a new ChatGPT-plan installation, `sky setup --chatgpt --model-turn-seconds 300` sets the provider's per-turn streaming budget. The allowed range is 30–900 seconds, subject to the overall run deadline.

For a task in a large repository, pass `--scoped --write README.md` to `run`
or `agent-init`. Repeat `--read path/to/file` for additional exact input files.
Existing writable files, pinned `agent-init --check-input` files and a CLI
`--task-file` are included automatically. Checks run on the same input set,
so include their dependency files explicitly. In scoped mode the MCP policy pins
the file list and validates it with the native core before allocating a job.
Without `--scoped`, Sky selects files from the repository as usual.
Use `--include-build-file build/spec.txt` in `run` or `agent-init` to include one exact read-only
file from a normally excluded build directory. In a scoped CLI or MCP task you can also name it
in the explicit read list. The same exclusions and snapshot limits still apply.

Use `--exclude-media` in `run` or `agent-init` to omit common image, audio and video files by extension. The same selection applies during delegation and apply. Use `--scoped` with explicit paths when your checks need those assets. Both modes keep the existing snapshot limits.
Read-only inputs can include `.editorconfig` and exact Next.js route directories
such as `app/[lang]/page.tsx`. Quote bracket paths when passing them in a shell.

Up to 2048 selected files, 4 MiB/file, 32 MiB total, 256 writable/created paths;
32 model requests, 96 tool calls, 600 seconds, 192,000 UTF-8 context bytes,
12,000 maximum output tokens per request, high reasoning. Large repositories must
use a scoped input set or an ordinary subtree. Symlinks, submodules, LFS payloads,
new directory trees and platform-specific Windows build commands are not supported.
Executable source bits are normalized; invoke scripts through their interpreter.

.git, caches, build outputs, credentials directories, .env variants and private key
extensions are filtered. Known public dot-configs such as .github, .cargo,
.gitignore, .editorconfig and .eslintrc.json are included. This is a convenience
filter, NOT a secret detector. Review your copy before sending selected contents
to your model provider. Unknown hidden files remain excluded.

Without `--apply`, original files remain unchanged. Apply requires all checks,
explicit final `code_verify`, exact file scope and source hashes. Existing originals
are backed up in `runs/*/originals`. An apply failure triggers rollback of files
already published and records the outcome in `RESULT.json` and `APPLY-STATUS.json`.
A process kill, power loss or concurrent edits can require manual recovery.
Use `APPLY-PLAN.json` and the backups to verify source state in that case.

When a run ends, `RESULT.json` records `status: CANCELLED` for cooperative
cancellation, `status: TIMEOUT` with `error: DEADLINE_EXCEEDED` for a worker
deadline, or `status: TIMEOUT` with `error: CHECK_TIMEOUT` and
`timed_out_checks` if the latest attempt at an acceptance check timed out.
An unfinished submission without a more specific error records
`status: INCOMPLETE_SUBMISSION`. These outcomes retain available usage and
evidence and return a nonzero exit code. MCP reports timeout with
`state: FAILED` and includes the status and error from the run.

Each run keeps its selection hashes, sealed checks, native response, candidate,
check receipts, RESULT.json and logs. Keep these private. HTTP 200 is not success;
missing upstream usage is unknown, never zero or a monetary price. `doctor` tests
an actual container lifecycle and reports whether the installation volume
meets the launch space requirement in `run_disk_ready`. Only `doctor --check-model`
also attempts a model call.
Updates use a NEW directory.
Removal: `python3 -I -B /path/sky.py uninstall --yes --purge` after saving evidence;
only the owned installation is removed, not your project or Docker images.

See [the historical beta.2 acceptance record](https://github.com/teo-nex/Sky/blob/v0.1.0-beta.2/docs/CLOSED-BETA.md) for the versions, upstream
repositories and failures covered by that release. This operator-assisted, unsigned closed beta is not a
universal repository certification, fresh-OS install test or token-saving benchmark.

## Agent First / headless MCP integration

[Agent First / headless MCP integration](AGENT-FIRST.en.md)
