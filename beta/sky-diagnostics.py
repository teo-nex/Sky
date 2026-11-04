#!/usr/bin/env python3
"""Manual, offline diagnostic export for Sky beta.2. Python 3.11+, stdlib only.

Reads a bounded set of RESULT.json / FINAL.json files. Never imports Sky, runs
commands, reads credentials/configuration/raw traces, or sends network requests.
This is an optional companion, not part of the measured Sky runtime.
"""
import argparse
from collections import Counter
from contextlib import contextmanager
from datetime import datetime, timezone
import json
import math
import os
from pathlib import Path
import re
import stat
import struct
import sys
import uuid
import zipfile

EXPORTER_VERSION = "1.0.0"
SKY_VERSION = "0.1.0-beta.2-agent.1"
MAX_JSON_BYTES = 262144
MAX_SCAN_ENTRIES = 5000
DIRECT = re.compile(r"(run|doctor)-[0-9a-f]{32}\Z")
AGENT = re.compile(r"agent-[0-9a-f]{24}\Z")
JOB = re.compile(r"job-[0-9a-f]{32}\Z")
STATES = frozenset(("SUCCEEDED", "FAILED", "CANCELLED"))
ERROR_CODES = frozenset((
    "MODEL_PROVIDER_ERROR", "PROTOCOL_ERROR", "TIMEOUT", "CANCELLED",
    "CONTEXT_BUDGET_EXCEEDED", "TOOL_BUDGET_EXCEEDED", "SCOPE_VIOLATION",
    "VALIDATION_ERROR", "CHECK_FAILED", "INTERNAL_ERROR",
    "TimeoutError", "TimeoutExpired", "PermissionError", "FileNotFoundError",
    "ValueError", "RuntimeError", "OSError", "JSONDecodeError",
    "authentication_error", "invalid_api_key", "rate_limit_error",
    "server_error", "context_length_exceeded",
))
BOOL_FIELDS = ("ok", "submitted", "applied", "source_changed_without_apply",
               "container_cleanup_verified")


class DiagnosticError(Exception):
    """Only fixed, non-sensitive reason codes may leave the reader."""


def linked(st):
    return stat.S_ISLNK(st.st_mode) or bool(
        getattr(st, "st_file_attributes", 0)
        & getattr(stat, "FILE_ATTRIBUTE_REPARSE_POINT", 0x400))


def identity(st):
    return st.st_dev, st.st_ino


def snapshot(st):
    return (identity(st), st.st_size, st.st_mtime_ns, st.st_ctime_ns,
            st.st_mode, st.st_nlink, getattr(st, "st_file_attributes", 0))


def directory(st):
    return stat.S_ISDIR(st.st_mode) and not linked(st)


def regular(st):
    return stat.S_ISREG(st.st_mode) and not linked(st) and st.st_nlink == 1


