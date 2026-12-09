"""Archive-level onboarding acceptance. By default, no OCI engine or network."""
import argparse
import hashlib
import json
import os
import shutil
import subprocess
import sys
import time
import tomllib
import uuid
from pathlib import Path


def verify_versions(adapter, installed, source, adapter_output, core_output):
    assert adapter == installed == source['adapter_version']
    assert source['package_version_tag'] == 'v' + adapter
    assert adapter_output.strip() == adapter
    assert core_output.strip().endswith(' ' + source['native_version']), core_output


def verify(archive, root, source_commit):
    root.mkdir()
    started = time.monotonic()
    with archive.open('rb') as stream:
        digest = hashlib.file_digest(stream, 'sha256').hexdigest()
    extracted = root / 'extracted'
    shutil.unpack_archive(archive, extracted)
    package, = extracted.iterdir()
    source = json.loads((package / 'SOURCE.json').read_bytes())
    assert source['source_commit'] == source_commit and source['source_dirty'] is False, source
    prefix = root / 'Installed Sky'
    if os.name == 'nt':
        path = package / 'Install Sky.cmd'
        launcher = f'cmd.exe /d /s /c ""{path}" --install-only --prefix "{prefix}""'
    else:
        script = 'Install Sky.command' if sys.platform == 'darwin' else 'install-sky.sh'
        launcher = [str(package / script), '--install-only', '--prefix', str(prefix)]

    def run(argv, inputs='', code=0, env=None):
        result = subprocess.run(argv, input=inputs, capture_output=True, encoding='utf-8',
                                errors='replace', timeout=100, env=env)
        assert result.returncode == code, (argv, result.returncode, result.stdout, result.stderr)
        return result.stdout

    installed = json.loads(run(launcher).splitlines()[0])
    unpack_to_install = round(time.monotonic() - started, 3)
    resumed = json.loads(run(launcher).splitlines()[0])
    assert installed['installed'] == str(prefix) and resumed['resumed']
    sky = installed['sky_command']
    manifest = json.loads((prefix / 'MANIFEST.json').read_bytes())
    version = manifest['version']
    core = str(prefix / 'bin' / ('sky-core.exe' if os.name == 'nt' else 'sky-core'))
    verify_versions(version, installed['version'], source, run([*sky, '--version']), run([core, '--version']))
    assert run([core, '--build-profile']).strip() == 'sky::public-input-profile::beta::v1'
    assert '--check-model' in run([*sky, 'doctor', '--help'])
    subprocess.run([sys.executable, '-B', str(Path(__file__).with_name('test_beta.py')),
                    'BetaTests.test_installed_native_gateway_probe'], check=True, timeout=100,
                   env={**os.environ, 'SKY_TEST_INSTALLED_PREFIX': str(prefix)})

    # Only validate MCP configuration. No model, container or account access.
    for name, value in [('config.json', {'provider': 'chatgpt', 'model': 'fixture-only'}),
                        ('runtime/profile.json', {})]:
        (prefix / name).write_text(json.dumps(value), encoding='utf-8')
    (prefix / 'runs').mkdir()
    assert 'Choose:' in run([*sky, 'onboard'], '3\n')
    assert 'sample task' in run([*sky, 'onboard'], '2\nn\n')
    run([*sky, 'demo'], code=2)
    run([*sky, 'benchmark', '--against', 'codex', '--codex-home', 'unused', '--model', 'unused'], code=2)

    home = root / 'codex-profile'
    home.mkdir()
    registered = json.loads(run([*sky, 'agent-config', '--codex'], env={**os.environ, 'CODEX_HOME': str(home)}))
    entry = tomllib.loads((home / 'config.toml').read_text(encoding='utf-8'))['mcp_servers']['sky']
    assert registered['configured_path'] == str(home / 'config.toml')
    assert entry['args'][-1] == '--session-projects'
    probe = root / 'admission-project'
    probe.mkdir()
    (probe / 'sample.py').write_bytes(b'VALUE = 1\n')
    (probe / 'dummy-secret.txt').write_bytes(b'fixture only\n')
    requests = [('initialize', {}), ('tools/list', {}), ('tools/call', {
        'name': 'sky_delegate', 'arguments': {'project': str(probe), 'request_id': 'invalid',
        'task': 'Change VALUE', 'write': ['sample.py'], 'read': ['dummy-secret.txt'],
        'checks': ['python3 sample.py']}})]
    wire = ''.join(json.dumps({'jsonrpc': '2.0', 'id': index, 'method': method, 'params': params}) + '\n'
                   for index, (method, params) in enumerate(requests, 1))
    init, listed, rejected = (json.loads(line)['result'] for line in
                             run([entry['command'], *entry['args']], wire).splitlines())
    assert init['serverInfo']['version'] == version
    assert 'sky_delegate' in {tool['name'] for tool in listed['tools']}
    assert rejected['isError'] and 'Contract rejected during preflight' in rejected['content'][0]['text'], rejected
    assert not list((prefix / 'runs').glob('agent-session-*/job-*'))

    checked = {}
    for mode in ('1', '2'):
        project = root / (('Codex' if mode == '1' else 'Manual') + ' project')
        project.mkdir()
        sample = project / 'sample.py'
        sample.write_bytes(b'VALUE = 1\n')
        (project / 'acceptance.py').write_bytes(b'assert True\n')
        scoped = mode == '2'
        if scoped:
            (project / '.editorconfig').write_bytes(b'root = true\n')
            route = project / 'app/[lang]/page.tsx'
            route.parent.mkdir(parents=True)
            route.write_bytes(b'export const example = 1;\n')
            with (project / 'large.bin').open('wb') as stream:
                stream.truncate(5 * 1024**2)
        original = b'Project instructions.\r\n'
        (project / 'AGENTS.md').write_bytes(original)
        options = f'{mode}\nsample.py\n\npython3 -I -B acceptance.py\nacceptance.py\n'
        options += 'y\n.editorconfig, app/[lang]/page.tsx\n' if scoped else 'n\n'
        run([*sky, 'connect', '--project', str(project)], options + 'n\n')
        assert (project / 'AGENTS.md').read_bytes() == original and not (project / '.sky-agent').exists()
        out = run([*sky, 'onboard'], f'1\n{project}\n' + options + 'y\n')
        assert '"mcp_stdio": "verified"' in out and '"model_calls": 0' in out
        assert '"parent_client_loaded": "unverified"' in out
        policy = json.loads((project / '.sky-agent' / 'policy.json').read_bytes())
        assert policy['write'] == ['sample.py'] and list(policy['check_inputs']) == ['acceptance.py']
        assert policy.get('scoped_inputs') == (
            ['.editorconfig', 'acceptance.py', 'app/[lang]/page.tsx', 'sample.py'] if scoped else None)
        if mode == '1':
            assert 'sky' in tomllib.loads((project / '.codex/config.toml').read_text())['mcp_servers']
        else:
            assert '"tool_timeout_sec": 720' in out
        before = (project / '.sky-agent' / 'INSTALL.json').read_bytes()
        assert '"mcp_stdio": "verified"' in run([*sky, 'connect', '--project', str(project)])
        assert (project / '.sky-agent' / 'INSTALL.json').read_bytes() == before
        run([*sky, 'agent-remove', '--project', str(project)])
        assert (project / 'AGENTS.md').read_bytes() == original
        assert not (project / '.sky-agent').exists() and not (project / '.codex').exists()
        assert sample.read_bytes() == b'VALUE = 1\n'
        checked['codex_config' if mode == '1' else 'manual_stdio'] = 'verified'
    return {'archive': archive.name, 'archive_size_bytes': archive.stat().st_size,
            'sha256': digest, 'source_commit': source_commit, 'version': version, 'native_version': source['native_version'],
            'platform': sys.platform, 'installer_and_resume': 'verified',
            'mcp_handshake': 'verified', 'decline_and_restore': 'verified',
            'session_registration_and_preflight': 'verified',
            'local_gateway_probe': 'verified_503_heartbeat_and_usage',
            'archive_verification_to_install_seconds': unpack_to_install,
            'launcher_install_seconds': installed['install_seconds'],
            'fixture_scope': 'local archive, MCP and synthetic loopback gateway; engine, browser and upstream model excluded',
            'model_calls': 0, **checked}


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('--archive', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--source-commit', required=True)
    args = parser.parse_args()
    root = args.output.resolve().parent / ('sky-check-' + uuid.uuid4().hex[:8])
    result = verify(args.archive.resolve(), root, args.source_commit)
    args.output.write_text(json.dumps(result, indent=2) + '\n', encoding='utf-8')
    print(json.dumps(result))
