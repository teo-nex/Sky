# SPDX-License-Identifier: MPL-2.0
"""Exercise the installed Windows CLI with an offline native agy fixture."""
import hashlib
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from antigravity_cli import FIXTURE, NEON, HYDROGEN, VARIANTS, delegate, invoke


def exercise(binary, home):
    env = dict(os.environ, HOME=str(home), USERPROFILE=str(home),
               SKY_API_KEY="fixture", GEMINI_API_KEY="fixture")
    settings = home / ".gemini/antigravity-cli/settings.json"
    settings.parent.mkdir(parents=True)
    settings.write_text('{"useG1Credits":false}')
    agy = home / "agy.exe"
    src = home / "stub.rs"
    src.write_text(r'''
fn main() {
    let code = std::process::Command::new(env!("INTERPRETER"))
        .args(["-I", "-B", env!("FIXTURE")])
        .args(std::env::args_os().skip(1)).status().unwrap().code();
    std::process::exit(code.unwrap_or(1));
}
''')
    fixture = home / "fixture.py"
    fixture.write_text(FIXTURE.replace("answer.txt", "src/answer.txt"))
    subprocess.run(["rustc", src, "-o", agy], check=True,
                   env=dict(os.environ, INTERPRETER=sys.executable, FIXTURE=str(fixture)))
    base = home / "installed"
    sky = base / "bin/sky-rs.exe"
    invoke([binary, "install", "--prefix", base], env)
    invoke([sky, "setup", "--engine", "host", "--provider", "antigravity",
            "--agy-bin", agy, "--model", NEON], env)
    doctor = invoke([sky, "doctor"], env)
    assert doctor["ok"] and doctor["check_mode"] == "builtin_only", doctor
    project = home / "project"
    (project / "src").mkdir(parents=True)
    answer = project / "src/answer.txt"
    answer.write_text("TODO")
    (project / "spec.md").write_text("Produce OK")
    (home / "case").write_text("normalize")
    check = "sky-file-check sha256 src/answer.txt " + hashlib.sha256(b"OK").hexdigest()
    task = "Implement the spec and create the note"
    cmd = [sky, "run", "--project", project, "--task", task, "--scoped",
           "--write", "src/answer.txt", "--create", "note.txt", "--read", "spec.md", "--check"]
    for model in [NEON, HYDROGEN]:
        try:
            result = invoke([*cmd, check, "--model", model], env)
        except Exception:
            for log in base.rglob("stderr.log"):
                print(log.read_text()[-2000:])
            raise
        assert result["external_agent"]["reported_model"] == model, result
        assert Path(result["candidate"], "src/answer.txt").read_text() == "OK"
        print("CLI", model, "candidate verified")
    reg = invoke([sky, "agent-config"], env)["mcp"]
    variants = [f"{family}-{level}" for family, levels in VARIANTS.items() for level in levels]
    for variant in variants:
        reg["args"].extend(["--allow-model", variant])
    model = "gemini-4-carbon-high"
    args = dict(project=str(project), task=task, read=["spec.md"], write=["src/answer.txt"],
                create=["note.txt"], checks=[check], request_id="windows-carbon", model=model)
    result = delegate(reg, env, args, [], check_schema=True)
    assert result["state"] == "SUCCEEDED", result
    assert result["external_agent"]["reported_model"] == model
    assert result["checks"] == [{"id": "acceptance", "passed": True}]
    assert answer.read_text() == "TODO"
    print("MCP", model, "candidate verified")
    for i, variant in enumerate(variants):
        if variant != model:
            result = delegate(reg, env, dict(args, request_id=f"win-{i}", model=variant), [])
            assert result["state"] == "SUCCEEDED", result
            assert result["external_agent"]["reported_model"] == variant
            print("MCP", variant, "candidate verified")
    assert answer.read_text() == "TODO"
    settings.write_text('{"useG1Credits":true}')
    assert "AGY_CREDITS_NOT_DISABLED" in str(invoke([*cmd, check], env, 1))
    settings.write_text("{}")
    refused = subprocess.run([*cmd, "python3 -I -c pass"], env=env, capture_output=True)
    assert refused.returncode and b"sky-file-check" in refused.stdout + refused.stderr
    assert (home / "calls").read_text().splitlines() == ["called"] * (2 + len(variants))


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="sky agy ") as tmp:
        exercise(Path(sys.argv[1]).resolve(), Path(tmp))
