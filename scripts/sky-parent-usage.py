#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
"""Print a content-free timeline for one Codex JSONL turn. No network access."""
import argparse
import json
from datetime import datetime
from pathlib import Path

FIELDS = ("input_tokens", "cached_input_tokens", "output_tokens", "total_tokens")
TOOLS = ("sky_delegate", "sky_result", "sky_status", "sky_cancel", "sky_run",
         "tool_search", "exec", "wait", "exec_command", "write_stdin")


def classify(payload):
    name = payload.get("name", "")
    if payload.get("type") == "tool_search_call":
        return "tool_search"
    if name in TOOLS:
        return name
    for tool in TOOLS:
        if isinstance(name, str) and name.endswith("__" + tool):
            return tool
    return "other"


def counts(usage):
    result = {}
    for key in FIELDS:
        value = usage.get(key)
        result[key] = value if type(value) is int and value >= 0 else None
    return result


def timeline(records):
    turns = []
    current = None
    seen = set()
    for rec in records:
        payload = rec.get("payload") or {}
        kind = rec.get("type")
        event = payload.get("type")
        if kind == "event_msg" and event == "task_started":
            current = None
        if current is None:
            current = []
            turns.append(current)
            start = datetime.fromisoformat(rec["timestamp"].replace("Z", "+00:00"))
            last_total = None
        if kind == "response_item" and event in (
                "function_call", "custom_tool_call", "tool_search_call"):
            row = {"event": "call", "action": classify(payload)}
        elif kind == "response_item" and event in (
                "function_call_output", "custom_tool_call_output", "tool_search_output"):
            row = {"event": "tool_return"}
        elif kind == "token_usage_record":
            response = payload.get("response_id")
            if response and response in seen:
                continue
            if response:
                seen.add(response)
            row = {"event": "response_usage", **counts(payload.get("usage") or {})}
        elif kind == "event_msg" and event == "token_count":
            info = payload.get("info") or {}
            usage = counts(info.get("total_token_usage") or {})
            total = usage["total_tokens"]
            if total is None or total == last_total:
                continue
            last_total = total
            row = {"event": "cumulative_snapshot", **usage}
        else:
            continue
        now = datetime.fromisoformat(rec["timestamp"].replace("Z", "+00:00"))
        current.append({"ms": round((now - start).total_seconds() * 1000), **row})
    for turn in turns:
        if any(r["event"] == "response_usage" for r in turn):
            turn[:] = [r for r in turn if r["event"] != "cumulative_snapshot"]
    return [t for t in turns if t]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("rollout", type=Path)
    parser.add_argument("--turn", type=int, default=-1,
                        help="1-based turn with activity, or -1 for the last one")
    args = parser.parse_args()
    try:
        with args.rollout.open(encoding="utf-8") as handle:
            turns = timeline(json.loads(line) for line in handle if line.strip())
    except (OSError, ValueError, TypeError, AttributeError, KeyError, OverflowError):
        parser.error("Cannot parse Codex JSONL. Use a completed transcript with timestamps.")
    index = len(turns) if args.turn == -1 else args.turn
    if not 1 <= index <= len(turns):
        parser.error("No such turn with recorded activity.")
    print(json.dumps({"turn": index, "turns": len(turns), "events": turns[index - 1]},
                     indent=2))


if __name__ == "__main__":
    main()
