"""Native quality gates with a scripted loopback peer, never a model provider."""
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

from economy_delivery_cli import save


def execute(binary, profile, folder, files, writable, steps):
    folder.mkdir(mode=0o700)
    for name in ['source', 'home', 'journal']:
        (folder / name).mkdir(mode=0o700)
    source = folder / 'source'
    for name, text in files.items():
        path = source / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)
    budgets = dict(model_calls=8, tool_calls=40, seconds=300, context_chars=128000)
    check = dict(id='public', argv=['python3', '-B', 'acceptance.py'], cwd='.', timeout=40)
    draft = dict(schema_version=2, task_id='quality-regression', goal=files['TASK.md'].strip(),
                 inputs=sorted(files), scope=dict(write=writable), commands=[], checks=['public'],
                 context=dict(summary='Known public regression, not an unseen model benchmark.'),
                 requirements=[dict(text='Meet every public requirement in TASK.md; run unchanged acceptance.py.',
                                    source='TASK.md', checks=['public'])],
                 budgets=budgets)
    policy = dict(read=sorted(set(files) | set(writable)), write=writable, commands=[],
                  checks=[check, dict(id='unselected', argv=['sh'], cwd='.', timeout=1)], budgets=budgets)
    runtime = copy.deepcopy(profile)
    runtime.update(journal=str(folder / 'journal'), nonce_seed=secrets.token_hex(16), capacity=12)
    request = dict(messages=[dict(role='user', content=files['TASK.md'].strip())],
                   limits=dict(max_turns=8, max_tool_calls=40, max_context_bytes=128000),
                   timeout_ms=300000, cancelled=False)
    for name, value in [('draft', draft), ('operator', policy), ('profile', runtime), ('request', request)]:
        save(folder / (name + '.json'), value)
    env = dict(PATH='/usr/bin:/bin:/usr/sbin:/sbin', HOME=str(folder / 'home'),
               TMPDIR=str(folder / 'home'), LANG='C', SKY_QUALITY_TEST_KEY='synthetic-loopback-only')
    sealed = subprocess.run([str(binary), 'contract', 'seal', '--contract', str(folder / 'draft.json'),
                             '--project', str(source), '--operator', str(folder / 'operator.json')],
                            env=env, capture_output=True, timeout=20)
    assert sealed.returncode == 0, sealed.stdout
    save(folder / 'task.contract', json.loads(sealed.stdout)['contract'])
    received, peer_errors = [], []

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *unused):
            pass

        def do_POST(self):
            try:
                received.append(json.loads(self.rfile.read(int(self.headers['Content-Length']))))
                index = len(received) - 1
                assert index < len(steps), 'Unexpected additional model turn'
                calls = steps[index]
                message = dict(role='assistant', content='' if calls else 'Fixture finished.')
                if calls:
                    message['tool_calls'] = [dict(index=i, id=f'quality_{index}_{i}', type='function',
                        function=dict(name=name, arguments=json.dumps(arguments)))
                        for i, (name, arguments) in enumerate(calls)]
                chunk = dict(id='quality-fixture', model='scripted-peer', object='chat.completion.chunk',
                             choices=[dict(index=0, delta=message, finish_reason='tool_calls' if calls else 'stop')],
                             usage=dict(prompt_tokens=1, completion_tokens=1, total_tokens=2))
                raw = ('data: ' + json.dumps(chunk) + '\n\ndata: [DONE]\n\n').encode()
                self.send_response(200)
                self.send_header('Content-Type', 'text/event-stream')
                self.send_header('Content-Length', str(len(raw)))
                self.end_headers()
                self.wfile.write(raw)
            except Exception as error:
                peer_errors.append(repr(error))
                self.close_connection = True

    server = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    save(folder / 'client.json', dict(base_url=f'http://127.0.0.1:{server.server_port}/v1', model='scripted-peer',
         api_key_env='SKY_QUALITY_TEST_KEY', reasoning_effort='low', max_output_tokens=128))
    try:
        process = subprocess.run([str(binary), 'model', '--contract', str(folder / 'task.contract'),
             '--project', str(source), '--operator', str(folder / 'operator.json'),
             '--state', str(folder / 'state'), '--config', str(folder / 'client.json'),
             '--request', str(folder / 'request.json'), '--native-profile', str(folder / 'profile.json'),
             '--deliver-native'], env=env, capture_output=True, timeout=330)
    finally:
        server.shutdown()
        server.server_close()
        thread.join(5)
    (folder / 'model.stdout').write_bytes(process.stdout)
    (folder / 'model.stderr').write_bytes(process.stderr)
    save(folder / 'requests.json', received)
    result = json.loads(process.stdout)
    assert not peer_errors and not thread.is_alive(), peer_errors
    assert len(received) == len(steps), (len(received), len(steps), result)
    assert result.get('model_ok') is True, result
    assert all((source / name).read_text() == text for name, text in files.items() if name not in writable)
    tools = [r for turn in result['turns'] for r in turn['tool_results']]
    checks = [r for r in tools if r.get('checks') is not None]
    assert all([c['id'] for c in r['checks']] == ['public'] for r in checks), checks
    return dict(result=result, requests=received, checks=checks, source=source,
                exit_code=process.returncode, native_executions=len(list((folder / 'journal').glob('intent-*.json'))))


