"""Freeze or replay an explicitly reviewed SQLite SELECT and its controls."""
import argparse
from contextlib import closing
import hashlib
import json
import os
import re
import sqlite3
import stat
import sys
import time
from pathlib import Path


MIB = 1024 * 1024
FUNCTIONS = frozenset("abs avg coalesce count dense_rank ifnull length lower max min "
                      "nullif rank round row_number sum total trim upper".split())


def require(condition, message):
    if not condition:
        raise ValueError(message)


def bounded_file(path, limit):
    require(path.is_file(), f"expected a regular file: {path}")
    with path.open("rb") as stream:
        require(stat.S_ISREG(os.fstat(stream.fileno()).st_mode),
                "expected a regular file")
        data = stream.read(limit + 1)
    require(len(data) <= limit, f"file too large: {path}")
    return data


def snapshot(path):
    require(all(not Path(str(path) + suffix).exists() for suffix in ("-wal", "-shm", "-journal")),
            "use a closed standalone SQLite snapshot")
    data = bounded_file(path, 8 * MIB)
    require(data[:16] == b"SQLite format 3\0" and data[18:20] == b"\x01\x01",
            "expected a rollback-format SQLite snapshot")
    return data


def unique_keys(pairs):
    result = dict(pairs)
    require(len(result) == len(pairs), "duplicate JSON key")
    return result


def json_text(value):
    return json.dumps(value, separators=(",", ":"), allow_nan=False)


def load_recipe(path):
    raw = bounded_file(path, MIB)
    recipe = json.loads(raw.decode("utf-8"), object_pairs_hook=unique_keys)
    fields = {"format", "rule_revision", "rule", "schema_revision", "user_version",
              "schema", "sql", "columns", "fixtures"}
    require(isinstance(recipe, dict) and set(recipe) == fields, "wrong recipe fields")
    require(recipe["format"] == "sky-local-sql-v1", "unknown recipe format")
    for field in ("rule_revision", "rule", "schema_revision", "sql"):
        require(isinstance(recipe[field], str) and recipe[field].strip(), f"missing {field}")
    require(type(recipe["user_version"]) is int, "expected integer user_version")
    require(isinstance(recipe["schema"], list) and 1 <= len(recipe["schema"]) <= 128,
            "expected 1 to 128 SQLite schema objects")
    require(isinstance(recipe["columns"], list) and recipe["columns"] and
            all(isinstance(s, str) for s in recipe["columns"]), "expected column names")
    require(re.match(r"^\s*(SELECT|WITH)\b", recipe["sql"], re.IGNORECASE | re.ASCII),
            "expected one SELECT or WITH ... SELECT")
    controls = recipe["fixtures"]
    require(isinstance(controls, list) and 1 <= len(controls) <= 8, "expected 1 to 8 fixtures")
    bundle = hashlib.sha256(b"sky-local-sql-v1\0" + hashlib.sha256(raw).digest())
    fixtures = []
    total = 0
    for control in controls:
        require(isinstance(control, dict) and set(control) == {"db", "source", "expected"},
                "expected db, source and expected in each fixture")
        name = control["db"]
        require(isinstance(name, str) and re.fullmatch(r"[a-zA-Z0-9_-][a-zA-Z0-9_.-]*", name),
                "fixture must be a local filename")
        require(isinstance(control["source"], str) and control["source"].strip(),
                "describe how expected rows were independently established")
        require(isinstance(control["expected"], list), "expected an ordered array of rows")
        fixture_path = path.parent / name
        require(not fixture_path.is_symlink(), "fixture symlinks are unsupported")
        data = snapshot(fixture_path)
        total += len(data)
        require(total <= 16 * MIB, "controls exceed 16 MiB")
        bundle.update(hashlib.sha256(data).digest())
        fixtures.append(data)
    return recipe, fixtures, bundle.hexdigest()


