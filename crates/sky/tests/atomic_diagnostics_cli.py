# SPDX-License-Identifier: MPL-2.0
"""Actual native CLI and loopback SSE; no model-provider calls or credentials."""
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
    root = Path(tempfile.mkdtemp(prefix='atomic-diagnostics-', dir=args.output.parent))
    cases = [
        ('late_missing', [('OLD', 'STAGED_PRIVATE'), ('absent', 'BROKEN_PRIVATE')], 2, 'zero matches', False),
        ('staged_ambiguity', [('OLD', 'same same'), ('same', 'BROKEN_PRIVATE')], 2, 'more than once', False),
        ('overlap', [('OLD', 'aaa'), ('aa', 'BROKEN_PRIVATE')], 2, 'overlapping matches', False),
        ('first_missing', [('absent', 'BROKEN_PRIVATE'), ('OLD', 'STAGED_PRIVATE')], 1, 'zero matches', False),
    ]
    if args.feature_disabled:
        cases = cases[:1]
    rows = []
    for name, edits, failed_index, reason, complete in cases:
        directory = root / name
        directory.mkdir(mode=0o700)
        source = directory / 'source'
        source.mkdir(mode=0o700)
        original = 'OLD\r\n界🦀\r\n'.encode()
        (source / 'a.txt').write_bytes(original)
        budget = dict(model_calls=8, tool_calls=16, seconds=90, context_chars=192000)
        draft = dict(schema_version=2, task_id='atomic-' + name, goal='Update OLD to GOOD in a.txt.',
                     inputs=['a.txt'], scope=dict(write=['a.txt']), checks=['qa'], commands=[],
                     context=dict(summary='Offline diagnostic regression.'),
                     requirements=[dict(source='user', text='Update only a.txt.', checks=['qa'])], budgets=budget)
        policy = dict(read=['a.txt'], write=['a.txt'], checks=[dict(id='qa', argv=['python3', '-B', '-c', 'pass'], cwd='.', timeout=10)],
                      commands=[], budgets=budget)
        request = dict(messages=[dict(role='user', content='Execute the sealed task.')],
                       limits=dict(max_turns=8, max_tool_calls=16, max_context_bytes=192000), timeout_ms=60000)
        env = dict(PATH='/usr/bin:/bin', HOME=str(directory), LANG='C', SKY_ATOMIC_FIXTURE_KEY='synthetic-loopback-only')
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
            def log_message(self, *unused): pass

            def do_POST(self):
                try:
                    body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
                    received.append(body)
                    step = len(received) - 1
                    candidate = directory / 'state/prepared/workspace/a.txt'
                    tool, arguments = None, None
                    if step == 0:
                        tool, arguments = 'read', dict(path='a.txt')
                    elif step == 1:
                        tool, arguments = 'edit', dict(action='batch_replace', path='a.txt',
                                                      edits=[dict(old=old, new=new) for old, new in edits])
                        if complete:
                            arguments['complete'] = True
                    elif step == 2:
                        assert candidate.read_bytes() == original, 'Rejected batch committed staged bytes'
                        replies = [json.loads(m['content']) for m in body['messages'] if m['role'] == 'tool'
                                   and m.get('tool_call_id') == 'atomic_1']
                        assert len(replies) == 1, replies
                        reply = replies[0]
                        assert reply['ok'] is False, reply
                        if args.feature_disabled:
                            assert reply['code'] == 'INVALID_ARGUMENTS' and 'message' not in reply, reply
                        else:
                            assert reply['code'] == 'PATCH_NOT_UNIQUE', reply
                            hint = reply['message']
                            assert hint.startswith(f'Batch edit {failed_index} rejected:') and reason in hint, hint
                            assert 'including earlier staged edits' in hint, hint
                            assert 'STAGED_PRIVATE' not in hint and 'BROKEN_PRIVATE' not in hint
                            retry = [dict(old='OLD', new='GOOD')]
                            if name == 'staged_ambiguity':
                                assert 'before' in hint
                                retry = [dict(old='OLD', new='GOOGOO'),
                                         dict(before='GOO', old='GOO', new='D')]
                            tool, arguments = 'edit', dict(action='batch_replace', path='a.txt', edits=retry)
                    elif step == 3 and not args.feature_disabled:
                        assert candidate.read_bytes() == original.replace(b'OLD', b'GOOD')
                    else:
                        raise AssertionError('Unexpected additional turn')
                    message = dict(role='assistant', content='' if tool else 'Fixture finished.')
                    if tool:
                        message['tool_calls'] = [dict(index=0, id=f'atomic_{step}', type='function',
                                                     function=dict(name=tool, arguments=json.dumps(arguments)))]
                    event = dict(choices=[dict(index=0, delta=message, finish_reason='tool_calls' if tool else 'stop')],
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
        (directory / 'client.json').write_text(json.dumps(dict(base_url=f'http://127.0.0.1:{server.server_port}/v1',
            model='fixture', api_key_env='SKY_ATOMIC_FIXTURE_KEY', max_output_tokens=12000, reasoning_effort='low')), encoding='utf-8')
        try:
            process = subprocess.run([str(binary), 'model', '--contract', str(directory / 'task.contract'), '--project', str(source),
                '--operator', str(directory / 'operator.json'), '--state', str(directory / 'state'),
                '--config', str(directory / 'client.json'), '--request', str(directory / 'request.json')],
                env=env, capture_output=True, timeout=75)
        finally:
            server.shutdown(); server.server_close(); thread.join(5)
        for filename, data in [('stdout.json', process.stdout), ('stderr.txt', process.stderr)]:
            (directory / filename).write_bytes(data)
        (directory / 'requests.json').write_text(json.dumps(received, ensure_ascii=False, indent=2), encoding='utf-8')
        (directory / 'responses.json').write_text(json.dumps(sent, ensure_ascii=False, indent=2), encoding='utf-8')
        result = json.loads(process.stdout)
        assert not errors and not thread.is_alive(), (errors, result)
        assert result['error'] is None, result
        assert len(received) == (3 if args.feature_disabled else 4), result
        assert (source / 'a.txt').read_bytes() == original, 'Model-only fixture changed original project'
        rows.append(dict(case=name, passed=True, scripted_requests=len(received), failed_edit_index=failed_index,
                         fused_completion_on_rejected_batch=complete, default_build=args.feature_disabled))
        print(json.dumps(rows[-1]), flush=True)
    with args.output.open('x', encoding='utf-8') as output:
        json.dump(dict(passed=True, cases=rows, base=str(root), binary_sha256=hashlib.sha256(binary.read_bytes()).hexdigest(),
                       external_model_requests=0), output, ensure_ascii=False, indent=2)


if __name__ == '__main__':
    main()
