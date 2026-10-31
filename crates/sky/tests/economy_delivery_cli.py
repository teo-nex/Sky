"""Standalone native-delivery economy regression: local scripted peer, no provider."""
import argparse
import copy
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import secrets
import subprocess
import tempfile
import threading
import time


def save(path, value):
    with path.open('x') as stream:
        json.dump(value, stream, indent=2)
    path.chmod(0o600)


def run_case(binary, profile, folder, extra_files, late_write):
    folder.mkdir(mode=0o700)
    for name in ['source','home','journal']:
        (folder/name).mkdir(mode=0o700)
    source = folder/'source'
    task = 'Set value to 7 in value.py. Run python3 -B acceptance.py.\n'
    original = 'value = 0\n'
    checked = 'value = 7\n'
    expected = checked+'# Mutation after the first verification.\n' if late_write else checked
    files = {'TASK.md':task, 'acceptance.py':'from value import value\nassert value == 7\nprint("ECONOMY_CHECK_OK")\n',
        'value.py':original}
    files.update({f'context-{i:03}.txt':'0123456789abcdef'*256 for i in range(extra_files)})
    for name, content in files.items():
        (source/name).write_text(content)
    budgets = dict(model_calls=6, tool_calls=16, seconds=180, context_chars=128000)
    check = dict(id='primary', argv=['python3','-B','acceptance.py'], cwd='.', timeout=40)
    draft = dict(schema_version=2, task_id='economy-delivery', goal=task.strip(), inputs=sorted(files),
        scope=dict(write=['value.py']), commands=['build'], checks=['primary'],
        context=dict(summary='Synthetic standalone native-delivery regression.'),
        requirements=[dict(text=task.strip(), source='TASK.md', checks=['primary'])], budgets=budgets)
    policy = dict(read=sorted(files), write=['value.py'], commands=[{**check,'id':'build'}],
        checks=[check], budgets=budgets)
    runtime = copy.deepcopy(profile)
    runtime.update(journal=str(folder/'journal'), nonce_seed=secrets.token_hex(16), capacity=8)
    request = dict(messages=[dict(role='user', content=task.strip())],
        limits=dict(max_turns=6, max_tool_calls=16, max_context_bytes=128000),
        timeout_ms=180000, cancelled=False)
    for name, value in [('draft',draft),('operator',policy),('profile',runtime),('request',request)]:
        save(folder/(name+'.json'), value)
    env = dict(PATH='/usr/bin:/bin:/usr/sbin:/sbin', HOME=str(folder/'home'), TMPDIR=str(folder/'home'),
        LANG='C', SKY_ECONOMY_TEST_KEY='synthetic-loopback-only')
    sealed = subprocess.run([str(binary),'contract','seal','--contract',str(folder/'draft.json'),
        '--project',str(source),'--operator',str(folder/'operator.json')], env=env,
        capture_output=True, timeout=20)
    assert sealed.returncode == 0, sealed.stderr
    envelope = json.loads(sealed.stdout)
    assert envelope['ok'], envelope
    save(folder/'task.contract', envelope['contract'])
    steps = [[('read',dict(path='value.py'))], [('write',dict(path='value.py', content=checked))],
        [('code_verify',dict(complete=True))]]
    if late_write:
        steps[-1] += [('read',dict(path='value.py')), ('write',dict(path='value.py', content=expected))]
        steps.append([])
    received, peer_errors = [], []

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *unused):
            pass

        def do_POST(self):
            try:
                length = int(self.headers['Content-Length'])
                assert 0 < length <= 1_048_576
                received.append(json.loads(self.rfile.read(length)))
                index = len(received)-1
                calls = steps[index] if index < len(steps) else []
                message = dict(role='assistant', content='' if calls else 'Synthetic fixture finished.')
                if calls:
                    message['tool_calls'] = [dict(index=i, id=f'call_{index}_{i}', type='function',
                        function=dict(name=name, arguments=json.dumps(args)))
                        for i,(name,args) in enumerate(calls)]
                chunk = dict(id='local-economy-fixture', model='scripted-peer', object='chat.completion.chunk',
                    choices=[dict(index=0, delta=message, finish_reason='tool_calls' if calls else 'stop')],
                    usage=dict(prompt_tokens=1, completion_tokens=1, total_tokens=2))
                raw = ('data: '+json.dumps(chunk)+'\n\ndata: [DONE]\n\n').encode()
                self.send_response(200)
                self.send_header('Content-Type','text/event-stream')
                self.send_header('Content-Length',str(len(raw)))
                self.end_headers()
                self.wfile.write(raw)
            except Exception as error:
                peer_errors.append(repr(error))
                self.close_connection = True

    server = ThreadingHTTPServer(('127.0.0.1',0), Handler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    save(folder/'client.json', dict(base_url=f'http://127.0.0.1:{server.server_port}/v1', model='scripted-peer',
        api_key_env='SKY_ECONOMY_TEST_KEY', reasoning_effort='low', max_output_tokens=128))
    started = time.monotonic()
    try:
        process = subprocess.run([str(binary),'model','--contract',str(folder/'task.contract'),
            '--project',str(source),'--operator',str(folder/'operator.json'),'--state',str(folder/'state'),
            '--config',str(folder/'client.json'),'--request',str(folder/'request.json'),
            '--native-profile',str(folder/'profile.json'),'--deliver-native'],
            env=env, capture_output=True, timeout=210)
    finally:
        server.shutdown()
        server.server_close()
        thread.join(5)
    seconds = time.monotonic()-started
    (folder/'model.stdout').write_bytes(process.stdout)
    (folder/'model.stderr').write_bytes(process.stderr)
    result = json.loads(process.stdout)
    assert not peer_errors and not thread.is_alive(), peer_errors
    assert process.returncode == 0 and result['ok'] and result['model_ok'], result
    assert result.get('error') is None and result.get('delivery_error') is None, result
    assert len(received) == len(steps), (len(received),len(steps),result)
    delivery = result['delivery']
    expected_mode = 'verified-review-snapshot' if late_write else 'verified-model-snapshot'
    assert delivery['status'] == 'applied' and delivery['acceptance_mode'] == expected_mode, delivery
    assert delivery['applied_paths'] == ['value.py'] and not delivery['indeterminate_paths'], delivery
    assert [check['id'] for check in delivery['acceptance']] == ['primary'], delivery
    assert all(check['passed'] and 'ECONOMY_CHECK_OK' in check['command']['stdout'] for check in delivery['acceptance'])
    assert (source/'value.py').read_text() == expected
    assert all((source/name).read_text() == content for name,content in files.items() if name != 'value.py')
    intents = list((folder/'journal').glob('intent-*.json'))
    assert len(intents) == (2 if late_write else 1), (len(intents),result)
    save(folder/'requests.json', received)
    return dict(passed=True, base=str(folder), extra_readonly_files=extra_files, late_write=late_write,
        native_executions=len(intents), model_requests=len(received), acceptance_mode=expected_mode,
        subprocess_reaped=True, seconds_including_peer_shutdown=seconds,
        synthetic_usage_not_new_provider_tokens=True)


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('--binary', type=Path, required=True)
    cli.add_argument('--profile', type=Path, required=True)
    cli.add_argument('--fixture-parent', type=Path, required=True)
    cli.add_argument('--output', type=Path, required=True)
    args = cli.parse_args()
    assert not args.output.exists()
    binary, parent = args.binary.resolve(strict=True), args.fixture_parent.resolve(strict=True)
    profile = json.loads(args.profile.read_text())
    assert parent.stat().st_uid == profile['host_uid'] and parent.stat().st_gid == profile['host_gid']
    base = Path(tempfile.mkdtemp(prefix='sky-economy-delivery-', dir=parent))
    os.chmod(base, 0o700)
    rows = []
    for extra_files in [0,32]:
        for late_write in [False,True]:
            rows.append(run_case(binary, profile, base/f'files-{extra_files}-late-{int(late_write)}', extra_files, late_write))
    result = dict(passed=True, rows=rows, binary=str(binary), binary_sha256=hashlib.sha256(binary.read_bytes()).hexdigest(),
        external_model_requests=0, new_provider_tokens=0, installed_product_changed=False,
        requires_existing_native_profile_and_vm=True, model_quality_not_measured=True)
    save(args.output, result)
    print(json.dumps(dict(passed=True, scenarios=len(rows), external_model_requests=0, new_provider_tokens=0)))


if __name__ == '__main__':
    main()
