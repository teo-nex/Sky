#!/usr/bin/env python3
"""Append requested original source files to a review brief read from standard input."""
import argparse
from pathlib import Path
import sys


def prepare(brief, project, sources):
    root = project.resolve(strict=True)
    if not root.is_dir():
        raise ValueError("the project must be a directory")
    if not brief.strip():
        raise ValueError("provide a review brief on standard input")
    chunks = [brief]
    seen = set()
    for name in sources:
        rel = Path(name)
        if rel.is_absolute() or ".." in rel.parts or any(ord(char) < 32 for char in str(rel)):
            raise ValueError(f"expected a project-relative file name: {name!r}")
        path = (root / rel).resolve(strict=True)
        if not path.is_relative_to(root) or not path.is_file():
            raise ValueError(f"expected a file inside the project: {name!r}")
        if path in seen:
            raise ValueError(f"duplicate source: {name!r}")
        seen.add(path)
        # Keep the file once in the initial user turn. Late tool results contain the candidate changes.
        chunks.extend((f"\nOriginal {rel.as_posix()}:\n", path.read_bytes().decode("utf-8")))
    return "".join(chunks)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--project", type=Path, default=Path.cwd())
    parser.add_argument("sources", nargs="+", help="UTF-8 source files relative to the project")
    args = parser.parse_args()
    try:
        prompt = prepare(sys.stdin.buffer.read().decode("utf-8"), args.project, args.sources)
    except (OSError, ValueError) as error:
        parser.exit(2, f"{parser.prog}: {error}\n")
    sys.stdout.buffer.write(prompt.encode("utf-8"))


if __name__ == "__main__":
    main()
