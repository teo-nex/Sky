# SPDX-License-Identifier: MPL-2.0
"""Native loopback regression: correct a stale read cursor within the same budget."""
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
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    assert not args.output.exists()
    root = Path(tempfile.mkdtemp(prefix='stale-read-', dir=args.output.parent))
    original = ''.join(f'line {i:04d}: literal source 界🦀\r\n' for i in range(1, 901)).encode()
    digest = hashlib.sha256(original).hexdigest()
    rows = []
    for name, exhaust in [('correct_cursor', False), ('stale_cursor_exhausts_budget', True)]:
        directory = root / name
        directory.mkdir(mode=0o700)
        source = directory / 'source'
        source.mkdir(mode=0o700)
        (source / 'a.txt').write_bytes(original)
        budget = dict(model_calls=4, tool_calls=4, seconds=90, context_chars=192000)
        draft = dict(schema_version=2, task_id='stale-read-' + name, goal='Inspect a.txt.',
            inputs=['a.txt'], scope=dict(write=['a.txt']), checks=['qa'], commands=[],
            context=dict(summary='Offline native protocol regression.'),
            requirements=[dict(source='user', text='Inspect a.txt without changing it.', checks=['qa'])],
            budgets=budget)
        policy = dict(read=['a.txt'], write=['a.txt'],
            checks=[dict(id='qa', argv=['python3', '-B', '-c', 'pass'], cwd='.', timeout=10)],
            commands=[], budgets=budget)
        request = dict(messages=[dict(role='user', content='Execute the sealed task.')],
            limits=dict(max_turns=4, max_tool_calls=4, max_context_bytes=192000), timeout_ms=60000)
        env = dict(PATH='/usr/bin:/bin', HOME=str(directory), LANG='C',
            SKY_STALE_READ_FIXTURE_KEY='synthetic-loopback-only')
        if os.name == 'nt':
            for variable in ['PATH', 'SystemRoot', 'WINDIR', 'TEMP', 'TMP']:
                if variable in os.environ:
                    env[variable] = os.environ[variable]
        for stem, value in [('draft', draft), ('operator', policy), ('request', request)]:
            (directory / (stem + '.json')).write_text(json.dumps(value), encoding='utf-8')
        seal = subprocess.run([str(binary), 'contract', 'seal', '--contract', str(directory / 'draft.json'),
            '--project', str(source), '--operator', str(directory / 'operator.json')],
            env=env, capture_output=True, timeout=20)
        sealed = json.loads(seal.stdout)
        assert sealed['ok'], sealed
        (directory / 'task.contract').write_text(json.dumps(sealed['contract']), encoding='utf-8')
        received, sent, errors, cursors = [], [], [], []

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *unused):
                pass

            def do_POST(self):
                try:
                    body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
                    received.append(body)
                    step = len(received) - 1
                    assert step < 4, 'Budget allowed an additional provider request'
                    for previous in range(step):
                        call_id = f'stale_read_{previous}'
                        replies = [m['content'] for m in body['messages']
                            if m['role'] == 'tool' and m.get('tool_call_id') == call_id]
                        calls = [c for m in body['messages'] if m['role'] == 'assistant'
                            for c in m.get('tool_calls', []) if c['id'] == call_id]
                        assert len(replies) == len(calls) == 1, 'Lost or duplicated same-session history'
                    if step:
                        text = replies[0]
                        reply, end = json.JSONDecoder().raw_decode(text)
                        if step == 1:
                            assert reply['ok'] and reply['truncated'] and reply['next'], reply
                            # Default wire omits the separate SHA field. The
                            # authentic next cursor still binds the full SHA.
                            assert reply.get('sha256', digest) == digest, reply
                            assert text[end:].strip(), 'Read lost its literal source'
                            cursor = reply['next']
                            assert cursor.startswith(digest + ':'), cursor
                            bad = ('0' if cursor[0] != '0' else '1') + cursor[1:]
                            assert sum(a != b for a, b in zip(cursor, bad)) == 1
                            cursors.extend([cursor, bad])
                        elif exhaust or step == 2:
                            assert reply['ok'] is False and reply['code'] == 'STALE_READ', reply
                            assert set(reply) == {'id', 'ok', 'code', 'message'}, reply
                            assert 'Copy path and cursor exactly' in reply['message'], reply
                            assert not text[end:].strip(), 'Stale read leaked file content'
                            assert 'literal source' not in text, 'Stale read leaked file content'
                        else:
                            assert reply['ok'] and text[end:].strip(), reply
                        candidate = directory / 'state/prepared/workspace/a.txt'
                        assert candidate.read_bytes() == original, 'Read changed the candidate'
                    finish = not exhaust and step == 3
                    message = dict(role='assistant', content='Fixture finished.')
                    if not finish:
                        arguments = dict(path='a.txt')
                        if step:
                            arguments['cursor'] = cursors[1 if exhaust or step == 1 else 0]
                        message = dict(role='assistant', content='', tool_calls=[dict(index=0,
                            id=f'stale_read_{step}', type='function',
                            function=dict(name='read', arguments=json.dumps(arguments)))])
                    event = dict(choices=[dict(index=0, delta=message,
                        finish_reason='stop' if finish else 'tool_calls')],
                        usage=dict(prompt_tokens=11, completion_tokens=17, total_tokens=28))
                    sent.append(event)
                    wire = ('data: ' + json.dumps(event) + '\n\ndata: [DONE]\n\n').encode()
                    self.send_response(200)
                    self.send_header('Content-Type', 'text/event-stream')
                    self.send_header('Content-Length', str(len(wire)))
                    self.end_headers()
                    self.wfile.write(wire)
                except Exception as error:
                    errors.append(repr(error))
                    self.send_error(500)

        server = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        (directory / 'client.json').write_text(json.dumps(dict(
            base_url=f'http://127.0.0.1:{server.server_port}/v1', model='fixture',
            api_key_env='SKY_STALE_READ_FIXTURE_KEY', max_output_tokens=12000,
            reasoning_effort='low')), encoding='utf-8')
        try:
            process = subprocess.run([str(binary), 'model', '--contract', str(directory / 'task.contract'),
                '--project', str(source), '--operator', str(directory / 'operator.json'),
                '--state', str(directory / 'state'), '--config', str(directory / 'client.json'),
                '--request', str(directory / 'request.json')], env=env, capture_output=True, timeout=75)
        finally:
            server.shutdown()
            server.server_close()
            thread.join(5)
        for filename, data in [('stdout.json', process.stdout), ('stderr.txt', process.stderr),
                ('requests.json', json.dumps(received, ensure_ascii=False, indent=2).encode()),
                ('responses.json', json.dumps(sent, ensure_ascii=False, indent=2).encode())]:
            (directory / filename).write_bytes(data)
        result = json.loads(process.stdout)
        assert not errors and not thread.is_alive(), (errors, result)
        assert result['error'] == ('TURN_BUDGET_EXCEEDED' if exhaust else None), result
        assert len(received) == 4, result
        assert (source / 'a.txt').read_bytes() == original, 'Fixture changed original project'
        rows.append(dict(case=name, passed=True, scripted_requests=len(received),
            original_project_unchanged=True, candidate_unchanged=True, same_history=True,
            stale_reply_no_content=True, model_call_budget=4))
        print(json.dumps(rows[-1]), flush=True)
    with args.output.open('x', encoding='utf-8') as output:
        json.dump(dict(passed=True, cases=rows, base=str(root),
            binary_sha256=hashlib.sha256(binary.read_bytes()).hexdigest(), external_model_requests=0),
            output, ensure_ascii=False, indent=2)


if __name__ == '__main__':
    main()