class Reader:
    def __init__(self, root):
        # The explicitly chosen root may have normal OS aliases (e.g. /var on
        # macOS). All paths below this canonical root reject links/reparse points.
        self.root = Path(root).resolve(strict=True)
        self.root_id = identity(self.root.lstat())
        if not directory(self.root.lstat()):
            raise DiagnosticError("INVALID_SKY_DIRECTORY")
        if not any(self.is_file((name,)) for name in ("sky.py", "MANIFEST.json")):
            raise DiagnosticError("NOT_SKY_DIRECTORY")

    def check_dirs(self, parts):
        current = self.root
        st = current.lstat()
        if not directory(st) or identity(st) != self.root_id:
            raise DiagnosticError("DIRECTORY_CHANGED")
        found = [(current, identity(st))]
        for name in parts:
            if name in ("", ".", "..") or "/" in name or "\\" in name:
                raise DiagnosticError("INVALID_PATH")
            current = current / name
            st = current.lstat()
            if not directory(st):
                raise DiagnosticError("LINK_OR_NON_DIRECTORY")
            found.append((current, identity(st)))
        return found

    @contextmanager
    def parent(self, parts):
        before = self.check_dirs(parts)
        fd = None
        try:
            if os.name == "posix":
                # Pin each directory by descriptor, so rename/link races cannot
                # redirect the actual open outside the selected installation.
                flags = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW
                fd = os.open(self.root, flags)
                if identity(os.fstat(fd)) != self.root_id:
                    raise DiagnosticError("DIRECTORY_CHANGED")
                for name in parts:
                    child = os.open(name, flags, dir_fd=fd)
                    os.close(fd)
                    fd = child
            yield fd
            for path, ident in before:
                st = path.lstat()
                if not directory(st) or identity(st) != ident:
                    raise DiagnosticError("DIRECTORY_CHANGED")
        finally:
            if fd is not None:
                os.close(fd)

    def is_file(self, parts):
        try:
            self.check_dirs(parts[:-1])
            return regular(self.root.joinpath(*parts).lstat())
        except (OSError, DiagnosticError):
            return False

    def read_json(self, parts):
        try:
            with self.parent(parts[:-1]) as parent_fd:
                path = self.root.joinpath(*parts)
                before = path.lstat()
                if not regular(before):
                    raise DiagnosticError("LINK_OR_NON_REGULAR_FILE")
                if before.st_size > MAX_JSON_BYTES:
                    raise DiagnosticError("JSON_TOO_LARGE")
                flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0)
                flags |= getattr(os, "O_NONBLOCK", 0) | getattr(os, "O_BINARY", 0)
                fd = (os.open(parts[-1], flags, dir_fd=parent_fd)
                      if parent_fd is not None else os.open(path, flags))
                with os.fdopen(fd, "rb") as stream:
                    opened = os.fstat(stream.fileno())
                    # On Windows CPython can report creation time for lstat's
                    # ctime and change time for fstat's ctime. Compare identity,
                    # size and mtime across APIs; retain full before/after
                    # snapshots separately for each API, without a tolerance.
                    if not regular(opened) or snapshot(before)[:3] != snapshot(opened)[:3]:
                        raise DiagnosticError("FILE_CHANGED")
                    raw = stream.read(MAX_JSON_BYTES + 1)
                    if len(raw) > MAX_JSON_BYTES:
                        raise DiagnosticError("JSON_TOO_LARGE")
                    after = os.fstat(stream.fileno())
                end = path.lstat()
                if (not regular(after) or not regular(end)
                        or snapshot(opened) != snapshot(after)
                        or snapshot(before) != snapshot(end)
                        or snapshot(after)[:3] != snapshot(end)[:3]):
                    raise DiagnosticError("FILE_CHANGED")
            value = json.loads(raw.decode("utf-8"), object_pairs_hook=unique_keys,
                               parse_constant=reject_constant)
            if type(value) is not dict:
                raise DiagnosticError("INVALID_JSON_OBJECT")
            return value, None
        except FileNotFoundError:
            return None, "MISSING_RESULT"
        except DiagnosticError as exc:
            return None, str(exc)
        except (UnicodeError, ValueError, RecursionError):
            return None, "INVALID_JSON"
        except OSError:
            return None, "UNREADABLE_RESULT"

    def candidates(self):
        found, issues = [], Counter()
        scanned = 0
        truncated = False

        def entries(parts):
            nonlocal scanned, truncated
            try:
                with self.parent(parts) as parent_fd:
                    with os.scandir(parent_fd if parent_fd is not None else self.root.joinpath(*parts)) as it:
                        for entry in it:
                            if scanned >= MAX_SCAN_ENTRIES:
                                truncated = True
                                return
                            scanned += 1
                            yield entry.name
            except FileNotFoundError:
                return
            except (OSError, DiagnosticError):
                issues["UNREADABLE_OR_LINKED_DIRECTORY"] += 1

        def add(parts, kind):
            try:
                self.check_dirs(parts)
                st = self.root.joinpath(*parts).lstat()
                found.append((st.st_mtime_ns, parts, kind))
            except (OSError, DiagnosticError):
                issues["UNREADABLE_OR_LINKED_DIRECTORY"] += 1

        for name in entries(("runs",)):
            match = DIRECT.fullmatch(name)
            if match:
                add(("runs", name), match.group(1))
            elif AGENT.fullmatch(name):
                for job in entries(("runs", name)):
                    if JOB.fullmatch(job):
                        add(("runs", name, job), "mcp_job")
        # Path names are only tie-breakers and never leave this process.
        found.sort(reverse=True)
        return found, issues, scanned, truncated


