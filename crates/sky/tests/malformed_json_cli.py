# Sky by NEXCORE - Created by Teo
# SPDX-License-Identifier: MPL-2.0
"""Actual CLI, loopback SSE only: malformed argument recovery and atomic rejection."""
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
    base = Path(tempfile.mkdtemp(prefix='malformed-json-', dir=args.output.parent))
    rows = []
    cases = {
        'once': (['bad', 'read', 'stop'], None),
        'mixed_batch_atomic': (['mixed', 'read', 'stop'], None),
        'twice_nonconsecutive': (['bad', 'read', 'bad', 'stop'], None),
        'third_rejected': (['bad', 'bad', 'bad'], 'INVALID_TOOL_JSON_LIMIT'),
        'turn_budget': (['bad'], 'TURN_BUDGET_EXCEEDED'),
        'tool_budget': (['mixed'], 'TOOL_BUDGET_EXCEEDED'),
        'context_guard': (['large_bad'], 'CONTEXT_LIMIT'),
        'missing_done': (['missing_done'], 'PROTOCOL_ERROR'),
        'missing_usage': (['missing_usage'], 'PROTOCOL_ERROR'),
        'partial_usage': (['partial_usage'], 'PROTOCOL_ERROR'),
        'unknown_name': (['unknown_name'], 'PROTOCOL_ERROR'),
        'duplicate_ids': (['duplicate_ids'], 'PROTOCOL_ERROR'),
        'bad_type': (['bad_type'], 'PROTOCOL_ERROR'),
        'scalar_arguments': (['scalar_arguments'], 'PROTOCOL_ERROR'),
        'secret_arguments': (['secret_arguments'], 'SECRET_LEAK'),
        'secret_reasoning': (['secret_reasoning'], 'SECRET_LEAK'),
    }
    if args.feature_disabled:
        cases = {'default_preserves_terminal_error': (['mixed'], 'PROTOCOL_ERROR')}
    key = 'offline-fixture-secret-for-json-recovery'
    for name, (sequence, expected_error) in cases.items():
        directory = base / name
        directory.mkdir(mode=0o700)
        project = directory / 'source'
        project.mkdir(mode=0o700)
        (project / 'sample.txt').write_text('SAFE\n')
        (project / 'TASK.md').write_text('Read sample.txt; keep it unchanged.\n')
        budget = dict(model_calls=32, tool_calls=96, seconds=600, context_chars=192000)
        draft = dict(schema_version=2, task_id='json-' + name, goal='Read sample.txt and preserve it.',
                     inputs=['sample.txt', 'TASK.md'], scope={'write': ['sample.txt']},
                     checks=['qa'], commands=['build'], context={'summary': 'Offline protocol fixture.'},
                     requirements=[dict(text='Preserve the file.', source='TASK.md', checks=['qa'])], budgets=budget)
        check = dict(id='qa', argv=['python3', '-B', '-c', 'pass'], cwd='.', timeout=10)
        policy = dict(read=draft['inputs'], write=['sample.txt'], checks=[check],
                      commands=[dict(check, id='build')], budgets=budget)
        request = dict(messages=[dict(role='user', content='Execute the sealed task contract.')],
                       limits=dict(max_turns=32, max_tool_calls=96, max_context_bytes=192000), timeout_ms=30000)
        if name == 'turn_budget': request['limits']['max_turns'] = 1
        if name == 'tool_budget': request['limits']['max_tool_calls'] = 2
        if name == 'context_guard': request['limits']['max_context_bytes'] = 12000
        env = dict(PATH='/usr/bin:/bin', HOME=str(directory), LANG='C', SKY_JSON_KEY=key)
        if os.name == 'nt':
            for variable in ['PATH', 'SystemRoot', 'WINDIR', 'TEMP', 'TMP']:
                if variable in os.environ:
                    env[variable] = os.environ[variable]
        for stem, value in [('draft', draft), ('operator', policy), ('request', request)]:
            (directory / (stem + '.json')).write_text(json.dumps(value))
        seal = subprocess.run([str(binary), 'contract', 'seal', '--contract', str(directory / 'draft.json'),
                               '--project', str(project), '--operator', str(directory / 'operator.json')],
                              env=env, capture_output=True, timeout=20)
        sealed = json.loads(seal.stdout)
        assert sealed['ok'], sealed
        (directory / 'task.contract').write_text(json.dumps(sealed['contract']))
        received, sent = [], []

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *unused): pass

            def do_POST(self):
                payload = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
                received.append(payload)
                action = sequence[len(received) - 1]
                n = len(received)
                def call(tool, raw, index=0, call_id=None):
                    return dict(index=index, id=call_id or f'call_{n}_{index}', type='function',
                                function=dict(name=tool, arguments=raw))
                calls = []
                content, reasoning = 'original content', 'original reasoning'
                finish = 'stop'
                if action != 'stop':
                    finish = 'tool_calls'
                    calls = [call('read', '{"path":"unterminated')]
                if action in ('mixed', 'duplicate_ids'):
                    calls = [call('read', '{ "path": "sample.txt" }'), call('edit', '{"new":"unterminated', 1)]
                if action == 'duplicate_ids': calls[1]['id'] = calls[0]['id']
                if action == 'read': calls = [call('read', '{"path":"sample.txt"}')]
                if action == 'unknown_name': calls[0]['function']['name'] = 'unadvertised'
                if action == 'bad_type': calls[0]['type'] = 'invalid'
                if action == 'scalar_arguments': calls[0]['function']['arguments'] = '[]'
                if action == 'secret_arguments': calls[0]['function']['arguments'] += key
                if action == 'secret_reasoning': reasoning += key
                if action == 'large_bad': calls[0]['function']['arguments'] += 'x' * 12000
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

        server = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        (directory / 'client.json').write_text(json.dumps(dict(
            base_url=f'http://127.0.0.1:{server.server_port}/v1', model='fixture', api_key_env='SKY_JSON_KEY',
            max_output_tokens=12000, reasoning_effort='low')))
        try:
            result_process = subprocess.run([str(binary), 'model', '--contract', str(directory / 'task.contract'),
                '--project', str(project), '--operator', str(directory / 'operator.json'),
                '--state', str(directory / 'state'), '--config', str(directory / 'client.json'),
                '--request', str(directory / 'request.json')], env=env, capture_output=True, timeout=40)
        finally:
            server.shutdown(); server.server_close(); thread.join(5)
        for filename, data in [('stdout.json', result_process.stdout), ('stderr.txt', result_process.stderr)]:
            (directory / filename).write_bytes(data)
        (directory / 'requests.json').write_text(json.dumps(received, indent=2))
        (directory / 'responses.json').write_text(json.dumps(sent, indent=2))
        result = json.loads(result_process.stdout)
        assert result['error'] == expected_error, (name, result)
        assert len(received) == len(sequence), (name, len(received), result)
        assert (project / 'sample.txt').read_text() == 'SAFE\n'
        candidate = directory / 'state/prepared/workspace/sample.txt'
        if candidate.exists(): assert candidate.read_text() == 'SAFE\n'
        assert result['tools_used'] == sequence.count('read'), (name, result)
        for i, action in enumerate(sequence):
            if action not in ('bad', 'mixed', 'large_bad') or args.feature_disabled: continue
            outcome = result['turns'][i]
            assert outcome['error'] == 'INVALID_TOOL_JSON', (name, outcome)
            assert outcome['usage'] == sent[i]['usage'], (name, outcome)
            raw = outcome['rejected_tool_turn']
            assert raw == {k: v for k, v in sent[i]['choices'][0]['delta'].items() if k != 'tool_calls'} | {
                'tool_calls': [{k: v for k, v in c.items() if k != 'index'} for c in sent[i]['choices'][0]['delta']['tool_calls']]}
            assert outcome['tool_calls'] == [] and outcome['tool_results'] == []
            if i + 1 < len(sequence):
                history = received[i + 1]['messages']
                index = next(k for k, m in enumerate(history) if m.get('role') == 'assistant'
                             and m.get('tool_calls', [{}])[0].get('id') == raw['tool_calls'][0]['id'])
                assert history[index] == raw
                for j, call_value in enumerate(raw['tool_calls']):
                    reply = history[index + 1 + j]
                    assert reply['tool_call_id'] == call_value['id']
                    content = json.loads(reply['content'])
                    assert content['ok'] is False and content['side_effects'] is False
                    assert content['code'] == ('TURN_NOT_EXECUTED' if action == 'mixed' and j == 0 else 'INVALID_TOOL_JSON')
        rows.append(dict(case=name, passed=True, requests=len(received), error=result['error'],
                         executed_tools=result['tools_used'], rejected_batches=sum(t.get('error') == 'INVALID_TOOL_JSON' for t in result['turns'])))
        print(json.dumps(rows[-1]), flush=True)
    with args.output.open('x') as output:
        json.dump(dict(passed=True, checks=rows, base=str(base), binary_sha256=hashlib.sha256(binary.read_bytes()).hexdigest(),
                       external_model_requests=0, feature_disabled=args.feature_disabled), output, indent=2)
        output.write('\n')


if __name__ == '__main__': main()
