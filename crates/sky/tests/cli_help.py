# Sky by NEXCORE · Created by Teo
# Copyright (c) 2026 Teo
# SPDX-License-Identifier: MPL-2.0
"""Check read-only top-level help and preserve machine-readable usage errors."""
from pathlib import Path
import argparse, json, os, subprocess, tempfile

parser = argparse.ArgumentParser()
parser.add_argument('--binary', required=True, type=Path)
parser.add_argument('--output', required=True, type=Path)
args = parser.parse_args()
import tomllib
crate = Path(__file__).resolve().parents[1]
version = tomllib.loads((crate / 'Cargo.toml').read_text())['package']['version']
for doc in ['README.md', 'docs/PLATFORMS.md']:
    assert (crate.parents[1] / doc).is_file()
binary = args.binary.resolve(strict=True)
assert not args.output.exists()
rows = []
with tempfile.TemporaryDirectory(prefix='sky-help-') as directory:
    root = Path(directory)
    environment = {'PATH':'/usr/bin:/bin', 'HOME':directory, 'TMPDIR':directory, 'LANG':'C',
        'SKY_GATEWAY_KEY':'synthetic_help_must_not_expose_this',
        'SKY_UI_PROFILE':str(root / 'missing-ui-profile.json')}
    def call(argv):
        before = sorted(p.relative_to(root).as_posix() for p in root.rglob('*'))
        result = subprocess.run([str(binary), *argv], capture_output=True, text=True,
            cwd=root, env=environment, timeout=10)
        assert sorted(p.relative_to(root).as_posix() for p in root.rglob('*')) == before
        assert not result.stderr
        assert environment['SKY_GATEWAY_KEY'] not in result.stdout
        rows.append(dict(argv=argv, exit_code=result.returncode))
        return result
    help_outputs = []
    for flag in ['--help', '-h', 'help']:
        result = call([flag])
        assert result.returncode == 0
        help_outputs.append(result.stdout)
        for required in ['Sky by NEXCORE', 'Created by Teo', '0.1.0', 'Usage',
                         'contract', 'model', 'tools', 'plan', '--native-profile',
                         '--deliver-native', 'README.md', 'docs/PLATFORMS.md']:
            assert required in result.stdout, required
    assert len(set(help_outputs)) == 1
    for flag in ['--version', '-V']:
        result = call([flag])
        assert result.returncode == 0
        assert result.stdout == f'Sky by NEXCORE · Created by Teo {version}\n'
    for argv in [[], ['--help','extra'], ['-h','extra'], ['help','extra'],
                 ['unknown'], ['contract','--help'], ['tools','--help']]:
        result = call(argv)
        assert result.returncode == 2
        error = json.loads(result.stdout)
        assert error['ok'] is False and error['code'] == 'USAGE'
report = dict(ok=True, cases=len(rows), rows=rows, model_calls=0,
              private_home_unchanged=True, missing_UI_profile_not_read_for_help=True,
              synthetic_secret_not_exposed=True)
args.output.write_text(json.dumps(report, indent=2)+'\n')
print(json.dumps(report))
