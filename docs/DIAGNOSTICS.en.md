# Sky diagnostic export

[`sky-diagnostics.py`](../beta/sky-diagnostics.py) is an optional, standalone companion for **0.1.0-beta.2-agent.1** on macOS, Linux and Windows. It needs Python 3.11+, already required by Sky, and no additional packages.

It manually creates a small ZIP from existing Sky results. It does not launch Sky, Docker/Podman, model probes or background processes, and uploads nothing. The participant reviews the report and sends the ZIP manually.

## Download and run

Open the [exporter file](../beta/sky-diagnostics.py), click **Download raw file**, and save it as `sky-diagnostics.py`. Only that one file is needed. Keep it beside the Sky installation folder; it does not need to be added to the package.

After the affected task finishes or stops, open a terminal in the exporter's folder. Set `--sky-dir` to the installed Sky directory containing `sky.py` and `runs/`.

macOS and Linux:

```sh
python3 -I -B sky-diagnostics.py --sky-dir "/path/to/sky"
```

Windows, PowerShell:

```powershell
python -I -B .\sky-diagnostics.py --sky-dir "C:\path\to\sky"
```

The command prints the path to a new `sky-diagnostics-<date>-<id>.zip` **beside the Sky folder**. Extract it, review `REPORT.txt` and `report.json`, then send the ZIP manually. Separately describe the failed action and the expected behavior.

Preview without writing any files:

```sh
python3 -I -B sky-diagnostics.py --sky-dir "/path/to/sky" --preview
```

Use `python` instead of `python3` on Windows. Optional arguments: `--limit 100` (1–500, default 50) and `--output "/path/outside/sky/report.zip"`. Existing files are never overwritten. Output inside the Sky installation is rejected.

If you put the exporter directly beside `sky.py`, `--sky-dir` is optional. **Move this extra file outside the installation before running `sky.py uninstall`**: the original uninstaller rejects unexpected files. The exporter does not repair or remove anything in the package.

## Included data

| Data | Content |
| --- | --- |
| Environment | macOS/Linux/Windows, Python version and bitness |
| Runs and doctor | Status, duration when present, fixed result flags, recognized Sky version label |
| MCP jobs | State, exit code, retry count, allowed nested result fields |
| Errors | A fixed allowlisted code such as `MODEL_PROVIDER_ERROR` or `PROTOCOL_ERROR`; otherwise `UNCLASSIFIED_ERROR` |
| Missing evidence | Absent, changing, malformed, oversized or unreadable result files |
| Coverage | Scan counts, selection limits and truncation indicators |

The reader only opens `runs/run-<id>/RESULT.json`, `runs/doctor-<id>/RESULT.json`, and `runs/agent-<id>/job-<id>/FINAL.json`. Checking that `sky.py`/`MANIFEST.json` exists does not read its contents. Inputs are not modified. Directory names, task identifiers and absolute paths are replaced by ordinal record numbers.

**Not read or copied:** keys, environment variables, configuration, model requests/responses, task text, project code, candidates, `REQUEST.json`, `stdout.json`, `stderr.log`, or arbitrary project files. Free-form error text is excluded. This deliberately limits diagnostic detail without exporting raw traces.

## Limits

- This is an export of existing results, not a new internal logger. An error recorded only in stderr, or occurring before a result was saved, has no detailed message in this report.
- `INCOMPLETE` means that a result file was absent. It does not establish a crash or a live process.
- MCP jobs and ordinary runs can describe the same work. Counts stay separate; they are not summed into unique tasks or total execution time.
- Request and token usage is not collected and remains `null`, never zero. Sky reports the states and flags; the exporter does not independently grade quality.
- Scanning is capped at 5,000 directory entries and 256 KiB per JSON. Up to 50 records are selected by directory modification time; truncation is disclosed. Files written during export can yield a partial snapshot: export after the task.
- Symlinks, Windows reparse points/junctions, hard links and non-regular files are skipped. ZIP permissions are `0600` on POSIX; Windows inherits the destination folder's ACLs.

## Version and research boundary

Exporter version: **1.0.0**, independently versioned. It is not loaded by Sky and changes no native core, prompts, budgets, model handling or published archives. Research stays tied to the [original measured archives and SHA-256 values](../research/beta2-mirrored-20261104/release-assets.json). The study did not benchmark this exporter. Run it after measured work in future evaluations.

Native acceptance used identical source on **macOS / Python 3.14.6**, **Linux / Python 3.12.3**, and **Windows / Python 3.13.7**. Tests cover ZIP export, Unicode/spaced paths, input preservation, secret canaries, malformed/partial JSON, changes during reading, no overwrite, POSIX FIFOs and Windows junctions. OS-specific checks skip on other platforms. Python 3.11 syntax compatibility was checked; a separate Python 3.11 runtime run was not performed.

[Machine-readable acceptance and SHA-256](DIAGNOSTICS-ACCEPTANCE.json). Test source: [`test_diagnostics.py`](../beta/test_diagnostics.py), using synthetic fixtures and no model requests. Run from a scratch directory where test files may be created:

```sh
python3 -I -B /path/to/test_diagnostics.py
```
