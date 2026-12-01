"""Public CLI regression checks using small, independently specified examples."""
import hashlib
import json
from contextlib import closing
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import unittest


SCRIPT = Path(__file__).with_name("sql_recipe.py")
DDL = "CREATE TABLE stock(label TEXT, qty INTEGER)"


def create_db(path, rows):
    with closing(sqlite3.connect(path)) as db:
        db.execute(DDL)
        db.executemany("INSERT INTO stock VALUES (?,?)", rows)
        db.commit()


class RecipeTest(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.manifest = self.root / "recipe.json"
        self.control = self.root / "control.db"
        self.target = self.root / "today.db"
        create_db(self.control, [("B", 2), ("C", 0), ("A", 3)])
        create_db(self.target, [("Z", 5), ("Q", -1)])
        self.recipe = {
            "format": "sky-local-sql-v1", "rule_revision": "positive-1",
            "rule": "List labels with positive stock in ascending order.",
            "schema_revision": "stock-1", "user_version": 0,
            "schema": [["table", "stock", "stock", DDL]],
            "sql": "SELECT label FROM stock WHERE qty > 0 ORDER BY label",
            "columns": ["label"],
            "fixtures": [{"db": "control.db", "source": "Manually counted stock cards",
                          "expected": [["A"], ["B"]]}],
        }
        self.write()
        self.pin = self.cli("freeze", self.manifest, "--approve")

    def write(self):
        self.manifest.write_text(json.dumps(self.recipe))

    def cli(self, *args, error=None):
        p = subprocess.run([sys.executable, str(SCRIPT), *map(str, args)], capture_output=True,
                           text=True, timeout=8)
        if error is not None:
            self.assertNotEqual(p.returncode, 0)
            self.assertEqual(p.stdout, "")
            self.assertIn(error, p.stderr)
        else:
            self.assertEqual(p.returncode, 0, p.stderr)
            return p.stdout.strip()

    def replay(self, error=None, rule="positive-1", schema="stock-1"):
        return self.cli("run", self.manifest, self.target, "--pin", self.pin, "--rule-revision",
                        rule, "--schema-revision", schema, error=error)

    def test_new_data_and_explicit_revisions(self):
        original = self.target.read_bytes()
        self.assertEqual(json.loads(self.replay()), {
            "pin": self.pin, "database_sha256": hashlib.sha256(original).hexdigest(),
            "columns": ["label"], "rows": [["Z"]],
        })
        self.assertEqual(self.target.read_bytes(), original)
        self.replay(rule="positive-2", error="rule revision changed")
        self.replay(schema="stock-2", error="schema revision changed")
        self.cli("freeze", self.manifest, error="--approve")

    def test_schema_metadata_and_ddl(self):
        with closing(sqlite3.connect(self.target)) as db:
            db.execute("PRAGMA user_version=1")
            self.replay(error="user_version changed")
            db.execute("PRAGMA user_version=0")
            db.execute("CREATE INDEX item ON stock(label)")
            self.replay(error="schema differs")

    def test_manifest_and_control_pins(self):
        self.recipe["sql"] += " "
        self.write()
        self.replay(error="digest changed")
        self.recipe["sql"] = self.recipe["sql"].rstrip()
        self.recipe["fixtures"][0]["expected"].reverse()
        self.write()
        self.replay(error="digest changed")
        self.cli("freeze", self.manifest, "--approve", error="control rows or order differ")
        self.recipe["fixtures"][0]["expected"].reverse()
        self.write()
        with closing(sqlite3.connect(self.control)) as db:
            db.execute("INSERT INTO stock VALUES ('D', 0)")
            db.commit()
        self.replay(error="digest changed")

    def test_sql_restrictions(self):
        original = self.control.read_bytes()
        for sql in ("WITH one AS (SELECT 1) DELETE FROM stock RETURNING label",
                    "SELECT name FROM sqlite_schema", "SELECT random()",
                    "SELECT label FROM stock; SELECT 1", "PRAGMA user_version"):
            with self.subTest(sql=sql):
                self.recipe["sql"] = sql
                self.write()
                self.cli("freeze", self.manifest, "--approve", error="recipe rejected")
        self.assertEqual(self.control.read_bytes(), original)

    def test_bounded_execution_and_closed_database(self):
        with closing(sqlite3.connect(self.control)) as db:
            db.executemany("INSERT INTO stock VALUES ('A', ?)", [(i,) for i in range(150)])
            db.commit()
        for sql, error in [
            ("SELECT a.label FROM stock a, stock b", "result exceeds its budget"),
            ("SELECT count(*) AS label FROM stock a, stock b, stock c, stock d", "interrupted"),
        ]:
            self.recipe["sql"] = sql
            self.write()
            self.cli("freeze", self.manifest, "--approve", error=error)
        Path(str(self.control) + "-wal").touch()
        self.cli("freeze", self.manifest, "--approve", error="closed standalone")


if __name__ == "__main__":
    unittest.main()
