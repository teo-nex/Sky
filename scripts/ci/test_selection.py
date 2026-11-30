"""Select exact Rust tests from coverage of the Git diff's base commit."""

import gzip
import hashlib
import json
import re
import zlib


_SOURCE = re.compile(r"crates/sky/src/(?:[A-Za-z0-9_-]+/)*[A-Za-z0-9_.-]+\.rs")
_INDEX_LINE = re.compile(r"index [0-9a-f]+\.\.[0-9a-f]+ 100(?:644|755)")
_HUNK = re.compile(r"@@ -([0-9]+)(?:,([0-9]+))? \+([0-9]+)(?:,([0-9]+))? @@(?: .*)?")
_SHA = re.compile(r"[0-9a-f]{40}")


def inventory_sha256(names):
    encoded = json.dumps(sorted(names), separators=(",", ":")).encode("ascii")
    return hashlib.sha256(encoded).hexdigest()


def _hunks(lines):
    regions = []
    offset = 0
    while offset < len(lines):
        header = _HUNK.fullmatch(lines[offset])
        if header is None:
            return None
        old_start, old_count, new_start, new_count = header.groups()
        start = int(old_start)
        removed = int(old_count if old_count is not None else "1")
        added = int(new_count if new_count is not None else "1")
        if start < 1 or removed < 1 or (added and int(new_start) < 1):
            return None
        if regions and start <= regions[-1][1]:
            return None

        offset += 1
        minus = plus = 0
        while offset < len(lines) and not lines[offset].startswith("@@ "):
            line = lines[offset]
            if line.startswith("-") and plus == 0:
                minus += 1
            elif line.startswith("+"):
                plus += 1
            elif line != r"\ No newline at end of file":
                return None
            offset += 1
        if (minus, plus) != (removed, added):
            return None
        regions.append((start, start + removed - 1))
    return regions


def _changed_regions(diff_text):
    prefix, *patches = re.split(r"^diff --git ", diff_text.rstrip("\n"), flags=re.MULTILINE)
    if prefix or not patches:
        return None
    changed = {}
    for patch in patches:
        header, *lines = patch.split("\n")
        if lines and _INDEX_LINE.fullmatch(lines[0]):
            lines = lines[1:]
        if len(lines) < 3 or not lines[0].startswith("--- a/"):
            return None
        path = lines[0].removeprefix("--- a/")
        if _SOURCE.fullmatch(path) is None or path in changed:
            return None
        if header != f"a/{path} b/{path}" or lines[1] != f"+++ b/{path}":
            return None
        regions = _hunks(lines[2:])
        if not regions:
            return None
        changed[path] = regions
    return changed


def _covers(start, end, intervals):
    for first, last in sorted(intervals):
        if first > start:
            return False
        start = max(start, last + 1)
        if start > end:
            return True
    return False


def _matching_tests(tests, changed):
    intersections = {
        path: [(start, end, []) for start, end in regions]
        for path, regions in changed.items()
    }
    selected = []
    for name, coverage in tests.items():
        if not name or not isinstance(coverage, dict):
            return None
        hit = False
        for path, regions in intersections.items():
            lines = coverage.get(path, [])
            if not isinstance(lines, list):
                return None
            for entry in lines:
                if not isinstance(entry, list) or len(entry) != 2:
                    return None
                first, last = entry
                if type(first) is not int or type(last) is not int or not 1 <= first <= last:
                    return None
                for start, end, covered in regions:
                    if first <= end and last >= start:
                        covered.append((max(first, start), min(last, end)))
                        hit = True
        if hit:
            selected.append(name)

    if any(not _covers(start, end, covered)
           for regions in intersections.values() for start, end, covered in regions):
        return None
    return sorted(selected)


def select_tests(index_path, baseline, platform, diff_text):
    """Return exact covered test IDs and the baseline inventory fingerprint.

    Only zero-context diffs of existing Rust source with covered base lines
    are eligible. An addition without an old line has no coverage evidence.
    """
    if not isinstance(baseline, str) or _SHA.fullmatch(baseline) is None:
        return None
    if not isinstance(platform, str) or not platform or not isinstance(diff_text, str):
        return None
    try:
        changed = _changed_regions(diff_text)
        if changed is None:
            return None
        with gzip.open(index_path, "rt", encoding="utf-8") as stream:
            index = json.load(stream)
    except (OSError, EOFError, ValueError, zlib.error):
        return None
    if (not isinstance(index, dict) or type(index.get("version")) is not int or
            index["version"] != 1 or index.get("commit") != baseline or
            index.get("platform") != platform or not isinstance(index.get("tests"), dict)):
        return None
    selected = _matching_tests(index["tests"], changed)
    if not selected:
        return None
    return {"tests": selected, "inventory_sha256": inventory_sha256(index["tests"])}
