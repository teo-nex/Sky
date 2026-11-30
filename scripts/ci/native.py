"""Build and smoke-test the standalone Sky release on a native runner."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import subprocess
import sys
import tarfile
import time

PLATFORMS = {
    ("Darwin", "arm64"): "macos-arm64",
    ("Linux", "x86_64"): "linux-x86_64",
    ("Windows", "amd64"): "windows-x86_64",
}


def sha256(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def write_receipt(job, result):
    temp = job / "receipt.tmp"
    temp.write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8")
    temp.replace(job / "receipt.json")


def run_logged(argv, source, environment, logfile, timeout):
    with logfile.open("wb") as stream:
        subprocess.run(argv, cwd=source, env=environment, stdout=stream, stderr=subprocess.STDOUT,
                       check=True, timeout=timeout)


def build(args, result):
    job = Path(args.job).resolve(strict=True)
    source = (job / "source").resolve(strict=True)
    target = Path(args.target).expanduser().resolve()
    # The Windows cargo.exe rustup proxy dispatches by its invocation name.
    cargo = Path(args.cargo).expanduser().absolute()
    if not cargo.is_file():
        raise FileNotFoundError(cargo)
    temp = job / "tmp"
    temp.mkdir()
    env = {
        key: value for key, value in os.environ.items()
        if not key.upper().startswith(("SKY_", "OPENAI_", "ANTHROPIC_", "CODEX_", "GH_"))
        and not key.upper().endswith(("_TOKEN", "_API_KEY"))
    }
    env.update(CARGO_TARGET_DIR=str(target), CARGO_INCREMENTAL="0", TMPDIR=str(temp),
               TMP=str(temp), TEMP=str(temp), CARGO_TERM_COLOR="never")
    env["PATH"] = str(cargo.parent) + os.pathsep + env["PATH"]
    if result["platform"] == "windows-x86_64":
        env["PATH"] = str(Path(sys.executable).parent) + os.pathsep + env["PATH"]
    flags = ["--locked", "--manifest-path", "crates/sky/Cargo.toml",
             "--features", "standalone-client", "-j", "2"]
    for phase, command in (
        ("toolchain", [str(cargo), "--version"]),
        ("test", [str(cargo), "test", *flags, "--no-fail-fast"]),
        ("build", [str(cargo), "build", *flags, "--release", "--bin", "sky-rs"]),
    ):
        result["phase"] = phase
        run_logged(command, source, env, job / (phase + ".log"), timeout=1800)
    executable = "sky-rs.exe" if result["platform"] == "windows-x86_64" else "sky-rs"
    binary = target / "release" / executable
    result["phase"] = "package"
    version = json.loads(subprocess.check_output([str(binary), "--version"], env=env, timeout=20))["version"]
    if not re.fullmatch(r"[0-9A-Za-z.+-]+", version):
        raise ValueError(f"Unexpected version {version!r}")
    digest = sha256(binary)
    sums = job / "SHA256SUMS"
    marker = job / "SOURCE_COMMIT"
    sums.write_text(f"{digest}  {executable}\n", encoding="ascii")
    marker.write_text(result["commit"] + "\n", encoding="ascii")
    archive = job / f"sky-native-{version}-{result['platform']}.tar.gz"
    with tarfile.open(archive, "x:gz") as packed:
        for path in (binary, sums, marker):
            packed.add(path, arcname=path.name)
    result["phase"] = "installed-smoke"
    run_logged(
        [sys.executable, "-I", "-B", str(source / "scripts" / "ci" / "smoke.py"),
         str(job), result["commit"], args.image],
        source, env, job / "smoke.log", timeout=250,
    )
    result.update(version=version, archive=archive.name, archive_sha256=sha256(archive),
                  binary_sha256=digest, phase="passed")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--commit", required=True)
    parser.add_argument("--platform", required=True, choices=PLATFORMS.values())
    parser.add_argument("--job", required=True)
    parser.add_argument("--cargo", required=True)
    parser.add_argument("--target", required=True)
    parser.add_argument("--image", default="")
    args = parser.parse_args()
    job = Path(args.job).resolve(strict=True)
    if not re.fullmatch(r"[0-9a-f]{40}", args.commit):
        parser.error("Expected the full Git SHA")
    result = {"commit": args.commit, "platform": args.platform, "phase": "preflight", "passed": False}
    started = time.monotonic()
    try:
        actual = PLATFORMS.get((platform.system(), platform.machine().lower()))
        if args.platform != actual:
            raise RuntimeError(f"Runner architecture mismatch: expected {args.platform}, got {actual}")
        build(args, result)
        result["passed"] = True
    except (OSError, RuntimeError, ValueError, subprocess.SubprocessError) as error:
        result["error"] = str(error)
    result["seconds"] = round(time.monotonic() - started, 2)
    write_receipt(job, result)
    print(json.dumps(result), flush=True)
    return 0 if result["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
