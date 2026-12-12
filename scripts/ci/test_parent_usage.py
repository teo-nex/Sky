# SPDX-License-Identifier: MPL-2.0
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


SCRIPT = Path(__file__).resolve().parents[1] / "sky-parent-usage.py"


def record(kind, **fields):
    return {"timestamp": "2026-01-02T03:04:05Z", "type": kind, "payload": fields}


def snapshot(total):
    return record("event_msg", type="token_count",
                  info={"total_token_usage": {"total_tokens": total}})


class ParentUsage(unittest.TestCase):
    def run_trace(self, events, *args):
        with tempfile.TemporaryDirectory() as root:
            path = Path(root) / "trace.jsonl"
            path.write_text("".join(json.dumps(e) + "\n" for e in events))
            run = subprocess.run([sys.executable, SCRIPT, path, *args],
                                 capture_output=True, check=True, text=True)
            self.assertNotIn("PRIVATE", run.stdout + run.stderr)
            return json.loads(run.stdout)["events"]

    def test_prefers_distinct_responses_within_turn(self):
        usage = record("token_usage_record", response_id="PRIVATE",
                       usage={"input_tokens": 10, "total_tokens": 15})
        rows = self.run_trace([
            record("response_item", type="function_call",
                   name="mcp__sky__sky_delegate", arguments="PRIVATE"),
            usage, snapshot(15), usage,
            record("response_item", type="function_call_output", output="PRIVATE"),
            record("response_item", type="custom_tool_call", name="wait", input="PRIVATE"),
            record("token_usage_record", response_id="second", usage={"total_tokens": 19}),
            snapshot(34),
        ])
        self.assertEqual([r.get("action") or r["event"] for r in rows],
                         ["sky_delegate", "response_usage", "tool_return", "wait", "response_usage"])
        self.assertIsNone(rows[1]["cached_input_tokens"])
        self.assertEqual(rows[-1]["total_tokens"], 19)

    def test_snapshots_are_never_summed_or_called_requests(self):
        events = [snapshot(19674), snapshot(19674), snapshot(39429),
                  snapshot(60283), record("event_msg", type="task_started"),
                  record("response_item", type="function_call", name="PRIVATE")]
        rows = self.run_trace(events, "--turn", "1")
        self.assertEqual([r["total_tokens"] for r in rows], [19674, 39429, 60283])
        self.assertTrue(all(r["event"] == "cumulative_snapshot" for r in rows))
        self.assertEqual(self.run_trace(events)[0]["action"], "other")


if __name__ == "__main__":
    unittest.main()
