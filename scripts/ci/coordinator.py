#!/usr/bin/env python3
"""Run the trusted Sky integration commit on three owned machines and post GitHub statuses."""
import argparse
import base64
from concurrent.futures import ThreadPoolExecutor, as_completed
import fcntl
import hashlib
import io
import json
import os
from pathlib import Path
import re
import selectors
import shlex
import signal
import subprocess
import sys
import tarfile
import time

REPO = "teo-nex/Sky"
SHA = re.compile(r"[0-9a-f]{40}")
PLATFORMS = ("linux-x86_64", "windows-x86_64", "macos-arm64")
CHUNK = 1024 * 1024
TRANSPORT_SECONDS = 75 * 60  # Worker build budget is 4050s; allow time for both transfers.
HERE = Path(__file__).resolve().parent


def emit(message):
    print(time.strftime("%Y-%m-%dT%H:%M:%S%z"), message, flush=True)


def save(path, data):
    temp = path.with_suffix(".tmp")
    temp.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")
    temp.replace(path)


def sha256(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def github(config, endpoint, *argv):
    return subprocess.check_output([config["gh"], "api", endpoint, *argv],
                                   text=True, timeout=35).strip()


def post(config, commit, job, context, state, description):
    record = job / (context.replace("/", "-") + "-status.json")
    data = {"state": state, "description": description[:140]}
    if record.is_file() and json.loads(record.read_text(encoding="utf-8")) == data:
        return
    github(config, f"repos/{REPO}/statuses/{commit}", "--method", "POST",
           "-f", f"state={state}", "-f", f"context={context}", "-f", f"description={data['description']}")
    save(record, data)


def snapshot(config, state, job, commit):
    path = job / "source.tar"
    if path.is_file():
        return path
    git = config["git"]
    repo = state / "mirror.git"
    if not repo.is_dir():
        subprocess.run([git, "init", "--bare", str(repo)], check=True, stdout=subprocess.DEVNULL)
    helper = "credential.helper=!" + shlex.quote(config["gh"]) + " auth git-credential"
    env = dict(os.environ, GIT_TERMINAL_PROMPT="0")
    subprocess.run([git, "--git-dir", str(repo), "-c", "credential.helper=", "-c", helper,
                    "fetch", "--no-tags", "--depth=1", f"https://github.com/{REPO}.git", commit],
                   check=True, env=env, timeout=120)
    fetched = subprocess.check_output([git, "--git-dir", str(repo), "rev-parse", "FETCH_HEAD"],
                                      text=True, timeout=10).strip()
    if fetched != commit:
        raise RuntimeError("Fetched commit differs from the requested GitHub SHA")
    temp = path.with_suffix(".tmp")
    subprocess.run([git, "--git-dir", str(repo), "archive", "--format=tar", "-o", str(temp), commit],
                   check=True, timeout=40)
    temp.replace(path)
    return path


def time_left(deadline):
    left = deadline - time.monotonic()
    if left <= 0:
        raise TimeoutError("Runner transport deadline exceeded")
    return left


class TransportReader(io.RawIOBase):
    """Wait for each OS pipe read only until the original dispatch deadline."""

    def __init__(self, pipe, deadline):
        self.pipe = pipe
        self.deadline = deadline
        self.selector = selectors.DefaultSelector()
        self.selector.register(pipe, selectors.EVENT_READ)

    def readable(self):
        return True

    def readinto(self, buffer):
        if not self.selector.select(time_left(self.deadline)):
            raise TimeoutError("Runner transport deadline exceeded")
        return self.pipe.readinto(buffer)

    def close(self):
        self.selector.close()
        super().close()


def cached_receipt(job, name, commit):
    marker = job / name / "receipt.json"
    evidence = marker.with_name("evidence.tar.gz")
    try:
        receipt = json.loads(marker.read_text(encoding="utf-8"))
        if (receipt["commit"] == commit and receipt["platform"] == name
                and evidence.stat().st_size == receipt["evidence_size"]
                and sha256(evidence) == receipt["evidence_sha256"]):
            return receipt
    except (OSError, ValueError, KeyError, TypeError):
        pass
    return None


def dispatch(name, lane, archive, commit, job):
    output = job / name
    output.mkdir(exist_ok=True)
    marker = output / "receipt.json"
    cached = cached_receipt(job, name, commit)
    if cached is not None:
        return cached
    args = {k: lane[k] for k in ("root", "cargo", "target", "image") if k in lane}
    args.update(platform=name, commit=commit, source_size=archive.stat().st_size,
                source_sha256=sha256(archive))
    code = (HERE / "worker.py").read_text(encoding="utf-8") + "\nmain(" + repr(args) + ")\n"
    blob = base64.b64encode(code.encode()).decode("ascii")
    loader = f"import base64;exec(base64.b64decode('{blob}'))"
    if lane.get("ssh"):
        argv = [*lane["ssh"], f'{lane["python"]} -I -B -c "{loader}"']
    else:
        argv = [lane["python"], "-I", "-B", "-c", loader]
    download = output / "evidence.tar.gz"
    temp = download.with_suffix(".tmp")
    with archive.open("rb") as source, (output / "transport.log").open("ab") as errors:
        deadline = time.monotonic() + TRANSPORT_SECONDS
        with subprocess.Popen(argv, stdin=source, stdout=subprocess.PIPE, stderr=errors,
                              bufsize=0, start_new_session=True) as proc:
            try:
                with io.BufferedReader(TransportReader(proc.stdout, deadline)) as response:
                    payload = response.readline(8192)
                    if not payload:
                        raise RuntimeError("Runner returned no receipt. See transport.log")
                    if not payload.endswith(b"\n"):
                        raise RuntimeError("Invalid or oversized runner receipt")
                    result = json.loads(payload)
                    if (result["commit"], result["platform"], result["source_sha256"]) != (commit, name, args["source_sha256"]):
                        raise RuntimeError("Runner receipt does not match the scheduled snapshot")
                    remaining = result["evidence_size"]
                    if not isinstance(remaining, int) or not 1 <= remaining <= 64 * CHUNK:
                        raise RuntimeError("Invalid evidence size")
                    with temp.open("wb") as stream:
                        while remaining:
                            block = response.read(min(remaining, CHUNK))
                            if not block:
                                raise RuntimeError("Truncated runner evidence")
                            stream.write(block)
                            remaining -= len(block)
                    if response.read(1):
                        raise RuntimeError("Unexpected data after runner evidence")
                    try:
                        status = proc.wait(timeout=min(30, time_left(deadline)))
                    except subprocess.TimeoutExpired as error:
                        raise TimeoutError("Runner did not exit before its deadline") from error
                    if status != 0:
                        raise RuntimeError("Unexpected runner exit status")
            except BaseException:
                try:
                    os.killpg(proc.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                temp.unlink(missing_ok=True)
                raise
    if sha256(temp) != result["evidence_sha256"]:
        raise RuntimeError("Runner evidence digest mismatch")
    with tarfile.open(temp) as packed:
        receipt = json.load(packed.extractfile("receipt.json"))
        if any(result[key] != value for key, value in receipt.items()):
            raise RuntimeError("Streamed receipt and archive disagree")
        if result["passed"]:
            binary_archive = packed.getmember(result["archive"])
            with packed.extractfile(binary_archive) as stream:
                if hashlib.file_digest(stream, "sha256").hexdigest() != result["archive_sha256"]:
                    raise RuntimeError("Built archive digest mismatch")
    temp.replace(download)
    save(marker, result)
    return result


def run(config, state, args):
    commit = args.ref or github(config, f"repos/{REPO}/branches/dev%2Fmain", "--jq", ".commit.sha")
    if SHA.fullmatch(commit) is None:
        raise ValueError("Expected a complete 40-character commit SHA")
    job = state / "jobs" / commit
    job.mkdir(parents=True, exist_ok=True)
    if (job / "complete.json").is_file() and not args.retry:
        cached = [cached_receipt(job, name, commit) for name in PLATFORMS]
        if all(r is not None for r in cached):
            return all(r["passed"] for r in cached)
    if args.retry or (job / "complete.json").exists():
        for name in PLATFORMS:
            lane = job / name
            receipt = cached_receipt(job, name, commit)
            if lane.is_dir() and (receipt is None or (args.retry and not receipt["passed"])):
                lane.rename(job / f"{name}-attempt-{time.time_ns()}")
        (job / "complete.json").unlink(missing_ok=True)
    emit(f"Sky CI {commit}")
    post(config, commit, job, "ci/sky", "pending", "Building and testing three native platforms")
    try:
        archive = snapshot(config, state, job, commit)
    except (OSError, RuntimeError, subprocess.SubprocessError) as error:
        save(job / f"snapshot-error-{time.time_ns()}.json",
             {"commit": commit, "phase": "snapshot", "error": str(error)})
        post(config, commit, job, "ci/sky", "error", "Could not prepare the CI source snapshot")
        emit(f"Source snapshot failed: {error}")
        return False
    results = {}
    interrupted = False
    with ThreadPoolExecutor(max_workers=3) as pool:
        futures = {}
        for name in PLATFORMS:
            if not (job / name / "receipt.json").is_file():
                post(config, commit, job, "ci/sky/" + name, "pending", "Native build and installed smoke")
            futures[pool.submit(dispatch, name, config["lanes"][name], archive, commit, job)] = name
        for future in as_completed(futures):
            name = futures[future]
            try:
                receipt = future.result()
                results[name] = receipt
                phase = receipt["phase"]
                ok = receipt["passed"]
                post(config, commit, job, "ci/sky/" + name, "success" if ok else "failure",
                     "Rust tests and installed MCP smoke passed" if ok else f"Native CI failed during {phase}")
                emit(f"{name} {phase} {receipt['seconds']}s")
            except (OSError, RuntimeError, ValueError, subprocess.SubprocessError) as error:
                interrupted = True
                emit(f"{name}: {error}")
                post(config, commit, job, "ci/sky/" + name, "error", "Runner unavailable or evidence transport failed")
    if interrupted:
        post(config, commit, job, "ci/sky", "error", "CI runner or evidence transport interrupted")
        return False
    passed = all(result["passed"] for result in results.values())
    post(config, commit, job, "ci/sky", "success" if passed else "failure",
         "Linux, Windows and macOS passed" if passed else "One or more native builds failed")
    save(job / "complete.json", {"commit": commit, "passed": passed, "platforms": results})
    return passed


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--config", type=Path, required=True)
    parser.add_argument("--ref", help="Run an explicitly reviewed GitHub commit")
    parser.add_argument("--retry", action="store_true", help="Retry failed lanes and retain earlier evidence")
    args = parser.parse_args()
    os.umask(0o077)
    config = json.loads(args.config.read_text(encoding="utf-8"))
    state = Path(config["state"]).expanduser().resolve()
    state.mkdir(parents=True, exist_ok=True)
    with (state / "lock").open("a") as handle:
        try:
            fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            emit("A CI invocation already owns the scheduler lock")
            return 0
        return 0 if run(config, state, args) else 1


if __name__ == "__main__":
    sys.exit(main())
