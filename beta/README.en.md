# Sky 0.1.0-beta.3-rc.2+study.2 — installation and first task

Choose the archive for macOS Apple Silicon, Windows x86-64, or Linux x86-64.
Study 2 pins selected research input files to their exact study hashes. For
the closed beta, see [RC3 + Audit 1 downloads and instructions](https://github.com/teo-nex/Sky/releases/tag/v0.1.0-beta.3-rc.3%2Baudit.1). [Study 2 archives and checksums](https://github.com/teo-nex/Sky/releases/tag/v0.1.0-beta.3-rc.2%2Bstudy.2).

Configure a new installation for `codex/gpt-6.1-terra` and put the full
specification in a read-only project file such as `TASK.md` (up to 16,000
UTF-8 bytes).

```sh
python3 -I -B /path/to/sky.py run --project /path/to/repo \
  --task-file TASK.md --write src/module.py --check "python3 -B tests.py"
```

The worker reads the task, edits the declared files and runs the sealed checks.
`RESULT.json` records the status, candidate location and task SHA-256. `DONE`
requires successful checks and a candidate within the declared file scope.
Review the candidate and check results before applying changes.

A native Windows/Linux/macOS Rust agent with a standard-library Python launcher.
Repository checks can use Go, Rust/Cargo, JavaScript/Node/npm, TypeScript or Python
when their toolchains and dependencies are in the selected Linux OCI image.
On Windows the agent is native PE; checks use Linux containers through Docker
Desktop. This is not native Windows process isolation.


## macOS Apple Silicon

Use the `macos-arm64` archive. The Rust core runs natively on macOS; checks run
inside an existing Linux arm64 Podman machine. Start your existing machine before
`setup`; Sky does not create, resize, start or reconfigure VMs. The Unix socket is
recorded in the private installation. No SSH keys or registry credentials are
forwarded to workers. If Podman is installed, exactly one machine must be running.
The Docker Desktop transport is implemented but has not been accepted on this Mac.
Intel Mac is not tested and no Intel asset is offered. The executable is ad-hoc
signed, not Developer ID signed or notarized.

The dependency-free example uses the pinned default Python image. For other
languages select an existing arm64 toolchain image or build
`images/Dockerfile.polyglot.macos` with Podman. Allow adequate **VM disk space** for
source images and temporary build layers; host SSD space alone is insufficient.
`prepare_image.py` uses the same selected local engine. Toolchain/dependency
preparation is separate from networkless execution. `SOURCE.json` records the package source
revision and runtime hashes.

## Install

Requirements: Windows/Linux x86_64 or macOS Apple Silicon arm64, Python 3.11+,
a working existing Linux OCI engine, 5 GiB free,
and a local OpenAI-compatible streaming gateway. Binary installation needs no Rust.
Verify the platform archive against the private release's SHA256SUMS, extract it:

```sh
python3 -I -B install.py --prefix "$HOME/sky-study2"
# For the dependency-free Python example only:
python3 -I -B "$HOME/sky-study2/sky.py" setup --model codex/gpt-6-luna --pull-image
python3 -I -B "$HOME/sky-study2/sky.py" doctor
```

Windows: use `python` and Windows paths. Installation requires a NEW destination.
No elevation, global PATH, SSH, network, Docker daemon or gateway changes.
Set `SKY_API_KEY` in the current shell through your existing secret manager.
Only its variable name is saved. Never put credentials in a task or repository.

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
python3 -I -B "$HOME/sky-study2/sky.py" setup --model codex/gpt-6-luna --image sha256:RESULT_ID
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
python3 -I -B "$HOME/sky-study2/sky.py" run --project /absolute/repository --task "Fix the routing regression; preserve existing behavior" --write middleware/router.go --check "go test ./..."
# Other sealed checks: cargo test --offline; npm test; node --test; tsc --noEmit;
# python3 -B -m unittest discover -s tests -v
```

Repeat `--write` and `--check` as needed. Every declared check must pass. Use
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

Up to 2048 selected files, 4 MiB/file, 32 MiB total, 256 writable/created paths;
32 model requests, 96 tool calls, 600 seconds, 192,000 UTF-8 context bytes,
12,000 maximum output tokens per request, high reasoning. Large repositories must
be narrowed to a suitable ordinary subtree; symlinks, submodules, LFS payloads,
new directory trees and platform-specific Windows build commands are not supported.
Executable source bits are normalized; invoke scripts through their interpreter.

.git, caches, build outputs, credentials directories, .env variants and private key
extensions are filtered. Known public dot-configs such as .github, .cargo,
.gitignore, .editorconfig and .eslintrc.json are included. This is a convenience
filter, NOT a secret detector. Review your copy before sending selected contents
to your model provider. Unknown hidden files remain excluded.

Without `--apply`, original files remain unchanged. Apply requires all checks,
explicit final `code_verify`, exact file scope and source hashes. Existing originals
are backed up in runs/*/originals; newly created paths are recorded. Multi-file apply
is not transactional: keep version control and inspect the diff. Ctrl+C retains
partial evidence. No automatic quality retries or provider fallback.

Each run keeps its selection hashes, sealed checks, native response, candidate,
check receipts, RESULT.json and logs. Keep these private. HTTP 200 is not success;
missing upstream usage is unknown, never zero or a monetary price. `doctor` tests
an actual container lifecycle with zero model calls. Updates use a NEW directory.
Removal: `python3 -I -B /path/sky.py uninstall --yes --purge` after saving evidence;
only the owned installation is removed, not your project or Docker images.

The release notes describe the Study 2 platform checks and measured tasks.
[Study 2 release notes](https://github.com/teo-nex/Sky/releases/tag/v0.1.0-beta.3-rc.2%2Bstudy.2).

## Agent First / headless MCP integration

[Agent First / headless MCP integration](AGENT-FIRST.en.md)
