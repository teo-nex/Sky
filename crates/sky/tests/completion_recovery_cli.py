# Sky by NEXCORE - Created by Teo
# SPDX-License-Identifier: MPL-2.0
"""Actual CLI with loopback SSE: lossless, bounded, nonexecuting batch recovery."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--feature-disabled', action='store_true')
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    assert not args.output.exists()
    base = Path(tempfile.mkdtemp(prefix='completion-position-', dir=args.output.parent))
    cases = {
        'once': (['bad', 'read', 'stop'], None, 1),
        'corrected_explicitly': (['read', 'bad', 'fixed', 'stop'], None, 3),
        'two_nonconsecutive': (['bad', 'read', 'bad', 'stop'], None, 1),
        'third_rejected': (['bad', 'bad', 'bad'], 'INVALID_COMPLETE_POSITION_LIMIT', 0),
        'shared_json_budget': (['json_bad', 'bad', 'bad'], 'INVALID_COMPLETE_POSITION_LIMIT', 0),
        'json_then_completion': (['json_bad', 'bad', 'read', 'stop'], None, 1),
        'turn_budget': (['bad'], 'TURN_BUDGET_EXCEEDED', 0),
        'tool_budget': (['bad'], 'TOOL_BUDGET_EXCEEDED', 0),
        'context_guard': (['large'], 'CONTEXT_LIMIT', 0),
        'missing_done': (['missing_done'], 'PROTOCOL_ERROR', 0),
        'missing_usage': (['missing_usage'], 'PROTOCOL_ERROR', 0),
        'partial_usage': (['partial_usage'], 'PROTOCOL_ERROR', 0),
        'duplicate_ids': (['duplicate_ids'], 'PROTOCOL_ERROR', 0),
        'secret_arguments': (['secret_arguments'], 'SECRET_LEAK', 0),
        'secret_reasoning': (['secret_reasoning'], 'SECRET_LEAK', 0),
        'unadvertised': (['unadvertised'] * 3, 'INVALID_TURN', 0),
        'wrong_flag_type': (['wrong_flag_type'] * 3, 'INVALID_TURN', 0),
    }
    if args.feature_disabled:
        cases = {'feature_disabled': (['bad', 'stop'], None, 2)}
    key = 'offline-completion-position-secret'
    rows = []
    for name, (sequence, expected_error, expected_tools) in cases.items():
        directory = base / name
        directory.mkdir(mode=0o700)
        project = directory / 'source'
        project.mkdir(mode=0o700)
        (project / 'sample.txt').write_text('SAFE\n')
        (project / 'TASK.md').write_text('Preserve sample.txt as SAFE.\n')
        budget = dict(model_calls=32, tool_calls=96, seconds=600, context_chars=192000)
        draft = dict(schema_version=2, task_id='completion-' + name, goal='Preserve sample.txt.',
            inputs=['sample.txt', 'TASK.md'], scope={'write': ['sample.txt']}, checks=['qa'], commands=['build'],
            context={'summary': 'Offline protocol fixture.'},
            requirements=[dict(text='Preserve sample.txt.', source='TASK.md', checks=['qa'])], budgets=budget)
        check = dict(id='qa', argv=['python3', '-B', '-c', 'pass'], cwd='.', timeout=10)
        policy = dict(read=draft['inputs'], write=['sample.txt'], checks=[check], commands=[dict(check, id='build')], budgets=budget)
        request = dict(messages=[dict(role='user', content='Execute the sealed task contract.')],
            limits=dict(max_turns=32, max_tool_calls=96, max_context_bytes=192000), timeout_ms=30000, cancelled=False)
        if name == 'turn_budget': request['limits']['max_turns'] = 1
        if name == 'tool_budget': request['limits']['max_tool_calls'] = 1
        if name == 'context_guard': request['limits']['max_context_bytes'] = 8000
        for stem, value in [('draft', draft), ('operator', policy), ('request', request)]:
            (directory / (stem + '.json')).write_text(json.dumps(value))
        env = dict(PATH=os.environ.get('PATH', ''), HOME=str(directory), LANG='C', SKY_REVIEW_KEY='loopback-synthetic', SKY_JSON_KEY=key)
        if os.name == 'nt':
            for variable in ['SystemRoot', 'WINDIR', 'TEMP', 'TMP']:
                if variable in os.environ:
                    env[variable] = os.environ[variable]
        seal = subprocess.run([str(binary), 'contract', 'seal', '--contract', str(directory / 'draft.json'),
            '--project', str(project), '--operator', str(directory / 'operator.json')], env=env, capture_output=True, timeout=20)
        sealed = json.loads(seal.stdout)
        assert sealed['ok'], sealed
        (directory / 'task.contract').write_text(json.dumps(sealed['contract']))
        received, sent, handler_errors = [], [], []

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *unused): pass

            def do_POST(self):
                try:
                    body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
                    received.append(body)
                    assert len(received) <= len(sequence), (name, len(received))
                    action = sequence[len(received) - 1]
                    calls = []
                    content, reasoning, finish = 'original content', 'original reasoning', 'tool_calls'

                    def call(tool, raw, index=0):
                        return dict(index=index, id=f'call_{len(received)}_{index}', type='function',
                            function=dict(name=tool, arguments=raw))

                    if action == 'stop': finish = 'stop'
                    elif action == 'read': calls = [call('read', '{"path":"sample.txt"}')]
                    elif action == 'fixed':
                        calls = [call('write', json.dumps(dict(path='sample.txt', content='SAFE\n'))),
                            call('write', json.dumps(dict(path='sample.txt', content='SAFE\n')), 1)]
                    elif action == 'json_bad': calls = [call('write', '{"content":"unterminated')]
                    else:
                        raw = ' { "path" : "sample.txt", "content" : "MUST_NOT_BE_WRITTEN", "complete" : true } '
                        calls = [call('write', raw), call('write', '{ "path":"sample.txt", "content":"ALSO_MUST_NOT_BE_WRITTEN" }', 1)]
                        if action == 'large': calls[1]['function']['arguments'] = json.dumps(dict(path='sample.txt', content='x' * 16000))
                        if action == 'duplicate_ids': calls[1]['id'] = calls[0]['id']
                        if action == 'secret_arguments': calls[0]['function']['arguments'] = raw.replace('MUST_NOT_BE_WRITTEN', key)
                        if action == 'secret_reasoning': reasoning += key
                        if action == 'unadvertised': calls[1]['function']['name'] = 'unadvertised'
                        if action == 'wrong_flag_type': calls[0]['function']['arguments'] = raw.replace('true', '"true"')
                    message = dict(role='assistant', content=content, reasoning_content=reasoning)
                    if calls: message['tool_calls'] = calls
                    event = dict(choices=[dict(index=0, delta=message, finish_reason=finish)],
                        usage=dict(prompt_tokens=11, completion_tokens=17, total_tokens=28,
                            completion_tokens_details=dict(reasoning_tokens=13)))
                    if action == 'missing_usage': event.pop('usage')
                    if action == 'partial_usage': event['usage'].pop('total_tokens')
                    sent.append(event)
                    ending = '' if action == 'missing_done' else 'data: [DONE]\n\n'
                    data = ('data: ' + json.dumps(event) + '\n\n' + ending).encode()
                    self.send_response(200)
                    self.send_header('Content-Type', 'text/event-stream')
                    self.send_header('Content-Length', str(len(data)))
                    self.end_headers()
                    self.wfile.write(data)
                except BaseException as error:
                    handler_errors.append(repr(error))
                    raise

        server = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        (directory / 'client.json').write_text(json.dumps(dict(base_url=f'http://127.0.0.1:{server.server_port}/v1',
            model='fixture', api_key_env='SKY_JSON_KEY', max_output_tokens=12000, reasoning_effort='low')))
        try:
            process = subprocess.run([str(binary), 'model', '--contract', str(directory / 'task.contract'),
                '--project', str(project), '--operator', str(directory / 'operator.json'), '--state', str(directory / 'state'),
                '--config', str(directory / 'client.json'), '--request', str(directory / 'request.json')], env=env, capture_output=True, timeout=45)
        finally:
            server.shutdown(); server.server_close(); thread.join(5)
        (directory / 'stdout.json').write_bytes(process.stdout)
        (directory / 'stderr.txt').write_bytes(process.stderr)
        (directory / 'requests.json').write_text(json.dumps(received, indent=2))
        (directory / 'responses.json').write_text(json.dumps(sent, indent=2))
        assert not handler_errors, (name, handler_errors)
        result = json.loads(process.stdout)
        assert result['error'] == expected_error, (name, result)
        assert len(received) == len(sequence), (name, len(received), result)
        assert result['tools_used'] == expected_tools, (name, result)
        if args.feature_disabled:
            assert result['turns'][0]['error'] is None
            assert [v['code'] for v in result['turns'][0]['tool_results']] == ['INVALID_ARGUMENTS', 'STALE_READ']
            assert all(v['ok'] is False for v in result['turns'][0]['tool_results'])
            assert not any('rejected_tool_turn' in t for t in result['turns'])
        assert (project / 'sample.txt').read_text() == 'SAFE\n'
        candidate = directory / 'state/prepared/workspace/sample.txt'
        if candidate.exists(): assert candidate.read_text() == 'SAFE\n', name
        for i, action in enumerate(sequence):
            if args.feature_disabled or action not in ('bad', 'large'): continue
            outcome = result['turns'][i]
            code = 'TOOL_BUDGET_EXCEEDED' if name == 'tool_budget' else 'INVALID_COMPLETE_POSITION'
            assert outcome['error'] == code, (name, outcome)
            assert outcome['usage'] == sent[i]['usage']
            assert outcome['tool_calls'] == [] and outcome['tool_results'] == []
            raw = outcome['rejected_tool_turn']
            original = sent[i]['choices'][0]['delta']
            assert raw == original | {'tool_calls': [{k: v for k, v in c.items() if k != 'index'} for c in original['tool_calls']]}
            if i + 1 < len(sequence):
                history = received[i + 1]['messages']
                pos = next(k for k, m in enumerate(history) if m.get('role') == 'assistant'
                    and m.get('tool_calls', [{}])[0].get('id') == raw['tool_calls'][0]['id'])
                assert history[pos] == raw, (name, 'AUTHENTIC_REJECTED_BATCH_WAS_LOST')
                for j, call_value in enumerate(raw['tool_calls']):
                    reply = history[pos + 1 + j]
                    assert reply['tool_call_id'] == call_value['id']
                    value = json.loads(reply['content'])
                    assert value['ok'] is False and value['side_effects'] is False
                    assert value['code'] == ('INVALID_COMPLETE_POSITION' if j == 0 else 'TURN_NOT_EXECUTED')
                    assert 'only on the last mutation' in value['message']
        rows.append(dict(case=name, passed=True, requests=len(received), error=result['error'], executed_tools=result['tools_used']))
        print(json.dumps(rows[-1]), flush=True)
    with args.output.open('x') as f:
        json.dump(dict(passed=True, checks=rows, base=str(base), binary_sha256=hashlib.sha256(binary.read_bytes()).hexdigest(), external_model_requests=0), f, indent=2)
        f.write('\n')


if __name__ == '__main__': main()
