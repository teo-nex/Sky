# SPDX-License-Identifier: MPL-2.0
"""Exercise optional single-edit SHA through the native CLI and loopback SSE."""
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
    parser.add_argument('--advertised-sha', action='store_true', help='Profile exposes the compatibility SHA field in the schema')
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    assert not args.output.exists()
    root = Path(tempfile.mkdtemp(prefix='single-edit-sha-', dir=args.output.parent))
    original = 'OLD\r\n界🦀\r\n'.encode()
    good = original.replace(b'OLD', b'GOOD')
    final = good.replace(b'GOOD', b'FINAL')
    digest = hashlib.sha256(original).hexdigest()
    good_digest = hashlib.sha256(good).hexdigest()
    read = ('read', dict(path='a.txt'), None, original)
    edit = dict(action='replace', path='a.txt', old='OLD', new='GOOD', sha256=digest)
    cases = {
        'current_sha_and_write_receipt': [read, ('edit', edit, None, good),
            ('edit', dict(action='replace', path='a.txt', old='GOOD', new='FINAL', sha256=good_digest), None, final)],
        'stale_sha_then_correct': [read, ('edit', dict(edit, sha256='0'*64), 'STALE_READ', original),
            ('edit', edit, None, good)],
        'hash_without_read_then_read': [('edit', edit, 'STALE_READ', original), read,
            ('edit', edit, None, good)],
        'delete_current_sha': [read, ('edit', dict(action='delete', path='a.txt', new='', sha256=digest), None, None)],
    }
    if args.feature_disabled:
        cases = {'default_rejects_sha': [read, ('edit', edit, 'INVALID_ARGUMENTS', original),
            ('edit', {k: v for k, v in edit.items() if k != 'sha256'}, None, good)]}
    rows = []
    for name, steps in cases.items():
        directory = root / name
        directory.mkdir(mode=0o700)
        source = directory / 'source'
        source.mkdir(mode=0o700)
        (source / 'a.txt').write_bytes(original)
        budget = dict(model_calls=8, tool_calls=16, seconds=90, context_chars=192000)
        draft = dict(schema_version=2, task_id='single-sha-' + name, goal='Update selected text in a.txt.',
            inputs=['a.txt'], scope=dict(write=['a.txt']), checks=['qa'], commands=[],
            context=dict(summary='Offline native protocol regression.'),
            requirements=[dict(source='user', text='Change only a.txt.', checks=['qa'])], budgets=budget)
        policy = dict(read=['a.txt'], write=['a.txt'],
            checks=[dict(id='qa', argv=['python3', '-B', '-c', 'pass'], cwd='.', timeout=10)],
            commands=[], budgets=budget)
        request = dict(messages=[dict(role='user', content='Execute the sealed task.')],
            limits=dict(max_turns=8, max_tool_calls=16, max_context_bytes=192000), timeout_ms=60000)
        env = dict(PATH='/usr/bin:/bin', HOME=str(directory), LANG='C',
            SKY_SINGLE_SHA_FIXTURE_KEY='synthetic-loopback-only')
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
        received, sent, errors = [], [], []

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *unused):
                pass

            def do_POST(self):
                try:
                    body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
                    received.append(body)
                    step = len(received) - 1
                    if step == 0:
                        tools = body['tools']
                        changes = [t['function'] for t in tools if t['function']['name'] in ['edit', 'code_change']]
                        assert len(changes) == 1, tools
                        advertised = 'sha256' in changes[0]['parameters']['properties']
                        assert advertised == args.advertised_sha, changes[0]
                    else:
                        previous_tool, _, expected_code, expected_bytes = steps[step - 1]
                        replies = [m['content'] for m in body['messages']
                            if m['role'] == 'tool' and m.get('tool_call_id') == f'single_sha_{step - 1}']
                        assert len(replies) == 1, replies
                        # Native read returns a JSON header followed by numbered
                        # source text. Mutation replies are complete JSON objects.
                        reply, end = json.JSONDecoder().raw_decode(replies[0])
                        if previous_tool != 'read':
                            assert not replies[0][end:].strip(), replies[0]
                        if expected_code:
                            assert reply['ok'] is False and reply['code'] == expected_code, reply
                        else:
                            assert reply['ok'] is True, reply
                        candidate = directory / 'state/prepared/workspace/a.txt'
                        if expected_bytes is None:
                            assert not candidate.exists(), 'Delete left the candidate in place'
                        else:
                            assert candidate.read_bytes() == expected_bytes, 'Unexpected candidate bytes'
                    assert step <= len(steps), 'Unexpected additional request'
                    message = dict(role='assistant', content='Fixture finished.')
                    if step < len(steps):
                        tool, arguments, _, _ = steps[step]
                        message = dict(role='assistant', content='', tool_calls=[dict(index=0,
                            id=f'single_sha_{step}', type='function',
                            function=dict(name=tool, arguments=json.dumps(arguments)))])
                    event = dict(choices=[dict(index=0, delta=message,
                        finish_reason='tool_calls' if step < len(steps) else 'stop')],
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
            api_key_env='SKY_SINGLE_SHA_FIXTURE_KEY', max_output_tokens=12000,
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
        (directory / 'stdout.json').write_bytes(process.stdout)
        (directory / 'stderr.txt').write_bytes(process.stderr)
        (directory / 'requests.json').write_text(json.dumps(received, ensure_ascii=False, indent=2), encoding='utf-8')
        (directory / 'responses.json').write_text(json.dumps(sent, ensure_ascii=False, indent=2), encoding='utf-8')
        result = json.loads(process.stdout)
        assert not errors and not thread.is_alive(), (errors, result)
        assert result['error'] is None, result
        assert len(received) == len(steps) + 1, result
        assert (source / 'a.txt').read_bytes() == original, 'Fixture changed original project'
        rows.append(dict(case=name, passed=True, scripted_requests=len(received),
            original_project_unchanged=True, same_history=True, default_build=args.feature_disabled))
        print(json.dumps(rows[-1]), flush=True)
    with args.output.open('x', encoding='utf-8') as output:
        json.dump(dict(passed=True, cases=rows, base=str(root),
            binary_sha256=hashlib.sha256(binary.read_bytes()).hexdigest(), external_model_requests=0),
            output, ensure_ascii=False, indent=2)


if __name__ == '__main__':
    main()
