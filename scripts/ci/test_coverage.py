"""Build a Linux index of the Rust source lines exercised by each test."""
import gzip
from itertools import pairwise
import json
from pathlib import Path
import re
import subprocess
import tempfile
import time

from test_runner import capture_case, compile_tests, list_tests


INDEX_NAME = "coverage-index.json.gz"
INDEX_SECONDS = 90 * 60


def llvm_tools(source, env):
    rustc = env.get("RUSTC", "rustc")
    target_libdir = subprocess.check_output(
        [rustc, "--print", "target-libdir"], cwd=source, env=env, text=True, timeout=30
    ).strip()
    bin_dir = Path(target_libdir).parent / "bin"
    tools = tuple(bin_dir / name for name in ("llvm-profdata", "llvm-cov"))
    if not all(tool.is_file() for tool in tools):
        raise RuntimeError("The coverage toolchain needs the rustup llvm-tools-preview component")
    return tools


def run_tool(argv, source, env, log, timeout):
    process = subprocess.run(
        argv, cwd=source, env=env, capture_output=True, check=False, timeout=timeout
    )
    if process.returncode or process.stderr.strip():
        log.write(process.stderr.decode("utf-8", errors="replace"))
        raise RuntimeError(f"{Path(argv[0]).name} could not certify complete coverage")
    return process.stdout


def source_file(name, source):
    path = Path(name)
    if not path.is_absolute():
        path = source / path
        if not path.is_file():
            path = source / "crates" / "sky" / name
    path = path.resolve()
    if not path.is_relative_to(source):
        return None
    relative = path.relative_to(source)
    if relative.suffix != ".rs" or relative.parts[:3] not in (
        ("crates", "sky", "src"), ("crates", "sky", "tests")
    ):
        return None
    if not path.is_file():
        raise ValueError(f"LLVM recorded a missing repository source file: {relative}")
    return relative.as_posix()


def line_ranges(exported, source):
    if (exported["type"] != "llvm.coverage.json.export"
            or exported["version"].split(".", 1)[0] not in {"2", "3"}):
        raise ValueError("Unexpected llvm-cov JSON format")
    paths = {}
    for data in exported["data"]:
        for file in data["files"]:
            relative = source_file(file["filename"], source)
            if relative is None:
                continue
            segments = file["segments"]
            if any(len(segment) != 6 for segment in segments):
                raise ValueError("Unexpected LLVM coverage segment")
            for start, stop in pairwise(segments):
                line, column, count, has_count, _, gap = start
                end_line, end_column = stop[:2]
                if (line, column) > (end_line, end_column):
                    raise ValueError("Unsorted LLVM coverage segments")
                if not has_count or not count or gap or start[:2] == stop[:2]:
                    continue
                # The end coordinate belongs to the next segment. An end at
                # column one excludes the entire final line from this range.
                end = end_line - (end_column == 1)
                if line <= end:
                    paths.setdefault(relative, []).append((line, end))
    for name, ranges in paths.items():
        merged = []
        for first, last in sorted(ranges):
            if merged and first <= merged[-1][1] + 1:
                merged[-1][1] = max(last, merged[-1][1])
            else:
                merged.append([first, last])
        paths[name] = merged
    return paths


def capture(test, source, env, scratch, log, timeout):
    # Rust children with a cleared environment can fall back to a profile in
    # their working directory. Recover such files from the extracted source
    # before the next test can contribute another profile there.
    before = set(source.rglob("default_*.profraw"))
    log.write(f"{test.binary_id}::{test.name}\n")
    log.flush()
    test_env = dict(env, LLVM_PROFILE_FILE=str(scratch / "profile-%m-%p.profraw"))
    pid, code, output = capture_case(test, test_env, timeout)
    log.write(output.decode("utf-8", errors="replace"))
    ran_one = re.search(rb"^test result: ok\. 1 passed; 0 failed; 0 ignored;", output, re.MULTILINE)
    if code or not ran_one or b"LLVM Profile Error" in output:
        raise RuntimeError(f"Coverage execution failed for {test.binary_id}::{test.name}")
    if not any(scratch.glob(f"profile-*-{pid}.profraw")):
        raise RuntimeError(f"The test process produced no LLVM profile: {test.binary_id}::{test.name}")
    escaped = sorted(set(source.rglob("default_*.profraw")) - before)
    for number, path in enumerate(escaped):
        path.replace(scratch / f"child-{number}.profraw")
    return sorted(scratch.glob("*.profraw"))


def collect(cargo, flags, source, env, job, commit, platform):
    if platform != "linux-x86_64":
        raise ValueError("The per-test coverage pilot only indexes Linux x86_64")
    source = Path(source).resolve(strict=True)
    job = Path(job).resolve(strict=True)
    profdata, cov = llvm_tools(source, env)
    configured_flags = env.get("CARGO_ENCODED_RUSTFLAGS")
    rustflags = (configured_flags.split("\x1f") if configured_flags is not None
                 else env.get("RUSTFLAGS", "").split())
    rustflags = [flag for flag in rustflags if flag]
    rustflags.extend(("-C", "instrument-coverage"))
    coverage_env = dict(
        env, CARGO_ENCODED_RUSTFLAGS="\x1f".join(rustflags),
        CARGO_TARGET_DIR=str(Path(env["CARGO_TARGET_DIR"]) / "coverage"),
    )
    compilation = compile_tests(cargo, flags, source, coverage_env, job / "coverage-build.log")
    # Keep normal binaries as well as the current harness in the coverage
    # export, so a test that starts sky-rs includes its child's execution.
    child_objects = sorted(set(compilation.objects) - set(compilation.binaries.values()))
    deadline = time.monotonic() + INDEX_SECONDS
    coverage = {}
    with tempfile.TemporaryDirectory(prefix="coverage-", dir=job) as directory:
        root = Path(directory)
        enumeration_env = dict(coverage_env, LLVM_PROFILE_FILE=str(root / "list-%m-%p.profraw"))
        tests = list_tests(compilation, source, enumeration_env)
        if not tests:
            raise RuntimeError("No Rust tests were enumerated for coverage")
        with (job / "coverage.log").open("w", encoding="utf-8") as log:
            for key, test in sorted(tests.items()):
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    raise RuntimeError("Per-test coverage collection exceeded its time budget")
                with tempfile.TemporaryDirectory(dir=root) as test_directory:
                    scratch = Path(test_directory)
                    raw = capture(test, source, coverage_env, scratch, log, min(120, remaining))
                    profile = scratch / "merged.profdata"
                    run_tool([profdata, "merge", "-sparse", "-o", profile, *raw],
                             source, coverage_env, log, 45)
                    objects = [argument for path in child_objects for argument in ("-object", path)]
                    exported = run_tool(
                        [cov, "export", "-skip-functions", "-skip-expansions", "-check-binary-ids",
                         "-instr-profile", profile, test.path, *objects],
                        source, coverage_env, log, 90,
                    )
                    try:
                        coverage[key] = line_ranges(json.loads(exported), source)
                    except (KeyError, TypeError, AttributeError) as error:
                        raise ValueError(f"Invalid LLVM coverage JSON for {key}") from error
                    if not coverage[key]:
                        raise RuntimeError(f"No recorded Rust source lines for {key}")
    destination = job / INDEX_NAME
    temp = job / (INDEX_NAME + ".tmp")
    try:
        with gzip.open(temp, "xt", encoding="utf-8") as stream:
            json.dump({"version": 1, "commit": commit, "platform": platform, "tests": coverage}, stream)
        temp.replace(destination)
    finally:
        temp.unlink(missing_ok=True)
    return destination
