"""Release-path regression checks. The Cargo fixture is independent of Sky's dependency graph."""
import io
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile
import unittest
import zipfile

import release_paths


class ReleasePathsTest(unittest.TestCase):
    def test_scans_archived_executable_in_tar_and_zip(self):
        with tempfile.TemporaryDirectory() as name:
            folder = Path(name)
            private = str(folder / "private prefix")
            member = "sky-package/bin/sky-core"
            for filename, encoding in (("sky.tar.gz", "utf-8"), ("sky.zip", "utf-16-le")):
                archive = folder / filename
                data = private.encode(encoding)
                if filename.endswith(".zip"):
                    with zipfile.ZipFile(archive, "w") as packed:
                        packed.writestr(member, data)
                else:
                    with tarfile.open(archive, "w:gz") as packed:
                        item = tarfile.TarInfo(member)
                        item.size = len(data)
                        packed.addfile(item, io.BytesIO(data))
                with self.assertRaisesRegex(ValueError, "private runner path"):
                    release_paths.verify_archive(archive, "bin/sky-core", [private])
                release_paths.verify_archive(archive, "bin/sky-core", [str(folder / "elsewhere")])

    def test_owner_metadata_is_rejected_and_public_tar_preserves_mode(self):
        with tempfile.TemporaryDirectory() as name:
            folder = Path(name)
            binary = folder / "sky"
            binary.write_bytes(b"fixture")
            binary.chmod(0o755)
            archive = folder / "public.tar.gz"
            release_paths.pack_standalone(archive, [binary])
            release_paths.verify_archive(archive, "sky", [])
            with tarfile.open(archive) as packed:
                entry = packed.getmember("sky")
                self.assertEqual((entry.uid, entry.gid, entry.uname, entry.gname), (0, 0, "", ""))
                if os.name != "nt":
                    self.assertEqual(entry.mode & 0o777, 0o755)
            archive = folder / "owner.tar.gz"
            with tarfile.open(archive, "w:gz") as packed:
                item = tarfile.TarInfo("sky")
                item.uname = "fixture-owner"
                packed.addfile(item)
            with self.assertRaisesRegex(ValueError, "owner metadata"):
                release_paths.verify_archive(archive, "sky", [])
            archive = folder / "owner.zip"
            with zipfile.ZipFile(archive, "w") as packed:
                item = zipfile.ZipInfo("sky")
                item.extra = bytes.fromhex("757805000101010101")
                packed.writestr(item, b"fixture")
            with self.assertRaisesRegex(ValueError, "owner metadata"):
                release_paths.verify_archive(archive, "sky", [])

    @unittest.skipUnless(shutil.which("cargo"), "Cargo required for the release fixture")
    def test_cargo_cfg_and_spaced_paths_survive_remapping(self):
        with tempfile.TemporaryDirectory(prefix="sky build ") as name:
            job = Path(name).resolve()
            source = job / "source"
            (source / ".cargo").mkdir(parents=True)
            (source / ".cargo/config.toml").write_text(
                """[target.'cfg(all())']\nrustflags = ['--cfg', 'sky_label="two words"']\n""", encoding="utf-8")
            (source / "Cargo.toml").write_text(
                '[package]\nname="probe"\nversion="0.0.0"\nedition="2021"\n[[bin]]\nname="probe"\npath="main.rs"\n'
                '[workspace]\n', encoding="utf-8")
            registry = job / "cargo cache"
            registry.mkdir()
            fragment = registry / "origin.rs"
            fragment.write_text('file!()', encoding="utf-8")
            (source / "main.rs").write_text(
                '#[cfg(not(sky_label="two words"))] compile_error!("operator cfg lost");\n'
                'fn main() { println!("{}", include!(r#"' + str(fragment) + '"#)); }\n', encoding="utf-8")
            target = job / "target"
            env = dict(os.environ, CARGO_HOME=str(registry), CARGO_TARGET_DIR=str(target))
            for key in ("RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS"):
                env.pop(key, None)
            prefixes = release_paths.private_prefixes(source, job, target, env)
            env = release_paths.release_environment("cargo", source, job, env, prefixes)
            subprocess.run(["cargo", "build", "--release", "--quiet", "--offline"], cwd=source, env=env, check=True)
            exe = target / "release" / ("probe.exe" if os.name == "nt" else "probe")
            output = subprocess.check_output([exe], text=True).strip().replace("\\", "/")
            self.assertEqual(output, "/__sky__/cargo/origin.rs")
            archive = job / "probe.tar.gz"
            release_paths.pack_standalone(archive, [exe])
            release_paths.verify_archive(archive, exe.name, prefixes)


if __name__ == "__main__":
    unittest.main()
