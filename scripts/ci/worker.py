"""Receive a commit snapshot, run native CI, and stream its receipt and evidence."""
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile


def main(config):
    with tempfile.TemporaryDirectory(prefix="sky-ci-") as directory:
        job = Path(directory)
        try:
            run_job(config, job)
        except Exception:
            log = job / "worker.log"
            if log.is_file():
                with log.open("rb") as stream:
                    stream.seek(max(0, log.stat().st_size - 8192))
                    sys.stderr.buffer.write(stream.read())
            raise


def run_job(config, job):
    incoming = job / "source.tar"
    digest = hashlib.sha256()
    remaining = config["source_size"]
    with incoming.open("xb") as stream:
        while remaining:
            block = sys.stdin.buffer.read(min(remaining, 1024 * 1024))
            if not block:
                raise RuntimeError("Truncated snapshot")
            stream.write(block)
            digest.update(block)
            remaining -= len(block)
    if digest.hexdigest() != config["source_sha256"]:
        raise RuntimeError("Source snapshot digest mismatch")
    source = job / "source"
    source.mkdir()
    with tarfile.open(incoming) as bundle:
        bundle.extractall(source, filter="data")
    argv = [sys.executable, "-I", "-B", str(source / "scripts" / "ci" / "native.py"),
            "--job", str(job)]
    for key in ("commit", "platform", "cargo", "target", "image"):
        argv += [f"--{key}", config.get(key, "")]
    mode = config.get("mode", "integration")
    if (source / "scripts" / "ci" / "test_runner.py").is_file():
        argv += ["--mode", mode]
        if config.get("selection"):
            selection = job / "selection.json"
            selection.write_text(json.dumps(config["selection"]), encoding="utf-8")
            argv += ["--selection", str(selection)]
            if config["select_only"]:
                argv.append("--select-only")
    elif mode == "index":
        raise RuntimeError("The indexed commit must include the coverage tooling")
    with (job / "worker.log").open("wb") as stream:
        process = subprocess.run(argv, cwd=source, stdout=stream, stderr=subprocess.STDOUT,
                                 stdin=subprocess.DEVNULL, timeout=14400 if mode == "index" else 7600)
    receipt = json.loads((job / "receipt.json").read_text(encoding="utf-8"))
    if receipt["passed"] != (process.returncode == 0):
        raise RuntimeError("Build receipt and process status disagree")
    receipt.update(source_sha256=config["source_sha256"])
    evidence = job / "evidence.tar.gz"
    with tarfile.open(evidence, "x:gz") as packed:
        for path in sorted(job.iterdir()):
            if path == evidence or not path.is_file() or path == incoming:
                continue
            packed.add(path, arcname=path.name)
    with evidence.open("rb") as stream:
        receipt["evidence_sha256"] = hashlib.file_digest(stream, "sha256").hexdigest()
    receipt["evidence_size"] = evidence.stat().st_size
    print(json.dumps(receipt), flush=True)
    with evidence.open("rb") as stream:
        while block := stream.read(1024 * 1024):
            sys.stdout.buffer.write(block)
    sys.stdout.buffer.flush()
