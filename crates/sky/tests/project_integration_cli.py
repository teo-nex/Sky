"""Verify installation-owned backup and rollback using disposable project prefixes."""
import argparse
import json
import os
import plistlib
import sys
from pathlib import Path
import subprocess
import tempfile


def exercise(binary, root):
    base = root / "install"
    project = root / "project"
    project.mkdir()
    install = subprocess.run([binary, "install", "--prefix", base], env=dict(os.environ, SKY_TELEMETRY="off"), check=True,
                             capture_output=True, text=True, timeout=60)
    binary = Path(json.loads(install.stdout)["command"])

    def cli(*args, ok=True):
        result = subprocess.run(
            [binary, args[0], "--base", base, *args[1:]], capture_output=True, text=True, timeout=60
        )
        assert (result.returncode == 0) == ok, (args, result.stdout, result.stderr)
        return json.loads(result.stdout) if ok else result.stdout + result.stderr

    cli("setup", "--model", "fixture", "--base-url", "http://127.0.0.1:9/v1", "--engine", "host")
    (project / "rules.md").write_text("Produce answer.md.")
    args = ("agent-init", "--project", project, "--codex", "--engine", "host",
            "--scoped", "--read", "rules.md", "--create", "answer.md",
            "--check", "sky-file-check markdown answer.md")
    agents = project / "AGENTS.md"
    original_agents = b"A" * (1024 * 1024)
    agents.write_bytes(original_agents)
    if os.name == "posix" and os.geteuid() != 0:
        mode = project.stat().st_mode & 0o777
        project.chmod(0o555)
        try:
            error = cli(*args, ok=False)
            assert "ermission denied" in error, error
            assert not list((base / "integrations").iterdir())
            assert agents.read_bytes() == original_agents
        finally:
            project.chmod(mode)
        cli(*args)
        cli("agent-remove", "--project", project)
        assert not (project / ".codex").exists()
        print("read-only .codex creation rolled back; same registration retried")

    codex = project / ".codex"
    codex.mkdir()
    config = codex / "config.toml"
    original_config = b"#" + b"C" * (1024 * 1024 - 2) + b"\n"
    config.write_bytes(original_config)
    tag = plistlib.dumps(["Sky review"], fmt=plistlib.FMT_BINARY)
    finder = "com.apple.metadata:_kMDItemUserTags"
    def verify_finder_tags():
        if sys.platform == "darwin":
            for path in (agents, config):
                raw = subprocess.check_output(["/usr/bin/xattr", "-px", finder, path], text=True)
                assert bytes.fromhex(raw) == tag
    if sys.platform == "darwin":
        for path in (agents, config):
            subprocess.run(["/usr/bin/xattr", "-wx", finder, tag.hex(), path], check=True)

    reg = cli(*args)
    verify_finder_tags()
    doctor = cli("agent-doctor", "--project", project)
    assert doctor["ok"] and not doctor["removed"]
    receipt, = (base / "integrations").glob("*/integration.json")
    assert receipt.stat().st_size > 2 * 1024 * 1024

    with (base / "config.json").open("ab") as stream:
        stream.write(b"\n")
    assert "Pinned installation file changed" in cli("agent-doctor", "--project", project, ok=False)

    installed_config = config.read_bytes()
    config.write_bytes(installed_config + b"# added locally\n")
    assert "changed" in cli("agent-remove", "--project", project, ok=False)
    assert b"SKY AGENT POLICY" in agents.read_bytes() and receipt.exists()
    config.write_bytes(installed_config)
    removed = cli("agent-remove", "--project", project)
    assert removed["ok"] and removed["removed"]
    verify_finder_tags()
    assert agents.read_bytes() == original_agents and config.read_bytes() == original_config
    assert not Path(reg["policy"]).exists() and not receipt.exists()
    print("two 1 MiB originals restored byte-for-byte despite changed installation pin")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, type=Path)
    binary = parser.parse_args().binary.resolve(strict=True)
    with tempfile.TemporaryDirectory() as temp:
        exercise(binary, Path(temp).resolve())
