# Your first Sky task

[Documentation](README.md) · [Installation](sky-rs-port.md#build-and-install) · [Установка на русском](QUICKSTART.ru.md)

Start in an empty project directory. This exercise asks Sky to create one Python module and run three tests. You can inspect the resulting file before copying it into the project.

You need a configured installation, a successful `doctor` result, Python 3 in your check environment and an MCP client with `sky_delegate`. A real delegation uses the configured model and can consume quota. Use the sample below without any private project files.

## 1. Save one test file

Create `test_search.py` in the project root. Leave `search.py` absent so the worker can create it.

```python
import unittest

from search import select_items


class SearchTests(unittest.TestCase):
    def test_empty_filter_keeps_order_and_duplicates(self):
        items = ["pear", "apple", "pear"]
        self.assertEqual(select_items(items, ""), items)

    def test_matches_ignore_case(self):
        self.assertEqual(select_items(["Pear", "plum", "PEACH"], "pe"), ["Pear", "PEACH"])

    def test_no_match(self):
        self.assertEqual(select_items(["pear"], "kiwi"), [])
```

## 2. Delegate once

Ask your agent to call `sky_delegate` with these arguments. Replace `project` with the absolute path of the new directory on the machine running Sky. In JSON, a Windows path can use forward slashes, for example `"C:/work/sky-example"`.

```json
{
  "project": "/absolute/path/to/sky-example",
  "request_id": "search-example-1",
  "task": "Create search.py with select_items(items, query). Return a list of strings containing the query, ignoring case. Preserve order and duplicates. An empty query matches every item. Do not mutate the input.",
  "create": ["search.py"],
  "check_inputs": ["test_search.py"],
  "checks": ["python3 -B -m unittest test_search"]
}
```

`create` grants permission to add a new file. Use `write` instead when editing an existing file. `check_inputs` makes the test file available to the check without granting permission to edit it. Include any local imports or fixtures your real tests need. [Scope and limits](sky-rs-port.md#delegate-a-task-through-mcp)

## 3. Review the result

On success, look for `state` equal to `SUCCEEDED`. Open the directory named by `candidate` and inspect `search.py`. Confirm that `checks` records a passing command. Your original directory should still contain just the test file you added.

The tests cover filtering, order and duplicates. They leave one requirement open. Check that the implementation never changes the input list. A useful extra case is a nonempty query that excludes the first item. The original list should still contain that item after the call.

If you accept the result, copy only `search.py` from the candidate into the project. Run `python3 -B -m unittest test_search` there if Python 3 is available locally. Expect three passing tests. Keep the candidate separate if you want to review it later.

## If the connection drops

Reconnect to the same installation. Call `sky_result` with the same project path and request ID.

```json
{
  "project": "/absolute/path/to/sky-example",
  "request_id": "search-example-1"
}
```

Use `sky_status` to check progress. When the result is available, inspect `final.result.candidate` and `final.result.checks`. If a check failed, read the reported command and exit code before changing the request. A changed scope, task or check needs a new request ID. [MCP recovery](sky-rs-port.md#delegate-a-task-through-mcp)
