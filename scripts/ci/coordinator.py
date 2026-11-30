#!/usr/bin/env python3
"""Run the trusted Sky integration commit on three owned machines and post GitHub statuses."""
import argparse
import base64
from concurrent.futures import ThreadPoolExecutor, as_completed
import fcntl
import hashlib
import json
import os
from pathlib import Path
import re
import shlex
import subprocess
import sys
import tarfile
import time

REPO = "teo-nex/Sky"
SHA = re.compile(r"[0-9a-f]{40}")
PLATFORMS = ("linux-x86_64", "windows-x86_64", "macos-arm64")
CHUNK = 1024 * 1024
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


def check_receipt(result, commit, platform, source_digest, mode):
    if (result.get("commit"), result.get("platform"), result.get("source_sha256")) != (
            commit, platform, source_digest):
        raise RuntimeError("Runner receipt does not match the scheduled snapshot")
    reported_mode = result.get("mode")
    if reported_mode is not None and reported_mode != mode:
        raise RuntimeError("Runner receipt does not match the scheduled mode")
    if mode == "index" and reported_mode != "index":
        raise RuntimeError("Runner did not report coverage indexing")
    if type(result.get("passed")) is not bool:
        raise RuntimeError("Runner receipt is missing its outcome")
    if result["passed"] and mode != "index":
        # Older reviewed snapshots always used release builds.
        profile = "ci" if reported_mode == "integration" else "release"
        prefix = "sky-ci-native" if profile == "ci" else "sky-native"
        actual_profile = "release" if reported_mode is None else result.get("build_profile")
        if (actual_profile != profile
                or result.get("archive") != f"{prefix}-{result.get('version')}-{platform}.tar.gz"):
            raise RuntimeError("Runner archive does not match the scheduled build profile")


def dispatch(name, lane, archive, commit, job, mode, selection=None, select_only=False):
    output = job / name
    output.mkdir(exist_ok=True)
    marker = output / "receipt.json"
    download = output / "evidence.tar.gz"
    source_digest = sha256(archive)
    if marker.is_file():
        result = json.loads(marker.read_text(encoding="utf-8"))
        check_receipt(result, commit, name, source_digest, mode)
        if not download.is_file():
            raise RuntimeError("Cached runner receipt has no evidence archive")
        return result
    args = {k: lane[k] for k in ("cargo", "target", "image") if k in lane}
    args.update(platform=name, commit=commit, source_size=archive.stat().st_size,
                source_sha256=source_digest, mode=mode)
    if selection:
        args.update(selection=selection, select_only=select_only)
    code = (HERE / "worker.py").read_text(encoding="utf-8") + "\nmain(" + repr(args) + ")\n"
    blob = base64.b64encode(code.encode()).decode("ascii")
    loader = f"import base64;exec(base64.b64decode('{blob}'))"
    if lane.get("ssh"):
        argv = [*lane["ssh"], f'{lane["python"]} -I -B -c "{loader}"']
    else:
        argv = [lane["python"], "-I", "-B", "-c", loader]
    temp = download.with_suffix(".tmp")
    with archive.open("rb") as source, (output / "transport.log").open("ab") as errors:
        with subprocess.Popen(argv, stdin=source, stdout=subprocess.PIPE, stderr=errors) as proc:
            try:
                payload = proc.stdout.readline(8192)
                if not payload:
                    raise RuntimeError("Runner returned no receipt. See transport.log")
                result = json.loads(payload)
                check_receipt(result, commit, name, source_digest, mode)
                remaining = result["evidence_size"]
                if not isinstance(remaining, int) or not 1 <= remaining <= 64 * CHUNK:
                    raise RuntimeError("Invalid evidence size")
                with temp.open("wb") as stream:
                    while remaining:
                        block = proc.stdout.read(min(remaining, CHUNK))
                        if not block:
                            raise RuntimeError("Truncated runner evidence")
                        stream.write(block)
                        remaining -= len(block)
                if proc.stdout.read(1) or proc.wait(timeout=30) != 0:
                    raise RuntimeError("Unexpected runner protocol or exit status")
            except BaseException:
                proc.kill()
                raise
    if sha256(temp) != result["evidence_sha256"]:
        raise RuntimeError("Runner evidence digest mismatch")
    with tarfile.open(temp) as packed:
        receipt = json.load(packed.extractfile("receipt.json"))
        if any(result[key] != value for key, value in receipt.items()):
            raise RuntimeError("Streamed receipt and archive disagree")
        if result["passed"]:
            item = "coverage_index" if mode == "index" else "archive"
            artifact = packed.getmember(result[item])
            if not artifact.isfile():
                raise RuntimeError("CI artifact is not a regular file")
            with packed.extractfile(artifact) as stream:
                if hashlib.file_digest(stream, "sha256").hexdigest() != result[f"{item}_sha256"]:
                    raise RuntimeError("CI artifact digest mismatch")
    temp.replace(download)
    save(marker, result)
    return result


