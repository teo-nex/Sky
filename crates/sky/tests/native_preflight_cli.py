"""Native capability admission before credentials, state or model requests.

Only synthetic files and a loopback peer are used; no Podman or provider is needed.
"""
import argparse
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import subprocess
import tempfile
import threading


def save(path, value):
    with path.open('x') as stream:
        json.dump(value, stream, indent=2)
    path.chmod(0o600)


def run_case(binary, folder, kind, delivery, cancelled):
    folder.mkdir(mode=0o700)
    source = folder / 'source'
    source.mkdir(mode=0o700)
    (source / 'src').mkdir()
    (source / 'src/value.py').write_text('value = 0\n')
    row = dict(id='test', argv=['python3', '-B', 'src/value.py'], cwd='.', timeout=40)
    errors = dict(timeout30='NATIVE_CHECK_TIMEOUT_UNSUPPORTED',
                  timeout39='NATIVE_CHECK_TIMEOUT_UNSUPPORTED',
                  cwd='NATIVE_CHECK_CWD_UNSUPPORTED',
                  executable='NATIVE_CHECK_EXECUTABLE_UNSUPPORTED',
                  image='NATIVE_CHECK_EXECUTABLE_UNSUPPORTED')
    if kind.startswith('timeout'):
        row['timeout'] = int(kind.removeprefix('timeout'))
    elif kind == 'cwd':
        row['cwd'] = 'src'
    elif kind == 'executable':
        row['argv'][0] = 'sh'
    budgets = dict(model_calls=2, tool_calls=4, seconds=180, context_chars=128000)
    draft = dict(schema_version=2, task_id='preflight', goal='Check the selected file.',
                 inputs=['src/value.py'], scope=dict(write=['src/value.py']), commands=[],
                 checks=['test'], context=dict(summary='Synthetic admission regression.'),
                 requirements=[dict(text='Verify the file.', source='src/value.py', checks=['test'])],
                 budgets=budgets)
    policy = dict(read=['src/value.py'], write=['src/value.py'], commands=[],
                  checks=[row, dict(id='unused', argv=['sh'], cwd='.', timeout=1)], budgets=budgets)
    image = 'node' if kind == 'image' else 'python'
    profile = dict(schema_version=3 if image == 'node' else 2,
                   podman='/opt/homebrew/bin/podman', machine='sky-m3b', connection='sky-m3b',
                   image=f'docker.io/library/{image}@sha256:' + 'a' * 64,
                   platform_digest='sha256:' + 'b' * 64, home=str(folder),
                   host_stage=str(folder / 'not-created-stage'),
                   configured_stage='/home/core/sky-stage', canonical_stage='/var/home/core/sky-stage',
                   share_tag='c' * 36, journal=str(folder / 'not-created-journal'),
                   host_uid=os.getuid(), host_gid=os.getgid(), guest_uid=501, guest_gid=501,
                   container_gid=501, seccomp_digest='d' * 64, nonce_seed='e' * 32, capacity=None)
    request = dict(messages=[dict(role='user', content='Run selected checks.')],
                   limits=dict(max_turns=2, max_tool_calls=4, max_context_bytes=128000),
                   timeout_ms=180000, cancelled=cancelled)
    env = dict(PATH='/usr/bin:/bin', HOME=str(folder), LANG='C')
    for name, value in [('draft', draft), ('operator', policy), ('profile', profile), ('request', request)]:
        save(folder / (name + '.json'), value)
    sealed = subprocess.run([str(binary), 'contract', 'seal', '--contract', str(folder / 'draft.json'),
                             '--project', str(source), '--operator', str(folder / 'operator.json')],
                            env=env, capture_output=True, timeout=20)
    assert sealed.returncode == 0, sealed.stdout
    save(folder / 'task.contract', json.loads(sealed.stdout)['contract'])
    received = []

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *unused):
            pass

        def do_POST(self):
            received.append(self.rfile.read(int(self.headers['Content-Length'])))
            self.send_error(500)

    server = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    # This credential deliberately does not exist. Capability errors must precede its reader.
    save(folder / 'client.json', dict(base_url=f'http://127.0.0.1:{server.server_port}/v1',
         model='scripted-peer', api_key_env='SKY_PREFLIGHT_ABSENT_KEY', max_output_tokens=128,
         reasoning_effort='low'))
    before = hashlib.sha256((source / 'src/value.py').read_bytes()).hexdigest()
    command = [str(binary), 'model', '--contract', str(folder / 'task.contract'), '--project', str(source),
               '--operator', str(folder / 'operator.json'), '--state', str(folder / 'state'),
               '--config', str(folder / 'client.json'), '--request', str(folder / 'request.json'),
               '--native-profile', str(folder / 'profile.json')]
    if delivery:
        command.append('--deliver-native')
    try:
        process = subprocess.run(command, env=env, capture_output=True, timeout=20)
    finally:
        server.shutdown()
        server.server_close()
        thread.join(5)
    (folder / 'stdout.json').write_bytes(process.stdout)
    (folder / 'stderr.log').write_bytes(process.stderr)
    result = json.loads(process.stdout)
    expected = 'CANCELLED' if cancelled else errors.get(kind, 'INVALID_INPUT')
    assert result.get('error') == expected, (expected, result)
    assert not received and not thread.is_alive()
    assert result.get('tools_used') == 0 and result.get('turns') == [], result
    assert process.returncode == (1 if cancelled else 2), process.returncode
    assert not (folder / 'state').exists()
    assert not (folder / 'not-created-stage').exists() and not (folder / 'not-created-journal').exists()
    assert hashlib.sha256((source / 'src/value.py').read_bytes()).hexdigest() == before
    return dict(passed=True, error=expected, model_requests=0, state_created=False,
                process_reaped=True, delivery=delivery, cancelled=cancelled)


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('--binary', type=Path, required=True)
    cli.add_argument('--output', type=Path, required=True)
    cli.add_argument('--case')
    args = cli.parse_args()
    assert not args.output.exists()
    binary = args.binary.resolve(strict=True)
    base = Path(tempfile.mkdtemp(prefix='sky-native-preflight-', dir=Path(tempfile.gettempdir()).resolve()))
    rows = []
    for kind in ['timeout30', 'timeout39', 'cwd', 'executable', 'image', 'valid40', 'timeout120']:
        for delivery in [False, True]:
            for cancelled in [False, True]:
                name = f'{kind}-{"delivery" if delivery else "model"}-{"cancel" if cancelled else "run"}'
                if args.case and args.case != name:
                    continue
                try:
                    row = run_case(binary, base / name, kind, delivery, cancelled)
                except Exception as error:
                    row = dict(passed=False, failure=repr(error))
                row['case'] = name
                rows.append(row)
                print(json.dumps(row), flush=True)
    assert rows, 'No matching case'
    passed = all(row['passed'] for row in rows)
    save(args.output, dict(passed=passed, rows=rows, base=str(base),
         binary_sha256=hashlib.sha256(binary.read_bytes()).hexdigest(), external_model_requests=0,
         new_provider_tokens=0, model_quality_not_measured=True))
    raise SystemExit(0 if passed else 1)


if __name__ == '__main__':
    main()
