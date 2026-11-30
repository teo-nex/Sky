"""Build and smoke-test the standalone Sky release on a native runner."""
import argparse
from contextlib import contextmanager, nullcontext
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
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


@contextmanager
def phase(result, name):
    result["phase"] = name
    started = time.monotonic()
    try:
        yield
    finally:
        result.setdefault("timings", {})[name] = round(time.monotonic() - started, 2)


def source_tests(cargo, flags, source, env, job, result, selection_path, select_only):
    plan = json.loads(selection_path.read_text(encoding="utf-8")) if selection_path else None
    selection = plan["tests"] if plan else []
    with phase(result, "test-compile"):
        if selection:
            from test_runner import compile_tests, list_tests
            from test_selection import inventory_sha256
            compilation = compile_tests(cargo, flags, source, env, job / "test-compile.log")
            try:
                available = list_tests(compilation, source, env)
            except (OSError, RuntimeError, subprocess.SubprocessError) as error:
                result["selection_fallback"] = f"Could not list current tests: {error}"
                selection = []
            else:
                if (inventory_sha256(available) != plan["inventory_sha256"]
                        or not all(name in available for name in selection)):
                    result["selection_fallback"] = "Current Rust test inventory differs from the baseline"
                    selection = []
        else:
            run_logged([str(cargo), "test", *flags, "--no-run"], source, env,
                       job / "test-compile.log", timeout=1800)

    result["test_mode"] = ("selected" if select_only else "shadow") if selection else "full"
    selected_failure = None
    if selection:
        from test_runner import run_tests
        result["selected_test_count"] = len(selection)
        try:
            with phase(result, "selected-tests"):
                run_tests({name: available[name] for name in selection}, source, env,
                          job / "selected-tests.log", workers=2)
            result["selected_tests_passed"] = True
        except (OSError, RuntimeError, subprocess.SubprocessError) as error:
            result["selected_tests_passed"] = False
            selected_failure = error
    if not select_only or not selection:
        with phase(result, "test"):
            try:
                # Cargo reuses the compiled harnesses and still runs doctests.
                run_logged([str(cargo), "test", *flags, "--no-fail-fast"], source, env,
                           job / "test.log", timeout=1800)
                result["full_tests_passed"] = True
            except (OSError, subprocess.SubprocessError):
                result["full_tests_passed"] = False
                raise
    if selected_failure is not None:
        result["phase"] = "selected-tests"
        raise selected_failure


