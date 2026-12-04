"""Integration test for the local coordinator transport and scheduler lock."""
import fcntl
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import unittest
from unittest import mock

import coordinator


WORKER = """
import hashlib, io, json, os, sys, tarfile, time

def main(config):
    mode = config["root"]
    def stall():
        time.sleep(6)
    if mode == "empty":
        stall()
    if mode == "partial-header":
        sys.stdout.buffer.write(b"{")
        sys.stdout.buffer.flush()
        stall()
    receipt = dict(commit=config["commit"], platform=config["platform"],
                   source_sha256=config["source_sha256"], phase="done", seconds=0,
                   passed=True, archive="binary", archive_sha256=hashlib.sha256(b"ok").hexdigest())
    body = io.BytesIO()
    with tarfile.open(fileobj=body, mode="w:gz") as packed:
        for name, data in [("binary", b"ok"), ("receipt.json", json.dumps(receipt).encode())]:
            info = tarfile.TarInfo(name)
            info.size = len(data)
            packed.addfile(info, io.BytesIO(data))
    data = body.getvalue()
    receipt.update(evidence_size=len(data), evidence_sha256=hashlib.sha256(data).hexdigest())
    print(json.dumps(receipt), flush=True)
    if mode == "partial-body":
        sys.stdout.buffer.write(data[:2])
        sys.stdout.buffer.flush()
        stall()
    sys.stdout.buffer.write(data)
    sys.stdout.buffer.flush()
    if mode == "open-eof":
        stall()
    if mode == "open-process":
        os.close(1)
        stall()
"""


class TransportTest(unittest.TestCase):
    def test_lost_or_changed_evidence_invalidates_success(self):
        import hashlib
        with tempfile.TemporaryDirectory() as temp:
            job = Path(temp)
            lane = job / "local"
            lane.mkdir()
            evidence = lane / "evidence.tar.gz"
            data = b"original evidence"
            receipt = dict(commit="a" * 40, platform="local", passed=True,
                           evidence_size=len(data), evidence_sha256=hashlib.sha256(data).hexdigest())
            (lane / "receipt.json").write_text(json.dumps(receipt))
            check = lambda: coordinator.cached_receipt(job, "local", receipt["commit"])
            self.assertIsNone(check())
            evidence.write_bytes(data)
            self.assertEqual(check(), receipt)
            evidence.write_bytes(b"x" * len(data))
            self.assertIsNone(check())

    def test_competing_process_exits_without_dispatch(self):
        with tempfile.TemporaryDirectory() as temp:
            state = Path(temp)
            config = state / "config.json"
            config.write_text(json.dumps({"state": str(state)}), encoding="utf-8")
            with (state / "lock").open("a") as owner:
                fcntl.flock(owner, fcntl.LOCK_EX | fcntl.LOCK_NB)
                result = subprocess.run(
                    [sys.executable, coordinator.__file__, "--config", str(config), "--ref", "fixture"],
                    capture_output=True, text=True, timeout=5,
                )
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertIn("already owns the scheduler lock", result.stdout)
                self.assertFalse((state / "jobs").exists())

    def test_deadline_releases_lock_and_allows_next_dispatch(self):
        previous_umask = os.umask(0o077)
        self.addCleanup(os.umask, previous_umask)
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            (root / "worker.py").write_text(WORKER, encoding="utf-8")
            commit = "1" * 40
            state = root / "state"
            job = state / "jobs" / commit
            job.mkdir(parents=True)
            (job / "source.tar").write_bytes(b"fixture")
            config = root / "config.json"
            lane = {"python": sys.executable}
            argv = ["coordinator", "--config", str(config), "--ref", commit]
            marker = job / "local" / "receipt.json"
            with (mock.patch.object(coordinator, "HERE", root),
                  mock.patch.object(coordinator, "PLATFORMS", ("local",)),
                  mock.patch.object(coordinator, "TRANSPORT_SECONDS", 0.5),
                  mock.patch.object(coordinator, "github", return_value=""),
                  mock.patch.object(sys, "argv", argv)):
                for mode in ("empty", "partial-header", "partial-body", "open-eof", "open-process", "ok"):
                    with self.subTest(mode=mode):
                        lane["root"] = mode
                        config.write_text(json.dumps({"state": str(state), "lanes": {"local": lane}}))
                        start = time.monotonic()
                        # Run using the normal scheduler lock and the actual subprocess transport.
                        self.assertEqual(coordinator.main(), 0 if mode == "ok" else 1)
                        self.assertLess(time.monotonic() - start, 3)
                        self.assertEqual(marker.exists(), mode == "ok")
                        self.assertFalse((job / "local" / "evidence.tar.tmp").exists())
                        with (state / "lock").open("a") as lock:
                            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            complete = json.loads((job / "complete.json").read_text())
            self.assertTrue(complete["passed"])
            self.assertEqual(complete["platforms"]["local"]["commit"], commit)


if __name__ == "__main__":
    unittest.main()
