"""Remap native build paths in Rust release artifacts and verify the packaged executable."""
import argparse
import os
from pathlib import Path
import struct
import subprocess
import sys
import tarfile
import tempfile
import zipfile


def private_prefixes(source, job, target, env):
    roots = ((Path.home(), "home"), (env.get("CARGO_HOME") or Path.home() / ".cargo", "cargo"),
             (env.get("RUSTUP_HOME") or Path.home() / ".rustup", "rustup"),
             (job, "job"), (source, "source"), (target, "target"))
    paths = {}
    for value, name in roots:
        path = (source / Path(value).expanduser()).absolute()
        for alias in (path, path.resolve()):
            if alias == Path(alias.anchor):
                raise ValueError("A private release path must be more specific than a filesystem root")
            paths[str(alias)] = "/__sky__/" + name
    # rustc applies the last matching prefix. Keep nested paths ahead of their parents in priority.
    return dict(sorted(paths.items(), key=lambda item: len(item[0])))


def release_environment(cargo, source, job, env, prefixes):
    # Cargo resolves target-specific and layered config before reporting the exact flags to
    # a build script. Reuse those arguments verbatim, including flags containing spaces.
    with tempfile.TemporaryDirectory(dir=job, prefix="rustflags-") as name:
        probe = Path(name)
        (probe / "Cargo.toml").write_text(
            '[package]\nname="sky_release_flags"\nversion="0.0.0"\nedition="2021"\n'
            '[lib]\npath="lib.rs"\n[workspace]\n', encoding="utf-8")
        (probe / "lib.rs").touch()
        (probe / "build.rs").write_text(
            'fn main() { std::fs::write(std::env::var_os("SKY_CI_FLAGS_FILE").unwrap(), '
            'std::env::var("CARGO_ENCODED_RUSTFLAGS").unwrap()).unwrap(); }\n', encoding="utf-8")
        flags_file = probe / "flags"
        probe_env = dict(env, CARGO_TARGET_DIR=str(probe / "target"), CARGO_BUILD_BUILD_DIR=str(probe / "build"),
                         SKY_CI_FLAGS_FILE=str(flags_file))
        subprocess.run([str(cargo), "check", "--quiet", "--offline", "--release", "--manifest-path",
                        str(probe / "Cargo.toml")], cwd=source, env=probe_env, check=True, timeout=180)
        flags = flags_file.read_bytes().decode("utf-8")
    remaps = ["--remap-path-prefix=" + path + "=" + replacement for path, replacement in prefixes.items()]
    if sys.platform == "darwin":
        # ld can emit absolute OSO debug-map entries for precompiled libstd even with rustc remapping.
        remaps.append("-Clink-arg=-Wl,-S")
    return dict(env, CARGO_ENCODED_RUSTFLAGS="\x1f".join(([flags] if flags else []) + remaps))


def harness_scripts(source):
    names = ("omp-sky-cache.mjs", "sky-responses-ws.mjs", "sky-cache-instructions.mjs", "prepare-review-input.py")
    return [source / "scripts" / name for name in names]


def pack_standalone(archive, paths):
    def public_owner(entry):
        entry.uid = entry.gid = 0
        entry.uname = entry.gname = ""
        return entry

    with tarfile.open(archive, "x:gz") as packed:
        for path in paths:
            packed.add(path, arcname=path.name, filter=public_owner)


def verify_zip_metadata(entry):
    # The beta ZIP writer stores mode bits in external_attr. UNIX extra fields can also store owner IDs.
    extra = entry.extra
    while extra:
        if len(extra) < 4:
            raise ValueError("Malformed release ZIP extra field")
        kind, length = struct.unpack_from("<HH", extra)
        if length > len(extra) - 4:
            raise ValueError("Malformed release ZIP extra field")
        if kind in (0x000d, 0x4453, 0x5855, 0x756e, 0x7855, 0x7875):
            raise ValueError("Release ZIP contains owner metadata")
        extra = extra[4 + length:]


def verify_archive(archive, executable, prefixes):
    def select(names):
        matches = [name for name in names if name == executable or name.endswith("/" + executable)]
        if len(matches) != 1:
            raise ValueError("Expected one native executable in the release archive")
        return matches[0]
    if archive.suffix == ".zip":
        with zipfile.ZipFile(archive) as packed:
            for entry in packed.infolist():
                verify_zip_metadata(entry)
            data = packed.read(select(packed.namelist()))
    else:
        with tarfile.open(archive, "r:gz") as packed:
            for entry in packed.getmembers():
                if entry.uid or entry.gid or entry.uname or entry.gname:
                    raise ValueError("Release tar contains owner metadata")
            data = packed.extractfile(select(packed.getnames())).read()
    # Windows debug records and string literals may use either separator and UTF-16LE.
    if os.name == "nt":
        data = data.lower().replace(b"\\", b"/")
    for path in prefixes:
        needle = path.lower().replace("\\", "/") if os.name == "nt" else path
        if any(needle.encode(encoding) in data for encoding in ("utf-8", "utf-16-le")):
            raise ValueError("Packaged executable contains a private runner path")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="action", required=True)
    commands.add_parser("build").add_argument("cargo_args", nargs=argparse.REMAINDER)
    pack = commands.add_parser("pack")
    pack.add_argument("--harness-scripts", action="store_true")
    pack.add_argument("archive", type=Path)
    pack.add_argument("files", nargs="+", type=Path)
    verify = commands.add_parser("verify")
    verify.add_argument("--binary", default="bin/sky-core.exe" if os.name == "nt" else "bin/sky-core")
    verify.add_argument("archive", type=Path)
    args = parser.parse_args()
    source = Path(__file__).resolve().parents[2]
    job = Path(os.environ["RUNNER_TEMP"]).resolve() / "sky-release-build"
    job.mkdir(exist_ok=True)
    target = source / "crates/sky/target"
    prefixes = private_prefixes(source, job, target, os.environ)
    if args.action == "build":
        env = release_environment("cargo", source, job, os.environ, prefixes)
        cargo_args = args.cargo_args[1:] if args.cargo_args[:1] == ["--"] else args.cargo_args
        subprocess.run(["cargo", "build", *cargo_args], cwd=source, env=env, check=True)
    elif args.action == "pack":
        extras = harness_scripts(source) if args.harness_scripts else []
        pack_standalone(args.archive, [*args.files, *extras])
    elif args.archive.is_dir():
        archives = [*args.archive.glob("*.tar.gz"), *args.archive.glob("*.zip")]
        if not archives:
            parser.error("No release archives found")
        for path in archives:
            verify_archive(path, args.binary, prefixes)
    else:
        verify_archive(args.archive, args.binary, prefixes)
