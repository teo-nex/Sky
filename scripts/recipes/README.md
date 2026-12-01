# Replay a reviewed SQLite query

Use `sql_recipe.py` when a periodic report changes its input rows and keeps the same schema and business rule. The operator approves one SQL statement, its ordered output columns, the exact schema, a named revision of the rule and independent examples. Reuse runs locally with Python 3.11+ and its SQLite module with deserialization support. It takes no Sky installation, model call or network connection.

## Example

From this directory, create two standalone databases in an empty directory. The warehouse control contains A=3, B=2 and C=0. The expected positive labels in ascending order are A and B. The next stock count contains Z=5 and Q=−1.

```sh
tool="$PWD/sql_recipe.py"
work=$(mktemp -d)
cd "$work"
python3 - <<'PY'
import sqlite3

for name, cards in [
    ("control.db", [("B", 2), ("C", 0), ("A", 3)]),
    ("today.db", [("Z", 5), ("Q", -1)]),
]:
    db = sqlite3.connect(name)
    db.execute("CREATE TABLE stock(label TEXT, qty INTEGER)")
    db.executemany("INSERT INTO stock VALUES (?,?)", cards)
    db.commit()
    db.close()
PY

cat > stock.json <<'JSON'
{
  "format": "sky-local-sql-v1",
  "rule_revision": "positive-1",
  "rule": "List labels whose stock count is strictly positive in ascending label order.",
  "schema_revision": "stock-1",
  "user_version": 0,
  "schema": [["table", "stock", "stock", "CREATE TABLE stock(label TEXT, qty INTEGER)"]],
  "sql": "SELECT label FROM stock WHERE qty > 0 ORDER BY label",
  "columns": ["label"],
  "fixtures": [{
    "db": "control.db",
    "source": "Manual inventory cards, counted independently of the query",
    "expected": [["A"], ["B"]]
  }]
}
JSON
```

Review the rule, SQL, schema definition, input examples and expected rows. Use a total order when row order matters. Record how each expected result was established. Once the operator approves, run

```sh
pin=$(python3 "$tool" freeze stock.json --approve)
python3 "$tool" run stock.json today.db --pin "$pin" \
    --rule-revision positive-1 --schema-revision stock-1
```

The result contains the approved pin, SHA-256 of the input database, the column `label` and rows `[["Z"]]`. Keep the original pin in a trusted review record. On subsequent runs supply that stored value and the applicable rule and schema revisions. Freezing requires fresh approval. Repeated runs check the pin, rerun every control, compare the input schema, then execute the query. A failure exits nonzero and emits no result rows.

## What the pin covers

The SHA-256 binds exact manifest bytes and the SHA-256 of each fixture file in listed order. Even reformatting the manifest or rebuilding an equivalent control database requires review. The schema array contains the exact rows of `SELECT type,name,tbl_name,sql FROM main.sqlite_schema ORDER BY type,name`. SQLite `user_version` is checked independently. Ordinary tables and indexes are supported. Add representative cases for duplicates, missing records, ties and empty periods where the rule calls for them.

A rule change requires an updated revision, reviewed examples and a new approval. The operator obtains the active revision from the business process. The script cannot discover an undisclosed change to that process. Matching controls only demonstrates the checked cases. Preserve the interpreter version alongside results when comparing runs across environments.

## Input and execution limits

Supply closed, trusted local SQLite snapshots in rollback-journal format with no journal or WAL sidecars. Keep the files unmodified while copying or running. A live database needs a consistent standalone export. Each database may occupy up to 8 MiB. A manifest may occupy 1 MiB and reference 1–8 adjacent control files totaling up to 16 MiB.

Each query runs on a private in-memory copy with SQLite query-only mode, a restricted authorizer, ordinary table reads and the deterministic aggregate, window, text and scalar functions listed in `FUNCTIONS`. The statement starts with `SELECT` or `WITH`. Recursive CTEs, schema reads and extensions fall outside the supported query set. Output uses JSON text, finite numbers and null. Each result is bounded to 4,096 rows and 1 MiB of encoded rows. The runner caps SQLite heap at 64 MiB in its own process. It checks a two-second deadline every thousand VM instructions and interrupts at one million instructions per database. These bounds target small reports and controlled local inputs.

Run the CLI checks with `python3 test_sql_recipe.py -v`.
