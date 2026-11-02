# Sky 0.1.0-beta.1 — closed beta

A unified Windows/Linux CLI for bounded Python project tasks. Native Rust core,
standard-library Python launcher, networkless Linux containers for checks.
The Windows agent is native PE; its executor is Linux OCI via Docker Desktop.

## Requirements

- Windows x86_64 with Python 3.11+ and Docker Desktop running Linux containers,
  or Linux x86_64 with Python 3.11+ and access to the existing Docker socket.
- A local OpenAI-compatible gateway at `http://127.0.0.1:PORT/v1`, with a model
  supporting streamed tool calls. Acceptance covers `codex/gpt-6-luna` and
  `commandcode/deepseek/deepseek-v4.1-flash` through OmniRoute.
- 5 GiB free disk space. Internet access for the gateway and, initially, the
  pinned Python container image. Rust is not needed to install binary packages.
- A trusted project copy without credentials. Tests run without network or package
  installation; include dependencies in the pinned image only in a future release.

## Install

Download the platform archive and SHA256SUMS from the private GitHub prerelease.
Verify the archive SHA-256 against SHA256SUMS before extraction. Linux:

```sh
sha256sum -c SHA256SUMS --ignore-missing
# Extract the Linux tar.gz; cd into its extracted directory.
python3 -I -B install.py --prefix "$HOME/sky-beta"
python3 -I -B "$HOME/sky-beta/sky.py" setup --model codex/gpt-6-luna --pull-image
python3 -I -B "$HOME/sky-beta/sky.py" doctor
```

Windows PowerShell (compare the printed checksum with SHA256SUMS):

```powershell
Get-FileHash .\sky-0.1.0-beta.1-windows-x86_64.zip -Algorithm SHA256
# Expand the zip; cd into its extracted directory.
python -I -B install.py --prefix "$HOME\sky-beta"
python -I -B "$HOME\sky-beta\sky.py" setup --model codex/gpt-6-luna --pull-image
python -I -B "$HOME\sky-beta\sky.py" doctor
```

The destination must be NEW and its parent must exist. No admin elevation,
PATH, SSH, firewall, gateway, Docker daemon or global configuration changes.
The image is pinned by digest. `--pull-image` explicitly authorizes its download.
`doctor` checks the package and actual container lifecycle; it makes zero model calls.
A missing gateway key in doctor is expected until you set the environment below.

## First real task

Copy `example/` from the package to a separate writable project directory.
Its starter intentionally fails the included 15 tests. Read its README.
Provide your gateway key in `SKY_API_KEY` in the current shell, using your
existing secret manager. Sky saves the variable name, never its value.
Do not paste credentials into task text or project files.

```sh
python3 -I -B "$HOME/sky-beta/sky.py" run --project /absolute/path/to/ledger-demo --task "Implement the requirements in README.md" --write ledger/aggregate.py --write ledger/cli.py --check "python3 -B -m unittest discover -s tests -v" --apply
```

Windows: use `python` and Windows paths with the same arguments. Without `--apply`,
Sky retains a checked candidate and leaves the original project unchanged.
With `--apply`, only the explicitly writable existing files are replaced after
checks and a source drift check; original copies remain in the run's `originals/`.
A multi-file apply is not a filesystem transaction: interruption may leave a partial
apply. Keep your project in version control and inspect the diff.

`--write` can be repeated. Only existing files can be written in this beta.
The model receives the task and a file inventory, then reads files itself.
There is no source preload. Dotfiles, .git, secrets/, private/, credentials/,
reference/, node_modules/, target/ and __pycache__/ are excluded. This is a
convenience filter, NOT a secret detector: inspect the selected project first.
Selected source content is sent to your configured model provider.

Limits: 128 files, 2 MiB/file, 4 MiB total; 32 model requests, 96 tool calls,
600-second worker budget, 192,000 UTF-8 context bytes, 12,000 maximum output
per request, high reasoning. Failures are retained; no automatic quality retry
or provider fallback. Check commands must start with python/python3 and execute
inside a nonroot, networkless, read-only-rootfs, capability-dropped Linux container.
This does not sandbox the operator's own gateway, Python installation or Docker access.

## Evidence and errors

Each run retains contract, operator policy, source snapshot, native response,
check receipts, candidate, originals (if applied), RESULT.json and stderr.log
under the installation's runs/. These can contain project code and model output.
Keep them private. A result is successful only after explicit code_verify completion
and successful checks; HTTP 200 or a plausible source file alone is insufficient.
Interrupt with Ctrl+C; partial evidence stays. A deadline may leave upstream usage
unknown. Never interpret missing usage as zero or as a financial price.

For private bug reports include OS, Python/Docker versions, package checksum,
RESULT.json and a redacted stderr.log. Do not attach environment dumps, keys,
private project files or raw model traces without reviewing them.

## Remove / update

Save any evidence first. Updates install in a NEW versioned directory; no in-place
runtime update. Remove only this installation:

```sh
python3 -I -B /path/to/sky-beta/sky.py uninstall --yes --purge
```

Omit --purge to refuse removal while run artifacts exist. Your external project,
Docker image, Python and gateway remain. Docker images are never removed automatically.

## Scope of acceptance

This is an operator-assisted closed beta for small Python projects, not a signed,
self-contained installer or an arbitrary-repository product. Windows packages are
unsigned. Existing Docker/Python/gateway prerequisites must be configured by the
operator. Do not disable platform security controls to launch a package.
Acceptance is from new install/project directories on two already configured hosts,
not a fresh OS, broad compatibility certification or a token-saving benchmark.
Historical studies describe their own pinned versions; their percentages are not
new beta results. Source is in the private repository at the release tag under
crates/sky and beta/. The runtime uses no third-party Python packages.
