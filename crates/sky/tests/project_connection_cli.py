"""Exercise project registration, recovery and the Codex offline prompt renderer."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile


MARKER = "<!-- SKY AGENT POLICY v1 -->"
END = "<!-- END SKY AGENT POLICY -->"
WORKFLOW = "Use sky_run or sky_run_plan and return the terminal candidate for review."


def exercise(root, binary, codex):
    base = root / "install"
    home = root / "home"
    profile = home / ".codex"
    profile.mkdir(parents=True)
    env = {"SKY_TELEMETRY": "off", "HOME": str(home), "CODEX_HOME": str(profile), "PATH": os.defpath}

    def run(argv, *, cwd=root, stdin="", ok=True):
        result = subprocess.run(argv, cwd=cwd, env=env, input=stdin, text=True,
                                capture_output=True, timeout=60)
        assert (result.returncode == 0) == ok, (argv, result.stdout, result.stderr)
        return result.stdout if ok else result.stderr

    run([binary, "install", "--prefix", base])
    sky = base / "bin/sky-rs"

    def cli(cmd, *args, **kwargs):
        output = run([sky, cmd, "--base", base, *args], **kwargs)
        return json.loads(output.splitlines()[-1])

    cli("setup", "--model", "offline-fixture", "--base-url", "http://127.0.0.1:9/v1", "--engine", "host")

    def project(name):
        path = root / name
        path.mkdir()
        (path / "answer.md").write_text("answer\n")
        return path

    def scope(p):
        return ["--project", p, "--engine", "host", "--write", "answer.md",
                "--check", 'python3 -c "print(1)"']

    def receipt(p):
        return base / "integrations" / hashlib.sha256(os.fsencode(p)).hexdigest() / "integration.json"

    def policy_args(reg):
        return ["--policy", reg["policy"], "--policy-sha256", reg["policy_sha256"]]

    def verified(connection):
        assert connection["mcp_stdio"] == "verified" and connection["model_calls"] == 0

    for order in ["manual-first", "manual-second"]:
        p = project(order)
        if order == "manual-first":
            manual = cli("agent-init", *scope(p))
        owned = cli("agent-init", *scope(p), "--project-local")
        if order == "manual-second":
            manual = cli("agent-init", *scope(p))
        cli("agent-init", *scope(p), "--project-local", ok=False)
        assert {file.stem for file in (base / "policies").glob("*.json")} >= {
            owned["policy_sha256"], manual["policy_sha256"]}
        cli("agent-remove", "--project", p)
        assert not Path(owned["policy"]).exists() and not receipt(p).exists()
        cli("agent-doctor", *policy_args(manual))
    p = project("legacy")
    manual = cli("agent-init", *scope(p))
    owned = cli("agent-init", *scope(p), "--project-local")
    legacy_receipt = json.loads(receipt(p).read_text())
    del legacy_receipt["owns_policy"]
    legacy_receipt["policy_sha256"] = manual["policy_sha256"]
    receipt(p).write_text(json.dumps(legacy_receipt))
    cli("agent-remove", "--project", p)
    cli("agent-doctor", *policy_args(manual))
    print("K42 independent manual policies survive project removal in both registration orders")

    p = project("wizard")
    flags = ["--max-jobs", "1", "--max-parallel", "1", "--check-timeout", "7"]
    verified(cli("connect", "--project", p, "--engine", "host", *flags,
                 stdin='2\nanswer.md\n\npython3 -c "print(1)"\n\nn\ny\n'))
    data = cli("agent-doctor", "--project", p)["policy"]
    assert [data[k] for k in ("max_jobs", "max_parallel", "check_timeout")] == [1, 1, 7]
    verified(cli("connect", "--project", p, *flags))
    assert "Existing policy" in cli("connect", "--project", p, "--max-jobs", "2", ok=False)["error"]
    print("K44 wizard retained 1 job, 1 parallel worker and 7s timeout")

    p = project("handoff")
    reg = cli("connect", *scope(p), "--codex", "--codex-handoff-only")
    verified(reg)
    assert cli("agent-doctor", "--project", p)["policy"]["handoff_only"] is True
    args = policy_args(reg)
    verified(cli("connect", *args))
    args[1] = Path(args[1]).relative_to(root)
    rel = cli("connect", *args)
    verified(rel)
    assert Path(rel["policy"]) == Path(reg["policy"])
    verified(cli("connect", "--project", p))
    assert "sky_run_plan" in (p / ".codex/config.toml").read_text()
    print("K45/K46 fixed handoff connects with absolute/relative policy and by project")

    p = project("merge")
    instructions = p / "AGENTS.md"
    original = "Run local tests.\n"
    extra = "Keep the new convention.\n"
    instructions.write_text(original)
    reg = cli("agent-init", *scope(p), "--project-local")
    installed = instructions.read_text()
    instructions.write_text(installed + extra)
    assert "entire Sky policy block" in cli("agent-remove", "--project", p, ok=False)["error"]
    instructions.write_text(installed.replace(MARKER, "") + extra)
    cli("agent-remove", "--project", p, ok=False)
    assert receipt(p).exists()
    instructions.write_text(original + extra)
    cli("agent-remove", "--project", p)
    assert instructions.read_text() == original + extra and not receipt(p).exists()
    assert not Path(reg["policy"]).exists()
    cli("agent-init", *scope(p), "--project-local")
    assert instructions.read_text().count(MARKER) == 1 and extra in instructions.read_text()
    cli("agent-remove", "--project", p)
    assert instructions.read_text() == original + extra
    print("K49 an incomplete manual merge is rejected; a completed merge preserves edited bytes")

    if os.name == "posix" and os.geteuid() != 0:
        p = project("resume")
        instructions = p / "AGENTS.md"
        instructions.write_text(original)
        (p / ".codex").mkdir()
        config = p / ".codex/config.toml"
        before_config = b'# repo\nmodel = "fixture"\n'
        config.write_bytes(before_config)
        reg = cli("agent-init", *scope(p), "--codex")
        installed = instructions.read_bytes()
        mode = p.stat().st_mode & 0o777
        p.chmod(0o555)
        try:
            cli("agent-remove", "--project", p, ok=False)
        finally:
            p.chmod(mode)
        assert config.read_bytes() == before_config and instructions.read_bytes() == installed
        assert receipt(p).exists()
        cli("agent-remove", "--project", p)
        assert config.read_bytes() == before_config and instructions.read_text() == original
        assert not receipt(p).exists() and not Path(reg["policy"]).exists()
        print("K43 resumed partial removal after restoring the project directory permissions")

    if codex:
        for case in ["short", "override", "long"]:
            p = project(case)
            run(["git", "init", "-q", p])
            original = "ROOT_HEADER\n" + ("правила проекта\n" * 2500 if case == "long" else "")
            agents = p / "AGENTS.md"
            agents.write_text(original)
            override = p / "AGENTS.override.md"
            if case == "override":
                override.write_text("OVERRIDE_HEADER\n")
            (profile / "config.toml").write_text('[projects.' + json.dumps(str(p)) + ']\ntrust_level="trusted"\n')
            cli("agent-init", *scope(p), "--codex")
            cli("agent-doctor", "--project", p)
            selected = override if case == "override" else agents
            assert selected.read_text().startswith(MARKER)
            prompt = json.dumps(json.loads(run([codex, "debug", "prompt-input", "offline fixture"], cwd=p)))
            assert WORKFLOW in prompt and END in prompt
            assert ("OVERRIDE_HEADER" if case == "override" else "ROOT_HEADER") in prompt
            if case == "short":
                override.write_text("Separate project instructions.\n")
                assert "takes precedence" in cli("agent-doctor", "--project", p, ok=False)["error"]
                override.unlink()
            cli("agent-remove", "--project", p)
            assert agents.read_text() == original
            if case == "override":
                assert override.read_bytes() == b"OVERRIDE_HEADER\n"
            else:
                assert not override.exists()
        print("K47/K48 Codex rendered the complete workflow for short, override and long files; originals restored")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument("--codex", type=Path, help="path to Codex for offline prompt checks")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        exercise(Path(tmp).resolve(), args.binary.resolve(strict=True),
                 args.codex.resolve(strict=True) if args.codex else None)