def plan_tests(config, state, job, commit, baseline):
    """Use evidence indexed for a trusted ancestor. Uncertain changes run the full suite."""
    bundle = state / "indexes" / baseline / "linux-x86_64" / "evidence.tar.gz"
    if baseline == commit or not bundle.is_file():
        return None
    try:
        ancestor = github(config, f"repos/{REPO}/compare/{baseline}...{commit}",
                          "--jq", ".merge_base_commit.sha")
        if ancestor != baseline:
            return None
        git = [config["git"], "--git-dir", str(state / "mirror.git")]
        changed = subprocess.check_output(
            [*git, "diff", "--no-renames", "--name-only", "-z", baseline, commit, "--"],
            timeout=30,
        )
        # Pilot scope: changing a consumer or a shared contract runs the full suite.
        if changed != b"crates/sky/src/sse.rs\0":
            return None
        diff = subprocess.check_output(
            [*git, "diff", "--no-ext-diff", "--no-textconv", "--no-color", "--no-renames",
             "--unified=0", "--inter-hunk-context=0", "--src-prefix=a/", "--dst-prefix=b/",
             baseline, commit, "--"], encoding="utf-8", timeout=30,
        )
        index = job / "baseline-coverage.json.gz"
        with tarfile.open(bundle) as packed:
            receipt = json.load(packed.extractfile("receipt.json"))
            member = packed.getmember("coverage-index.json.gz")
            if (not receipt["passed"] or receipt["commit"] != baseline
                    or receipt["platform"] != "linux-x86_64" or receipt.get("mode") != "index"
                    or not member.isfile()
                    or member.size > 64 * CHUNK):
                return None
            with packed.extractfile(member) as stream:
                data = stream.read()
            if hashlib.sha256(data).hexdigest() != receipt["coverage_index_sha256"]:
                return None
        index.write_bytes(data)
        from test_selection import select_tests
        selected = select_tests(index, baseline, "linux-x86_64", diff)
        # The unmodified worker protocol carries dispatch options in an SSH command.
        return selected if selected and len(json.dumps(selected)) <= 12 * 1024 else None
    except (OSError, KeyError, ValueError, tarfile.TarError, subprocess.SubprocessError) as error:
        emit(f"Coverage selection unavailable: {error}")
        return None