@contextmanager
def windows_test_runtime(source, target, image, env):
    # The Windows beta integration tests locate their pinned helper relative to
    # the Cargo test executable. The standalone package smoke is separate.
    beta = source / "beta"
    sys.path.insert(0, str(beta / "runtime"))
    try:
        from image_profile import make_profile
        from oci_windows import DAEMON, discover_docker
    finally:
        sys.path.pop(0)
    docker = discover_docker()
    metadata, = json.loads(subprocess.check_output(
        [str(docker), "--host=" + DAEMON, "image", "inspect", image], env=env, timeout=30
    ))
    if metadata["Id"] != image:
        raise ValueError("Windows test image does not match the pinned image ID")
    debug = target / "debug"
    runs = debug / "runs"
    runs.mkdir(parents=True, exist_ok=True)
    runtime = debug / "runtime"
    runtime.mkdir()
    try:
        # Replace the DACL entirely. Disabling inheritance can leave explicit
        # Administrators, SYSTEM and Owner Rights entries on owned runners.
        acl = """
        $ErrorActionPreference = 'Stop'
        $path = $env:SKY_CI_RUNTIME_PATH
        $sid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
        $acl = Get-Acl -LiteralPath $path
        $acl.SetSecurityDescriptorSddlForm("D:P(A;OICI;FA;;;$sid)", [Security.AccessControl.AccessControlSections]::Access)
        Set-Acl -LiteralPath $path -AclObject $acl
        """
        subprocess.run(["powershell.exe", "-NoProfile", "-NonInteractive", "-Command", acl],
                       env=dict(env, SKY_CI_RUNTIME_PATH=str(runtime)), check=True, timeout=30)
        pinned = beta / "runtime"
        pins = json.loads((pinned / "PINS.json").read_text(encoding="utf-8"))
        for name, digest in pins.items():
            path = pinned / name
            if sha256(path) != digest:
                raise ValueError(f"Windows fixture runtime pin mismatch for {name}")
            shutil.copyfile(path, runtime / name)
        (runtime / "python.path").write_text(str(Path(sys.executable).resolve()) + "\n", encoding="utf-8")
        (runtime / "docker.path").write_text(str(docker) + "\n", encoding="utf-8")
        (runtime / "profile.json").write_text(json.dumps(make_profile(metadata, runs)), encoding="utf-8")
        with tempfile.TemporaryDirectory(prefix="ci-native-", dir=runs) as fixtures:
            yield dict(env, SKY_WINDOWS_NATIVE_TEST_ROOT=fixtures)
    finally:
        shutil.rmtree(runtime)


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
    with phase(result, "toolchain"):
        run_logged([str(cargo), "--version"], source, env, job / "toolchain.log", timeout=30)
    if args.mode == "index":
        from test_coverage import collect
        with phase(result, "coverage"):
            index = collect(cargo, flags, source, env, job, args.commit, args.platform)
            result.update(coverage_index=index.name, coverage_index_sha256=sha256(index))
        result["phase"] = "passed"
        return
    runtime = (windows_test_runtime(source, target, args.image, env)
               if result["platform"] == "windows-x86_64" else nullcontext(env))
    with runtime as test_env:
        source_tests(cargo, flags, source, test_env, job, result, args.selection, args.select_only)
    profile = "ci" if args.mode == "integration" else "release"
    result["build_profile"] = profile
    with phase(result, "build"):
        run_logged([str(cargo), "build", *flags, "--profile", profile, "--bin", "sky-rs"], source, env,
                   job / "build.log", timeout=1800)
    executable = "sky-rs.exe" if result["platform"] == "windows-x86_64" else "sky-rs"
    binary = target / profile / executable
    with phase(result, "package"):
        version = json.loads(subprocess.check_output([str(binary), "--version"], env=env, timeout=20))["version"]
        if not re.fullmatch(r"[0-9A-Za-z.+-]+", version):
            raise ValueError(f"Unexpected version {version!r}")
        digest = sha256(binary)
        sums = job / "SHA256SUMS"
        marker = job / "SOURCE_COMMIT"
        sums.write_text(f"{digest}  {executable}\n", encoding="ascii")
        marker.write_text(result["commit"] + "\n", encoding="ascii")
        package = "sky-ci-native" if profile == "ci" else "sky-native"
        archive = job / f"{package}-{version}-{result['platform']}.tar.gz"
        with tarfile.open(archive, "x:gz") as packed:
            for path in (binary, sums, marker):
                packed.add(path, arcname=path.name)
    with phase(result, "installed-smoke"):
        run_logged(
            [sys.executable, "-I", "-B", str(source / "scripts" / "ci" / "smoke.py"),
             str(job), result["commit"], args.image, archive.name],
            source, env, job / "smoke.log", timeout=250,
        )
    result.update(version=version, archive=archive.name, archive_size=archive.stat().st_size,
                  archive_sha256=sha256(archive),
                  binary_sha256=digest, phase="passed")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--commit", required=True)
    parser.add_argument("--platform", required=True, choices=PLATFORMS.values())
    parser.add_argument("--job", required=True)
    parser.add_argument("--cargo", required=True)
    parser.add_argument("--target", required=True)
    parser.add_argument("--image", default="")
    parser.add_argument("--mode", choices=("integration", "release", "index"), default="integration")
    parser.add_argument("--selection", type=Path)
    parser.add_argument("--select-only", action="store_true")
    args = parser.parse_args()
    job = Path(args.job).resolve(strict=True)
    if not re.fullmatch(r"[0-9a-f]{40}", args.commit):
        parser.error("Expected the full Git SHA")
    if args.mode == "index" and args.platform != "linux-x86_64":
        parser.error("Coverage indexing is currently supported on Linux x86_64")
    if (args.selection or args.select_only) and (args.mode, args.platform) != ("integration", "linux-x86_64"):
        parser.error("Individual test selection is currently supported in Linux integration CI")
    # Isolated Python omits the entrypoint directory. These modules are from
    # the same exact, trusted source archive as native.py.
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    result = {"commit": args.commit, "platform": args.platform, "mode": args.mode,
              "phase": "preflight", "passed": False}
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
