"""Offline exporter acceptance; run with python -I -B test_diagnostics.py.

Temporary fixtures stay under the current working directory. No Sky runtime,
container engine, gateway, provider, real configuration or user log is used.
"""
from contextlib import contextmanager, redirect_stdout, redirect_stderr
import hashlib
import importlib.util
import io
import json
import os
from pathlib import Path
import stat
import subprocess
import sys
import tempfile
import unittest
from unittest import mock
import zipfile

SCRIPT = Path(__file__).resolve().with_name("sky-diagnostics.py")
spec = importlib.util.spec_from_file_location("sky_diagnostics", SCRIPT)
d = importlib.util.module_from_spec(spec)
spec.loader.exec_module(d)
CANARY = "PRIVATE_TOKEN_CODE_TASK_HOST_USER_DO_NOT_EXPORT"


class DiagnosticsTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="diagnostics-test-", dir=Path.cwd())
        self.base = Path(self.temp.name)
        self.root = self.base / "Sky проба with spaces"
        self.root.mkdir()
        (self.root / "sky.py").write_text("# fixture only\n", encoding="utf-8")
        self.runs = self.root / "runs"
        self.runs.mkdir()
        self.n = 0

    def tearDown(self):
        self.temp.cleanup()

    def record(self, value=None, kind="run"):
        self.n += 1
        if kind == "mcp_job":
            path = self.runs / ("agent-" + "a" * 24) / ("job-" + f"{self.n:032x}")
        else:
            path = self.runs / (kind + "-" + f"{self.n:032x}")
        path.mkdir(parents=True)
        target = path / ("FINAL.json" if kind == "mcp_job" else "RESULT.json")
        if value is not None:
            target.write_text(json.dumps(value), encoding="utf-8")
        return path, target

    def native(self, **extra):
        return dict(ok=True, version=d.SKY_VERSION, seconds=1.23456,
                    submitted=True, applied=False, error=None, **extra)

    def test_native_doctor_and_mcp_projection(self):
        self.record(self.native())
        self.record({"ok": True, "version": d.SKY_VERSION,
                     "container_cleanup_verified": True, "model_calls": 0}, "doctor")
        self.record({"state": "FAILED", "exit_code": 1, "retries": 0,
                     "result": {"ok": False, "seconds": 2,
                                "error": "MODEL_PROVIDER_ERROR"}}, "mcp_job")
        report = d.build_report(self.root)
        self.assertEqual(report["selection"]["exported"], 3)
        self.assertEqual(report["counts_by_kind"]["mcp_job"]["states"], {"FAILED": 1})
        row = next(r for r in report["records"] if r["kind"] == "run")
        self.assertEqual(row["seconds"], 1.235)
        self.assertIsNone(report["usage"]["tokens"])
        self.assertIsNone(report["usage"]["requests"])

    def test_secret_canaries_excluded_from_both_zip_members(self):
        path, _ = self.record({"ok": False, "version": CANARY,
                              "seconds": 3, "candidate": CANARY, "model": CANARY,
                              "error": {"code": "PROTOCOL_ERROR", "message": CANARY},
                              "task": CANARY, "request_id": CANARY})
        for name in ("stderr.log", "stdout.json", "REQUEST.json", "config.json", ".env"):
            (path / name).write_text(CANARY, encoding="utf-8")
        (self.root / "credentials.json").write_text(CANARY, encoding="utf-8")
        report = d.build_report(self.root)
        output = self.base / "report.zip"
        d.write_zip(report, output, self.root)
        with zipfile.ZipFile(output) as z:
            self.assertEqual(set(z.namelist()), {"report.json", "REPORT.txt"})
            content = b"".join(z.read(name) for name in z.namelist()).decode()
        for private in (CANARY, str(self.root), path.name, "credentials.json"):
            self.assertNotIn(private, content)
        self.assertIn("PROTOCOL_ERROR", content)

    def test_reader_only_opens_result_and_final(self):
        self.record(self.native())
        self.record({"state": "CANCELLED", "error": CANARY}, "mcp_job")
        original = d.os.open
        opened = []

        def tracked(path, flags, *args, **kwargs):
            # Directory handles on POSIX are permitted; any file read must be
            # one of the two terminal result filenames.
            if not flags & getattr(os, "O_DIRECTORY", 0):
                opened.append(Path(path).name)
            return original(path, flags, *args, **kwargs)

        with mock.patch.object(d.os, "open", side_effect=tracked):
            d.build_report(self.root)
        self.assertEqual(sorted(opened), ["FINAL.json", "RESULT.json"])

    def test_no_network_or_child_process(self):
        self.record(self.native())
        with mock.patch("socket.socket", side_effect=AssertionError("network")), \
             mock.patch("subprocess.Popen", side_effect=AssertionError("process")):
            d.write_zip(d.build_report(self.root), self.base / "offline.zip", self.root)

    def test_missing_is_incomplete_not_running_or_crashed(self):
        self.record()
        row = d.build_report(self.root)["records"][0]
        self.assertEqual(row["state"], "INCOMPLETE")
        self.assertEqual(row["read_issue"], "MISSING_RESULT")

    def test_invalid_json_duplicate_keys_constants_and_encoding(self):
        for payload in (b'{"ok":true,"ok":false}', b'{"seconds":NaN}', b'[]',
                        b'"' + b'\xff' + b'"', b'{', b'[' * 3000):
            with self.subTest(payload=payload[:32]):
                _, target = self.record()
                target.write_bytes(payload)
                data, issue = d.Reader(self.root).read_json(tuple(target.relative_to(self.root).parts))
                self.assertIsNone(data)
                self.assertIn(issue, ("INVALID_JSON", "INVALID_JSON_OBJECT"))

    def test_oversized_input_rejected(self):
        _, target = self.record()
        target.write_bytes(b" " * (d.MAX_JSON_BYTES + 1))
        row = d.build_report(self.root)["records"][0]
        self.assertEqual(row["read_issue"], "JSON_TOO_LARGE")

    def test_untrusted_scalar_types_do_not_escape_or_crash(self):
        for value in (True, -1, float("inf"), float("nan"), 10**400, CANARY, [], {}):
            with self.subTest(value=type(value).__name__):
                self.assertIsNone(d.number(value))
        self.record({"ok": CANARY, "seconds": 10**400, "version": CANARY,
                     "submitted": CANARY, "error": CANARY})
        report = d.build_report(self.root)
        row = report["records"][0]
        self.assertEqual(row["state"], "UNRECOGNIZED")
        self.assertEqual(row["flags"], {})
        self.assertEqual(row["error_code"], "UNCLASSIFIED_ERROR")
        self.assertNotIn(CANARY, json.dumps(report))

    def test_arbitrary_mcp_state_and_code_types_redacted(self):
        self.record({"state": CANARY, "exit_code": True, "retries": CANARY,
                     "result": [CANARY], "error": {"code": [CANARY]}}, "mcp_job")
        row = d.build_report(self.root)["records"][0]
        self.assertEqual(row["state"], "UNRECOGNIZED")
        self.assertIsNone(row["exit_code"])
        self.assertIsNone(row["retries"])
        self.assertNotIn(CANARY, json.dumps(row))

    def test_scan_and_selection_are_bounded_and_disclosed(self):
        for _ in range(6):
            self.record(self.native())
        with mock.patch.object(d, "MAX_SCAN_ENTRIES", 3):
            report = d.build_report(self.root, 1)
        self.assertTrue(report["selection"]["scan_truncated"])
        self.assertTrue(report["selection"]["selection_truncated"])
        self.assertEqual(report["selection"]["scanned_entries"], 3)
        self.assertEqual(report["selection"]["exported"], 1)

    def test_unknown_and_deeper_directories_not_scanned(self):
        path = self.runs / "private-project" / ("run-" + "f" * 32)
        path.mkdir(parents=True)
        (path / "RESULT.json").write_text(json.dumps({"error": CANARY}))
        self.assertEqual(d.build_report(self.root)["records"], [])

    def test_symlinked_result_rejected(self):
        _, target = self.record()
        other = self.base / "outside.json"
        other.write_text(json.dumps(self.native()), encoding="utf-8")
        try:
            target.symlink_to(other)
        except OSError:
            self.skipTest("file symlinks unavailable without OS privilege")
        self.assertEqual(d.build_report(self.root)["records"][0]["read_issue"], "LINK_OR_NON_REGULAR_FILE")

    def test_hardlinked_result_rejected(self):
        _, target = self.record()
        other = self.base / "outside.json"
        other.write_text(json.dumps(self.native()), encoding="utf-8")
        os.link(other, target)
        self.assertEqual(d.build_report(self.root)["records"][0]["read_issue"], "LINK_OR_NON_REGULAR_FILE")

    def test_symlinked_run_directory_rejected(self):
        outside = self.base / "outside"
        outside.mkdir()
        (outside / "RESULT.json").write_text(json.dumps(self.native()), encoding="utf-8")
        try:
            (self.runs / ("run-" + "f" * 32)).symlink_to(outside, target_is_directory=True)
        except OSError:
            self.skipTest("directory symlinks unavailable without OS privilege")
        report = d.build_report(self.root)
        self.assertEqual(report["records"], [])
        self.assertTrue(report["selection"]["directory_issues"])

    @unittest.skipUnless(os.name == "nt", "Windows junction test")
    def test_windows_junction_rejected(self):
        outside = self.base / "outside"
        outside.mkdir()
        junction = self.runs / ("agent-" + "f" * 24)
        child = outside / ("job-" + "a" * 32)
        child.mkdir()
        (child / "FINAL.json").write_text(json.dumps({"state": "SUCCEEDED"}))
        subprocess.run(["cmd", "/c", "mklink", "/J", str(junction), str(outside)],
                       check=True, capture_output=True, timeout=10)
        try:
            report = d.build_report(self.root)
            self.assertEqual(report["records"], [])
            self.assertTrue(report["selection"]["directory_issues"])
        finally:
            os.rmdir(junction)

    @unittest.skipUnless(hasattr(os, "mkfifo"), "POSIX FIFO test")
    def test_fifo_result_rejected_without_blocking(self):
        _, target = self.record()
        os.mkfifo(target)
        self.assertEqual(d.build_report(self.root)["records"][0]["read_issue"], "LINK_OR_NON_REGULAR_FILE")

    def test_input_changed_during_read_is_discarded(self):
        _, target = self.record(self.native())
        real_fdopen = d.os.fdopen

        @contextmanager
        def changing_open(fd, mode):
            with real_fdopen(fd, mode) as stream:
                class ChangingStream:
                    def fileno(self):
                        return stream.fileno()

                    def read(self, size):
                        value = stream.read(size)
                        with target.open("ab") as writer:
                            writer.write(b" ")
                        return value
                yield ChangingStream()

        with mock.patch.object(d.os, "fdopen", side_effect=changing_open):
            row = d.build_report(self.root)["records"][0]
        self.assertEqual(row["read_issue"], "FILE_CHANGED")

    def test_lstat_and_fstat_ctime_semantics_can_differ(self):
        self.record(self.native())
        real_fstat = d.os.fstat

        class CtimeView:
            def __init__(self, source):
                self.source = source

            def __getattr__(self, name):
                if name == "st_ctime_ns":
                    return self.source.st_ctime_ns + 1000000
                return getattr(self.source, name)

        with mock.patch.object(d.os, "fstat", side_effect=lambda fd: CtimeView(real_fstat(fd))):
            row = d.build_report(self.root)["records"][0]
        self.assertIsNone(row["read_issue"])
        self.assertEqual(row["state"], "SUCCEEDED")

    def test_output_refuses_overwrite(self):
        target = self.base / "report.zip"
        target.write_bytes(b"original")
        with self.assertRaises(FileExistsError):
            d.write_zip(d.build_report(self.root), target, self.root)
        self.assertEqual(target.read_bytes(), b"original")

    def test_output_refuses_symlink(self):
        original = self.base / "original"
        original.write_bytes(b"original")
        target = self.base / "report.zip"
        try:
            target.symlink_to(original)
        except OSError:
            self.skipTest("symlinks unavailable without OS privilege")
        with self.assertRaises(FileExistsError):
            d.write_zip(d.build_report(self.root), target, self.root)
        self.assertEqual(original.read_bytes(), b"original")

    def test_output_cannot_pollute_installation_or_runs(self):
        for target in (self.root / "report.zip", self.runs / "report.zip"):
            with self.subTest(target=target.name):
                with self.assertRaisesRegex(d.DiagnosticError, "OUTPUT_MUST_BE_OUTSIDE"):
                    d.write_zip(d.build_report(self.root), target, self.root)
                self.assertFalse(target.exists())

    def test_no_inputs_modified_by_export(self):
        self.record(self.native())
        before = {p.relative_to(self.root).as_posix(): hashlib.sha256(p.read_bytes()).hexdigest()
                  for p in self.root.rglob("*") if p.is_file()}
        d.write_zip(d.build_report(self.root), self.base / "export.zip", self.root)
        after = {p.relative_to(self.root).as_posix(): hashlib.sha256(p.read_bytes()).hexdigest()
                 for p in self.root.rglob("*") if p.is_file()}
        self.assertEqual(before, after)

    @unittest.skipUnless(os.name == "posix", "POSIX mode test")
    def test_zip_private_mode(self):
        target = d.write_zip(d.build_report(self.root), self.base / "report.zip", self.root)
        self.assertEqual(stat.S_IMODE(target.stat().st_mode), 0o600)

    def test_empty_sky_and_missing_runs_supported(self):
        self.runs.rmdir()
        self.assertEqual(d.build_report(self.root)["records"], [])

    def test_non_installation_and_bad_limits_rejected(self):
        with self.assertRaises(d.DiagnosticError):
            d.build_report(self.base)
        for limit in (0, 501, True):
            with self.assertRaises(d.DiagnosticError):
                d.build_report(self.root, limit)

    def test_cli_preview_creates_no_files(self):
        self.record(self.native())
        before = set(self.base.rglob("*"))
        result = subprocess.run([sys.executable, "-I", "-B", str(SCRIPT), "--sky-dir",
                                 str(self.root), "--preview"], capture_output=True, timeout=10)
        self.assertEqual(result.returncode, 0, result.stderr.decode())
        self.assertEqual(json.loads(result.stdout)["selection"]["exported"], 1)
        self.assertEqual(before, set(self.base.rglob("*")))

    def test_cli_zip_unicode_paths_and_clear_errors(self):
        self.record(self.native())
        target = self.base / "Отчёт с пробелами.zip"
        args = [sys.executable, "-I", "-B", str(SCRIPT), "--sky-dir", str(self.root),
                "--output", str(target)]
        result = subprocess.run(args, capture_output=True, timeout=10)
        self.assertEqual(result.returncode, 0, result.stderr.decode())
        self.assertTrue(zipfile.is_zipfile(target))
        result = subprocess.run(args, capture_output=True, timeout=10)
        self.assertEqual(result.returncode, 2)
        self.assertIn(b"OUTPUT_ALREADY_EXISTS", result.stderr)


if __name__ == "__main__":
    unittest.main(verbosity=2)
