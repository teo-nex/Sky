"""Regression tests for the historical native-runtime benchmark."""
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

from native_rust_bench import stats_ms


class HistoricalBenchmarkTests(unittest.TestCase):
    def test_p95_uses_nearest_rank(self):
        for size, rank in [(1, 1), (19, 19), (20, 19), (21, 20), (40, 38)]:
            with self.subTest(size=size):
                self.assertEqual(stats_ms(list(range(1, size + 1)))["p95_ms"], rank)
        with self.assertRaises(ValueError):
            stats_ms([])

    def test_package_path_is_checked_before_binaries_or_model_setup(self):
        script = Path(__file__).with_name("native_rust_bench.py")
        with tempfile.TemporaryDirectory() as directory:
            result = subprocess.run(
                [sys.executable, "-I", "-B", str(script.resolve()), "--package", directory],
                cwd=directory, text=True, capture_output=True, timeout=10,
            )
        self.assertEqual(result.returncode, 2)
        self.assertIn("--package must contain install.py", result.stderr)


if __name__ == "__main__":
    unittest.main()