def query(recipe, data):
    with closing(sqlite3.connect(":memory:", cached_statements=0)) as db:
        heap = db.execute("PRAGMA hard_heap_limit = 67108864").fetchone()
        require(heap and 0 < heap[0] <= 64 * MIB, "SQLite heap limit unavailable")
        require(hasattr(db, "deserialize") and hasattr(db, "setlimit"),
                "Python 3.11+ with SQLite deserialization support is required")
        db.deserialize(data)
        db.execute("PRAGMA trusted_schema=OFF")
        db.execute("PRAGMA query_only=ON")
        db.execute("PRAGMA temp_store=MEMORY")
        db.setlimit(sqlite3.SQLITE_LIMIT_LENGTH, 256 * 1024)
        db.setlimit(sqlite3.SQLITE_LIMIT_SQL_LENGTH, 64 * 1024)
        db.setlimit(sqlite3.SQLITE_LIMIT_COLUMN, 64)
        db.setlimit(sqlite3.SQLITE_LIMIT_ATTACHED, 0)
        db.setlimit(sqlite3.SQLITE_LIMIT_VDBE_OP, 25000)
        deadline = time.monotonic() + 2
        remaining = 1000

        def expired():
            nonlocal remaining
            remaining -= 1
            return remaining <= 0 or time.monotonic() >= deadline

        db.set_progress_handler(expired, 1000)
        require(db.execute("PRAGMA user_version").fetchone()[0] == recipe["user_version"],
                "SQLite user_version changed")
        schema = [list(row) for row in db.execute(
            "SELECT type,name,tbl_name,sql FROM main.sqlite_schema ORDER BY type,name LIMIT 129")]
        require(schema == recipe["schema"], "SQLite schema differs from approved schema")
        tables = set()
        for kind, name, _, ddl in schema:
            if kind == "table" and ddl and ddl.upper().startswith("CREATE TABLE "):
                tables.add(name)
            else:
                require(kind == "index", "only ordinary tables and indexes are supported")

        def authorize(action, first, second, database, _source):
            if action == sqlite3.SQLITE_SELECT:
                return sqlite3.SQLITE_OK
            if action == sqlite3.SQLITE_READ and first in tables and database in ("main", None):
                return sqlite3.SQLITE_OK
            if action == sqlite3.SQLITE_FUNCTION and second in FUNCTIONS:
                return sqlite3.SQLITE_OK
            return sqlite3.SQLITE_DENY

        db.set_authorizer(authorize)
        cursor = db.execute(recipe["sql"])
        require(cursor.description and [c[0] for c in cursor.description] == recipe["columns"],
                "output column names differ")
        rows = []
        size = 0
        for row in cursor:
            size += len(json_text(row)) + 1
            require(len(rows) < 4096 and size <= MIB, "result exceeds its budget")
            rows.append(list(row))
        return rows


def replay(args):
    recipe, fixtures, pin = load_recipe(args.manifest)
    if args.command == "run":
        require(args.pin == pin, "recipe or control digest changed")
        require(args.rule_revision == recipe["rule_revision"], "rule revision changed")
        require(args.schema_revision == recipe["schema_revision"], "schema revision changed")
    for control, data in zip(recipe["fixtures"], fixtures):
        rows = query(recipe, data)
        require(json_text(rows) == json_text(control["expected"]),
                f"control rows or order differ: {control['db']}")
    if args.command == "freeze":
        return pin
    data = snapshot(args.database)
    rows = query(recipe, data)
    return json_text({"pin": pin, "database_sha256": hashlib.sha256(data).hexdigest(),
                      "columns": recipe["columns"], "rows": rows})


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    freeze = sub.add_parser("freeze", help="check the reviewed controls and print the SHA-256 pin")
    freeze.add_argument("manifest", type=Path)
    freeze.add_argument("--approve", action="store_true", required=True,
                        help="confirm review of SQL, schema, rules and independent controls")
    run = sub.add_parser("run", help="verify the pinned bundle and run on a closed snapshot")
    run.add_argument("manifest", type=Path)
    run.add_argument("database", type=Path)
    run.add_argument("--pin", required=True)
    run.add_argument("--rule-revision", required=True)
    run.add_argument("--schema-revision", required=True)
    args = parser.parse_args()
    try:
        print(replay(args))
    except (ValueError, TypeError, RecursionError, MemoryError, OSError, sqlite3.Error) as exc:
        parser.exit(1, f"recipe rejected: {exc}\n")


if __name__ == "__main__":
    main()