def run(config, state, args):
    commit = args.ref or github(config, f"repos/{REPO}/branches/dev%2Fmain", "--jq", ".commit.sha")
    if SHA.fullmatch(commit) is None:
        raise ValueError("Expected a complete 40-character commit SHA")
    store = {"index": "indexes", "release": "releases", "integration": "jobs"}[args.mode]
    platforms = PLATFORMS[:1] if args.mode == "index" else PLATFORMS
    status = "ci/sky/release" if args.mode == "release" else "ci/sky"
    job = state / store / commit
    if args.coverage_base:
        experiment = "selected" if args.select_tests else "shadow"
        job = state / experiment / commit / args.coverage_base
        status = "ci/sky/" + experiment

    def publish(context, status_value, description):
        if args.mode != "index":
            post(config, commit, job, context, status_value, description)

    job.mkdir(parents=True, exist_ok=True)
    if not args.coverage_base and (job / "complete.json").is_file() and not args.retry:
        return json.loads((job / "complete.json").read_text(encoding="utf-8"))["passed"]
    try:
        archive = snapshot(config, state, job, commit)
    except (OSError, RuntimeError, subprocess.SubprocessError) as error:
        emit(f"Source snapshot failed: {error}")
        publish(status, "error", "Could not prepare the requested source snapshot")
        return False
    selection = plan_tests(config, state, job, commit, args.coverage_base) if args.coverage_base else None
    lane_jobs = {name: job for name in platforms}
    complete = job / "complete.json"
    if selection:
        digest = hashlib.sha256(json.dumps(selection, sort_keys=True).encode()).hexdigest()
        plan_job = job / "plans" / digest
        plan_job.mkdir(parents=True, exist_ok=True)
        lane_jobs["linux-x86_64"] = plan_job
        complete = plan_job / "complete.json"
    if args.retry:
        # Keep prior evidence and only restart failed or interrupted lanes.
        for name in platforms:
            lane = lane_jobs[name] / name
            receipt = lane / "receipt.json"
            previous = json.loads(receipt.read_text(encoding="utf-8")) if receipt.is_file() else {}
            if lane.is_dir() and (
                not previous.get("passed") or not (lane / "evidence.tar.gz").is_file()
                or (selection and name == "linux-x86_64" and previous.get("test_mode") == "full")
            ):
                lane.rename(lane.with_name(f"{name}-attempt-{time.time_ns()}"))
        complete.unlink(missing_ok=True)
    emit(f"Sky CI {args.mode} {commit}")
    if not complete.is_file():
        publish(status, "pending", "Building and testing three native platforms")
    if args.coverage_base:
        if selection:
            emit(f"Linux test selection: {len(selection['tests'])} cases")
        else:
            emit("Linux test selection unavailable for this diff; running the full suite")
    results = {}
    interrupted = False
    with ThreadPoolExecutor(max_workers=len(platforms)) as pool:
        futures = {}
        for name in platforms:
            if not (lane_jobs[name] / name / "receipt.json").is_file():
                publish(status + "/" + name, "pending", "Native build and installed smoke")
            tests = selection if name == "linux-x86_64" else None
            futures[pool.submit(dispatch, name, config["lanes"][name], archive, commit, lane_jobs[name],
                                args.mode, tests, args.select_tests)] = name
        for future in as_completed(futures):
            name = futures[future]
            try:
                receipt = future.result()
                results[name] = receipt
                phase = receipt["phase"]
                ok = receipt["passed"]
                detail = "Rust tests and installed MCP smoke passed"
                if receipt.get("test_mode") == "selected":
                    detail = "Selected Rust tests and installed MCP smoke passed"
                publish(status + "/" + name, "success" if ok else "failure",
                        detail if ok else f"Native CI failed during {phase}")
                emit(f"{name} {phase} {receipt['seconds']}s")
            except (OSError, KeyError, RuntimeError, ValueError, tarfile.TarError, subprocess.SubprocessError) as error:
                interrupted = True
                emit(f"{name}: {error}")
                publish(status + "/" + name, "error", "Runner unavailable or evidence transport failed")
    if interrupted:
        publish(status, "error", "CI runner or evidence transport interrupted")
        return False
    passed = all(result["passed"] for result in results.values())
    publish(status, "success" if passed else "failure",
            "Linux, Windows and macOS passed" if passed else "One or more native builds failed")
    save(complete, {"commit": commit, "passed": passed, "platforms": results})
    return passed


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--config", type=Path, required=True)
    parser.add_argument("--ref", help="Run an explicitly reviewed GitHub commit")
    parser.add_argument("--retry", action="store_true", help="Retry failed lanes and retain earlier evidence")
    parser.add_argument("--mode", choices=("integration", "release", "index"), default="integration")
    parser.add_argument("--coverage-base", help="Compare against a Linux per-test index for this SHA")
    parser.add_argument("--select-tests", action="store_true",
                        help="Use the selected cases instead of comparing them with the full Linux suite")
    args = parser.parse_args()
    if args.mode != "integration" and not args.ref:
        parser.error("Release validation and coverage indexing require an explicit --ref")
    if args.coverage_base and (args.mode != "integration" or not SHA.fullmatch(args.coverage_base)):
        parser.error("--coverage-base requires integration mode and a full Git SHA")
    if args.select_tests and not args.coverage_base:
        parser.error("--select-tests requires --coverage-base")
    sys.path.insert(0, str(HERE))
    os.umask(0o077)
    config = json.loads(args.config.read_text(encoding="utf-8"))
    state = Path(config["state"]).expanduser().resolve()
    state.mkdir(parents=True, exist_ok=True)
    with (state / "lock").open("a") as handle:
        try:
            fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            emit("A CI invocation already owns the scheduler lock")
            return 75 if args.ref or args.retry or args.coverage_base else 0
        return 0 if run(config, state, args) else 1


if __name__ == "__main__":
    sys.exit(main())