def run_case(binary, profile, folder, name):
    files = {'TASK.md': 'Set value.py value to 7. The public check must pass before Apply.\n',
             'value.py': 'value = 0\n',
             'acceptance.py': 'from value import value\nassert value == 7, "PUBLIC_VALUE_MUST_BE_7"\nprint("PUBLIC_OK")\n'}
    read = ('read', dict(path='value.py'))
    good = ('write', dict(path='value.py', content='value = 7\n'))
    bad = ('write', dict(path='value.py', content='value = -1\n'))
    verify = ('code_verify', dict(complete=True))
    prefix = [[read], [bad], [verify]]
    steps = dict(repair=prefix + [[read, good], [verify]],
                 failed_stop=prefix + [[]],
                 repair_without_verify=prefix + [[read, good], []],
                 mutation_after_verify=[[read], [good], [verify, read, bad], []])[name]
    run = execute(binary, profile, folder, files, ['value.py'], steps)
    result = run['result']
    failed = [c for r in run['checks'] for c in r['checks'] if c['passed'] is False]
    if name != 'mutation_after_verify':
        assert len(failed) == 1 and 'PUBLIC_VALUE_MUST_BE_7' in failed[0]['command']['stderr'], run['checks']
        assert 'PUBLIC_VALUE_MUST_BE_7' in json.dumps(run['requests'][3]), 'Failed-check feedback was lost'
    should_apply = name in ['repair', 'repair_without_verify']
    if should_apply:
        assert run['exit_code'] == 0 and result['ok'] and result['delivery_error'] is None, result
        delivery = result['delivery']
        mode = 'verified-model-snapshot' if name == 'repair' else 'verified-review-snapshot'
        assert delivery['status'] == 'applied' and delivery['acceptance_mode'] == mode, delivery
        assert all(c['passed'] for c in delivery['acceptance']), delivery
        assert (run['source'] / 'value.py').read_text() == 'value = 7\n'
    else:
        assert run['exit_code'] != 0 and not result['ok'] and result['delivery'] is None, result
        assert result['delivery_error'] == 'NATIVE_DELIVERY_REVIEW_FAILED', result
        assert (run['source'] / 'value.py').read_text() == files['value.py']
    assert run['native_executions'] == 2, run['native_executions']
    return dict(case=name, passed=True, applied=should_apply,
                requests=len(run['requests']), native_executions=run['native_executions'],
                failed_check_feedback_preserved=name != 'mutation_after_verify', process_reaped=True)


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
    base = Path(tempfile.mkdtemp(prefix='sky-quality-recovery-', dir=parent))
    rows = []
    for name in ['repair', 'failed_stop', 'repair_without_verify', 'mutation_after_verify']:
        row = run_case(binary, profile, base / name, name)
        rows.append(row)
        print(json.dumps(row), flush=True)
    save(args.output, dict(passed=True, rows=rows, base=str(base), binary_sha256=hashlib.sha256(binary.read_bytes()).hexdigest(),
         external_model_requests=0, new_provider_tokens=0, model_quality_not_measured=True))


if __name__ == '__main__':
    main()
