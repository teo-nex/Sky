import subprocess
import sys
import tempfile
import unittest
from pathlib import Path


SCRIPT = Path(__file__).resolve().parents[1] / "prepare-review-input.py"


class ReviewInputTests(unittest.TestCase):
    def invoke(self, root, *sources):
        return subprocess.run(
            [sys.executable, SCRIPT, "--project", root, *sources],
            input=b"Review the change.\n",
            capture_output=True,
        )

    def test_exact_input_and_file_order(self):
        with tempfile.TemporaryDirectory() as name:
            root = Path(name)
            (root / "b").write_bytes(b"first\r\n")
            (root / "a").write_bytes(b"second\n")
            run = self.invoke(root, "b", "a")
            self.assertEqual(run.returncode, 0)
            self.assertEqual(run.stdout, b"Review the change.\n\nOriginal b:\nfirst\r\n\nOriginal a:\nsecond\n")

    def test_invalid_input_emits_no_partial_prompt(self):
        with tempfile.TemporaryDirectory() as name:
            root = Path(name)
            (root / "file").write_bytes(b"sample")
            for invalid in ("file", "..", str(root.resolve()), "absent"):
                with self.subTest(invalid=invalid):
                    run = self.invoke(root, "file", invalid)
                    self.assertNotEqual(run.returncode, 0)
                    self.assertEqual(run.stdout, b"")


if __name__ == "__main__":
    unittest.main()
