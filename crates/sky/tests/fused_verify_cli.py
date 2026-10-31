"""Synthetic native acceptance for fused completion. Never a model-provider benchmark.
Transport helper derived from quality_recovery_cli.execute; only budget and
expected model_ok are configurable. Each run retains full request/result evidence.
"""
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

def execute(binary, profile, folder, files, writable, steps, *, tool_budget=40, expected_model_ok=True, file_modes=None):
    folder.mkdir(mode=0o700)
    for name in ['source', 'home', 'journal']:
        (folder / name).mkdir(mode=0o700)
    source = folder / 'source'
    for name, text in files.items():
        path = source / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)
        if file_modes and name in file_modes:
            path.chmod(file_modes[name])
    budgets = dict(model_calls=8, tool_calls=tool_budget, seconds=300, context_chars=128000)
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
                   limits=dict(max_turns=8, max_tool_calls=tool_budget, max_context_bytes=128000),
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
    assert result.get('model_ok') is expected_model_ok, result
    assert all((source / name).read_text() == text for name, text in files.items() if name not in writable)
    tools = [r for turn in result['turns'] for r in turn['tool_results']]
    checks = [r for r in tools if r.get('checks') is not None]
    assert all([c['id'] for c in r['checks']] == ['public'] for r in checks), checks
    return dict(result=result, requests=received, checks=checks, source=source,
                exit_code=process.returncode, native_executions=len(list((folder / 'journal').glob('intent-*.json'))))


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('--binary', type=Path, required=True)
    cli.add_argument('--control-binary', type=Path, required=True)
    cli.add_argument('--profile', type=Path, required=True)
    cli.add_argument('--fixture-parent', type=Path, required=True)
    cli.add_argument('--output', type=Path, required=True)
    args = cli.parse_args()
    assert not args.output.exists()
    profile = json.loads(args.profile.read_text())
    base = Path(tempfile.mkdtemp(prefix='sky-fused-verify-', dir=args.fixture_parent.resolve(strict=True)))
    files = {'TASK.md': 'Set value.py value to 7. Preserve acceptance.py.\n',
             'value.py': 'value = 0\n',
             'acceptance.py': 'from value import value\nassert value == 7, "VALUE_MUST_BE_7"\nprint("PUBLIC_OK")\n'}
    read = ('read', dict(path='value.py'))
    good = ('write', dict(path='value.py', content='value = 7\n'))
    fused = ('write', dict(path='value.py', content='value = 7\n', complete=True))
    bad = ('write', dict(path='value.py', content='value = -1\n', complete=True))
    verify = ('code_verify', dict(complete=True))
    rows, schemas = [], {}
    cases = [
        ('control-ordinary', args.control_binary, [[read], [good], [verify]], True, True, 40),
        ('control-flag-rejected', args.control_binary, [[read], [fused], []], False, True, 40),
        ('write-complete', args.binary, [[read], [fused]], True, True, 40),
        ('edit-complete', args.binary, [[read], [('edit', dict(path='value.py', action='replace', old='0', new='7', complete=True))]], True, True, 40),
        ('false-not-complete', args.binary, [[read], [('write', dict(good[1], complete=False))], [verify]], True, True, 40),
        ('failed-check-repair', args.binary, [[read], [bad], [read], [fused]], True, True, 40),
        ('failed-check-stop', args.binary, [[read], [bad], []], False, True, 40),
        ('fresh-read-required', args.binary, [[fused], []], False, True, 40),
        ('forbidden-path', args.binary, [[('write', dict(path='acceptance.py', content='print("BYPASS")\n', complete=True))]], False, False, 40),
        ('nonfinal-atomic-rejection', args.binary, [[read], [fused, read], []], False, True, 40),
        ('expanded-tool-budget', args.binary, [[read], [fused]], False, False, 2),
    ]
    for name, binary, steps, applied, model_ok, budget in cases:
        run = execute(binary.resolve(strict=True), profile, base/name, files, ['value.py'], steps,
                      tool_budget=budget, expected_model_ok=model_ok)
        result = run['result']
        assert bool(result['ok']) == applied, (name, result)
        assert ((result.get('delivery') or {}).get('status') == 'applied') == applied, (name, result)
        assert (run['source']/'value.py').read_text() == ('value = 7\n' if applied else files['value.py'])
        assert (run['source']/'acceptance.py').read_text() == files['acceptance.py']
        if name in ['write-complete', 'edit-complete', 'failed-check-repair']:
            assert result['delivery']['acceptance_mode'] == 'verified-model-snapshot', result
            last = result['turns'][-1]
            assert len(last['tool_results']) == 2, last
            assert all(r['ok'] for r in last['tool_results'])
            assert last['tool_results'][-1]['checks'][0]['passed'] is True
        if name in ['nonfinal-atomic-rejection', 'expanded-tool-budget']:
            assert not result['turns'][1]['tool_results'], result
            assert not run['checks'], result
        if name == 'failed-check-repair':
            assert len([c for r in run['checks'] for c in r['checks'] if not c['passed']]) == 1
            assert 'VALUE_MUST_BE_7' in json.dumps(run['requests'][2])
            history = run['requests'][2]['messages']
            generated = [call for m in history if m['role']=='assistant' for call in m.get('tool_calls', [])
                         if call['id'].startswith('sky_verify_')]
            assert len(generated) == 1 and generated[0]['function']['name'] == 'code_verify', history
            assert any(m['role']=='tool' and m.get('tool_call_id')==generated[0]['id'] for m in history)
        schemas[name] = run['requests'][0]['tools']
        rows.append(dict(name=name, passed=True, applied=applied, model_ok=model_ok,
                         raw_model_requests=len(run['requests']),
                         canonical_tool_results=sum(len(t['tool_results']) for t in result['turns']),
                         native_executions=run['native_executions'], fixture=str(base/name)))
        print(json.dumps(rows[-1]), flush=True)

    # A failing mutation cannot complete even if checks on the old artifact pass.
    already_correct = dict(files, **{'value.py': 'value = 7\n'})
    run = execute(args.binary.resolve(strict=True), profile, base/'failed-mutation-passing-check',
                  already_correct, ['value.py'], [[fused], []])
    first = run['result']['turns'][0]['tool_results']
    assert first[0]['ok'] is False and first[1]['checks'][0]['passed'] is True, first
    assert len(run['requests']) == 2, 'Failed mutation was treated as implicit completion'
    if run['result'].get('delivery'):
        assert run['result']['delivery']['acceptance_mode'] != 'verified-model-snapshot'
    rows.append(dict(name='failed-mutation-passing-check', passed=True, raw_model_requests=2))

    multi = dict(files, **{'TASK.md': 'Set value.py to 7 and other.py to 9.\n', 'other.py': 'other = 0\n',
        'acceptance.py': 'from value import value\nfrom other import other\nassert (value, other)==(7,9)\n'})
    run = execute(args.binary.resolve(strict=True), profile, base/'multiple-writes', multi,
        ['value.py','other.py'], [[read, ('read', dict(path='other.py'))],
        [good, ('write', dict(path='other.py', content='other = 9\n', complete=True))]])
    assert run['result']['ok'] and len(run['requests'])==2, run['result']
    assert len(run['result']['turns'][-1]['tool_results'])==3
    assert (run['source']/'value.py').read_text()=='value = 7\n'
    assert (run['source']/'other.py').read_text()=='other = 9\n'
    rows.append(dict(name='multiple-writes', passed=True, raw_model_requests=2, canonical_final_calls=3))

    # The treatment's only tool-schema delta is the optional mutation flag and
    # its trusted description; no other tools gain authority or parameters.
    control = copy.deepcopy(schemas['control-ordinary'])
    treatment = copy.deepcopy(schemas['write-complete'])
    for old, new in zip(control, treatment, strict=True):
        f = new['function']
        if f['name'] in ['edit','write']:
            assert f['parameters']['properties'].pop('complete')['type']=='boolean'
            f['description'] = old['function']['description']
    assert treatment == control
    save(args.output, dict(passed=True, rows=rows, base=str(base), external_model_requests=0,
         new_provider_tokens=0, model_quality_measured=False, real_model_savings_measured=False,
         binary_sha256=hashlib.sha256(args.binary.read_bytes()).hexdigest(),
         control_binary_sha256=hashlib.sha256(args.control_binary.read_bytes()).hexdigest()))


if __name__ == '__main__':
    main()

