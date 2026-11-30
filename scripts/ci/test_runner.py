"""Compile Rust test harnesses once and run individual libtest cases."""

from concurrent.futures import ThreadPoolExecutor, as_completed
from dataclasses import dataclass
import json
import os
from pathlib import Path
import re
import signal
import subprocess
import time


@dataclass(frozen=True)
class Compilation:
    binaries: dict[str, Path]
    objects: tuple[Path, ...]


@dataclass(frozen=True)
class RustTest:
    binary_id: str
    path: Path
    name: str
    cwd: Path

    @property
    def argv(self):
        return (str(self.path), "--exact", self.name)


def compile_tests(cargo, flags, source, env, log):
    source = Path(source).resolve()
    manifest = source / "crates" / "sky" / "Cargo.toml"
    binaries = {}
    objects = set()
    argv = [str(cargo), "test", *flags, "--no-run", "--message-format=json"]
    with Path(log).open("w", encoding="utf-8") as output:
        process = subprocess.run(
            argv, cwd=source, env=env, stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE, stderr=output, encoding="utf-8", errors="replace",
            timeout=1800, check=False,
        )
        for line in process.stdout.splitlines():
            try:
                message = json.loads(line)
            except json.JSONDecodeError:
                print(line, file=output)
                continue
            if not isinstance(message, dict):
                continue
            if message.get("reason") == "compiler-message":
                print(message["message"].get("rendered") or "", end="", file=output)
            elif (message.get("reason") == "compiler-artifact"
                  and message.get("executable")
                  and Path(message.get("manifest_path", "")).resolve() == manifest):
                path = Path(message["executable"]).resolve(strict=True)
                objects.add(path)
                if message["profile"]["test"]:
                    target = message["target"]
                    binary_id = f"{'+'.join(target['kind'])}:{target['name']}"
                    if binaries.setdefault(binary_id, path) != path:
                        raise RuntimeError(f"Ambiguous Cargo test executable for {binary_id}")
        process.check_returncode()
        if not binaries:
            raise RuntimeError("Cargo produced no Sky test harnesses")
        for binary_id, path in sorted(binaries.items()):
            print(f"{binary_id}: {path}", file=output)
    return Compilation(binaries, tuple(sorted(objects)))


def libtest_names(path, cwd, env, *options):
    output = subprocess.check_output(
        [str(path), "--list", "--format", "terse", *options], cwd=cwd,
        env=env, encoding="utf-8", stdin=subprocess.DEVNULL, timeout=60,
    )
    names = set()
    for line in output.splitlines():
        if line.endswith(": test"):
            names.add(line.removesuffix(": test"))
        elif line and not line.endswith(": benchmark"):
            raise RuntimeError(f"Unexpected test list output from {path}: {line}")
    return names


def list_tests(compilation, source, env):
    cwd = Path(source).resolve() / "crates" / "sky"
    tests = {}
    for binary_id, path in sorted(compilation.binaries.items()):
        names = libtest_names(path, cwd, env)
        ignored = libtest_names(path, cwd, env, "--ignored") if names else set()
        if not ignored <= names:
            raise RuntimeError(f"Ignored tests missing from full list for {binary_id}")
        for name in sorted(names - ignored):
            tests[f"{binary_id}::{name}"] = RustTest(binary_id, path, name, cwd)
    if not tests:
        raise RuntimeError("Sky test harnesses contain no runnable tests")
    return tests


def capture_case(test, env, timeout):
    group = os.name == "posix"
    with subprocess.Popen(
        test.argv, cwd=test.cwd, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT, start_new_session=group,
    ) as process:
        try:
            output, _ = process.communicate(timeout=timeout)
        except subprocess.TimeoutExpired:
            if group:
                # Integration tests can start a model worker or a CLI child.
                try:
                    os.killpg(process.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
            else:
                process.kill()
            process.wait()
            raise
        return process.pid, process.returncode, output


def run_test(test, env, timeout):
    started = time.monotonic()
    _, code, raw = capture_case(test, env, timeout)
    output = raw.decode("utf-8", errors="replace")
    passed = code == 0 and bool(
        re.search(r"^test result: ok\. 1 passed; 0 failed; 0 ignored;", output, re.MULTILINE)
    )
    return passed, time.monotonic() - started, output


def run_tests(tests, source, env, log, workers=2):
    if not tests:
        raise ValueError("Selected Rust test list is empty")
    if type(workers) is not int or not 1 <= workers <= 16:
        raise ValueError("Expected 1 to 16 Rust test workers")
    cwd = Path(source).resolve() / "crates" / "sky"
    for key, test in tests.items():
        if key != f"{test.binary_id}::{test.name}" or test.cwd != cwd:
            raise ValueError(f"Invalid Rust test selection: {key}")
    deadline = time.monotonic() + 1800

    def execute(test):
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            return False, 0, "Rust test execution deadline exceeded before launch"
        return run_test(test, env, remaining)

    failed = []
    with Path(log).open("w", encoding="utf-8") as output, ThreadPoolExecutor(workers) as pool:
        print(f"Running {len(tests)} exact Rust tests with up to {workers} workers", file=output)
        futures = {pool.submit(execute, test): key for key, test in tests.items()}
        for future in as_completed(futures):
            key = futures[future]
            try:
                passed, seconds, details = future.result()
            except (OSError, subprocess.SubprocessError) as error:
                passed, seconds, details = False, 0, str(error)
            print(f"\n{key} {'passed' if passed else 'FAILED'} ({seconds:.2f}s)", file=output)
            print(details, file=output, flush=True)
            if not passed:
                failed.append(key)
    if failed:
        raise RuntimeError(f"{len(failed)} selected Rust tests failed; see {log}")