def unique_keys(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError("duplicate key")
        result[key] = value
    return result


def reject_constant(_value):
    raise ValueError("non-finite JSON")


def number(value):
    if type(value) not in (int, float) or not 0 <= value <= 31536000:
        return None
    return round(value, 3) if math.isfinite(value) else None


def error_code(value):
    if value is None:
        return None
    if type(value) is str and value in ERROR_CODES:
        return value
    if type(value) is dict:
        for key in ("code", "type", "kind"):
            item = value.get(key)
            if type(item) is str and item in ERROR_CODES:
                return item
    return "UNCLASSIFIED_ERROR"


def project_record(reader, parts, kind, ordinal):
    data, issue = reader.read_json(parts + (("FINAL.json" if kind == "mcp_job" else "RESULT.json"),))
    row = {"record": ordinal, "kind": kind, "read_issue": issue}
    if data is None:
        row["state"] = "INCOMPLETE" if issue == "MISSING_RESULT" else "UNAVAILABLE"
        return row
    result = data.get("result") if kind == "mcp_job" else data
    result = result if type(result) is dict else {}
    row["state"] = (data.get("state") if type(data.get("state")) is str and data["state"] in STATES
                    else "UNRECOGNIZED") if kind == "mcp_job" else (
                        "SUCCEEDED" if result.get("ok") is True else
                        "FAILED" if result.get("ok") is False else "UNRECOGNIZED")
    row["sky_version"] = SKY_VERSION if result.get("version") == SKY_VERSION else None
    row["seconds"] = number(result.get("seconds"))
    row["flags"] = {key: result[key] for key in BOOL_FIELDS if type(result.get(key)) is bool}
    row["error_code"] = error_code(data.get("error") if data.get("error") is not None else result.get("error"))
    if kind == "mcp_job":
        code = data.get("exit_code")
        row["exit_code"] = code if type(code) is int and -2147483648 <= code <= 4294967295 else None
        retries = data.get("retries")
        row["retries"] = retries if type(retries) is int and 0 <= retries <= 1000 else None
    return row


def build_report(root, limit=50):
    if type(limit) is not int or not 1 <= limit <= 500:
        raise DiagnosticError("INVALID_LIMIT")
    reader = Reader(root)
    candidates, issues, scanned, scan_truncated = reader.candidates()
    rows = [project_record(reader, parts, kind, n + 1)
            for n, (_stamp, parts, kind) in enumerate(candidates[:limit])]
    counts = {}
    for kind in ("run", "doctor", "mcp_job"):
        selected = [row for row in rows if row["kind"] == kind]
        counts[kind] = {"records": len(selected),
                        "states": dict(sorted(Counter(row["state"] for row in selected).items()))}
    report = {
        "schema_version": 1,
        "exporter_version": EXPORTER_VERSION,
        "environment": {"os": {"darwin": "macOS", "win32": "Windows", "linux": "Linux"}.get(sys.platform, "other"),
                        "python": ".".join(map(str, sys.version_info[:3])),
                        "python_bits": struct.calcsize("P") * 8},
        "selection": {"limit": limit, "scanned_entries": scanned,
                      "recognized_in_scan": len(candidates), "exported": len(rows),
                      "scan_truncated": scan_truncated,
                      "selection_truncated": len(candidates) > limit,
                      "directory_issues": dict(sorted(issues.items()))},
        "counts_by_kind": counts,
        "usage": {"requests": None, "tokens": None, "reason": "NOT_COLLECTED"},
        "records": rows,
        "notes": [
            "Manual offline snapshot; no upload and no health/model probes.",
            "Only projected RESULT.json / FINAL.json fields; no raw logs, task text, code, configuration, paths or identifiers.",
            "Counts describe records, not unique executions: MCP jobs and runs can describe the same work.",
            "INCOMPLETE means the result file was absent; it does not establish a crash or a currently running process.",
            "States and flags are reported by Sky, not independently graded by this exporter.",
            "Missing usage is unknown, not zero. Errors occurring only in raw logs are not classified.",
            "Selection uses directory modification time; scanning is bounded and may omit records.",
        ],
    }
    return report


def readable(report):
    lines = ["Sky diagnostic export " + EXPORTER_VERSION,
             "OS: " + report["environment"]["os"],
             "Python: " + report["environment"]["python"], ""]
    for kind, counts in report["counts_by_kind"].items():
        lines.append(kind + ": " + json.dumps(counts, sort_keys=True))
    lines += ["", "Records (anonymous ordinal IDs):"]
    lines.append("Selection: " + json.dumps(report["selection"], sort_keys=True))
    lines += [json.dumps(row, sort_keys=True, ensure_ascii=True) for row in report["records"]]
    lines += ["", "Limits:"] + report["notes"]
    lines += ["", "Review report.json and REPORT.txt before sending this ZIP manually."]
    return "\n".join(lines) + "\n"


def write_zip(report, output, root):
    path = Path(output).absolute()
    parent = path.parent.resolve(strict=True)
    root = Path(root).resolve(strict=True)
    path = parent / path.name
    if path == root or root in path.parents:
        raise DiagnosticError("OUTPUT_MUST_BE_OUTSIDE_SKY_DIRECTORY")
    flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_BINARY", 0)
    # O_EXCL also rejects an existing symlink. Zip members have fixed names;
    # neither raw input filenames nor directory metadata are copied.
    fd = os.open(path, flags, 0o600)
    with os.fdopen(fd, "wb") as stream:
        with zipfile.ZipFile(stream, "w", compression=zipfile.ZIP_DEFLATED) as archive:
            archive.writestr("report.json", json.dumps(report, indent=2, sort_keys=True, ensure_ascii=True) + "\n")
            archive.writestr("REPORT.txt", readable(report))
    return path


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--sky-dir", type=Path, default=Path(__file__).resolve().parent,
                        help="Sky installation directory containing sky.py and runs/")
    parser.add_argument("--preview", action="store_true", help="print sanitized JSON; create no files")
    parser.add_argument("--output", type=Path, help="new ZIP path outside the Sky directory; never overwritten")
    parser.add_argument("--limit", type=int, default=50, help="latest recognized records, 1..500 (default: 50)")
    parser.add_argument("--version", action="version", version=EXPORTER_VERSION)
    args = parser.parse_args(argv)
    if sys.version_info < (3, 11):
        parser.error("Python 3.11 or newer is required")
    if args.preview and args.output is not None:
        parser.error("--preview and --output cannot be combined")
    try:
        report = build_report(args.sky_dir, args.limit)
        if args.preview:
            print(json.dumps(report, indent=2, sort_keys=True, ensure_ascii=True))
            return 0
        root = args.sky_dir.resolve(strict=True)
        target = args.output or root.parent / (
            "sky-diagnostics-" + datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%SZ")
            + "-" + uuid.uuid4().hex[:8] + ".zip")
        path = write_zip(report, target, root)
        print("Created: " + str(path))
        print("Review report.json and REPORT.txt before sending the ZIP manually. Nothing was uploaded.")
        return 0
    except DiagnosticError as exc:
        print("Diagnostic export failed: " + str(exc), file=sys.stderr)
    except FileExistsError:
        print("Diagnostic export failed: OUTPUT_ALREADY_EXISTS", file=sys.stderr)
    except (OSError, ValueError):
        print("Diagnostic export failed: FILESYSTEM_ERROR", file=sys.stderr)
    return 2


if __name__ == "__main__":
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(errors="backslashreplace")
    raise SystemExit(main())
