#!/usr/bin/env python3
"""Import literal OOXML, or verify its bundle against the current source."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import stat
import sys
import tempfile
import xml.etree.ElementTree as ET
import zipfile
import zlib

from office_literals import excel, word
from office_package import MAX_SOURCE, MIB, Package, require

LIMIT_EXTRACT = 8 * MIB
LIMIT_BUNDLE = LIMIT_EXTRACT + 4096


def read_regular(path, limit):
    with os.fdopen(os.open(path, os.O_RDONLY | getattr(os, "O_NONBLOCK", 0)), "rb") as stream:
        before = os.fstat(stream.fileno())
        require(stat.S_ISREG(before.st_mode) and before.st_size <= limit, "expected a bounded regular file")
        data = stream.read(limit + 1)
        after = path.stat()
        require(os.path.samestat(before, after) and len(data) == before.st_size == after.st_size
                and before.st_mtime_ns == after.st_mtime_ns and before.st_ctime_ns == after.st_ctime_ns,
                "file changed while reading")
        return data


def canonical(obj, limit):
    # A shared XLSX string can occur in thousands of cells. Bound output before
    # constructing the entire expanded encoding.
    data = bytearray()
    for chunk in json.JSONEncoder(ensure_ascii=False, indent=2, sort_keys=True).iterencode(obj):
        data.extend(chunk.encode("utf-8"))
        require(len(data) < limit, "UTF-8 output limit")
    data.extend(b"\n")
    return bytes(data)


def sha(data):
    return hashlib.sha256(data).hexdigest()


def build(path):
    kind = path.suffix[1:].lower()
    require(kind in ("docx", "xlsx"), "expected .docx or .xlsx")
    source = read_regular(path, MAX_SOURCE)
    package = Package(source, kind)
    try:
        extract = word(package) if kind == "docx" else excel(package)
    finally:
        package.archive.close()
    extract.update(source=path.name, source_sha256=sha(source))
    payload = canonical(extract, LIMIT_EXTRACT)
    manifest = {"schema": "sky-office-literals-v1", "source": path.name, "kind": kind,
                "source_sha256": extract["source_sha256"], "extract_sha256": sha(payload)}
    manifest_hash = sha(canonical(manifest, 4096))
    bundle = canonical({"manifest": manifest, "manifest_sha256": manifest_hash, "extract": extract}, LIMIT_BUNDLE)
    return bundle, payload, manifest_hash


def publish(dest, data):
    # Linking the completed, same-directory temporary file is atomic and
    # fails even when a competing writer creates the destination meanwhile.
    out = tempfile.NamedTemporaryFile(dir=dest.parent, prefix=".office-", delete=False)
    try:
        with out:
            out.write(data)
            out.flush()
            os.fsync(out.fileno())
        os.link(out.name, dest)
    finally:
        os.unlink(out.name)


def main(argv=None):
    cli = argparse.ArgumentParser(description=__doc__)
    cmd = cli.add_subparsers(dest="action", required=True)
    for action in ("import", "verify"):
        sub = cmd.add_parser(action)
        sub.add_argument("source", type=Path)
        sub.add_argument("bundle", type=Path)
        if action == "verify":
            sub.add_argument("--emit", type=Path, help="publish a fresh extract to a new UTF-8 JSON file")
    args = cli.parse_args(argv)
    bundle, payload, manifest_hash = build(args.source)
    if args.action == "import":
        publish(args.bundle, bundle)
    else:
        require(read_regular(args.bundle, LIMIT_BUNDLE) == bundle, "bundle differs from current source or extractor")
        if args.emit is not None:
            publish(args.emit, payload)
    print("verified manifest SHA-256 " + manifest_hash)


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, OverflowError, RuntimeError, ET.ParseError, zipfile.BadZipFile, zlib.error, EOFError) as error:
        print("office: " + ascii(str(error)[:250]), file=sys.stderr)
        sys.exit(1)

