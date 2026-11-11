# Sky by NEXCORE - Created by Teo
# SPDX-License-Identifier: MPL-2.0
"""Native CLI boundary regression with synthetic loopback SSE, zero providers."""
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
    base = Path(tempfile.mkdtemp(prefix='context-projection-', dir=args.output.parent))
    rows = []
    for name, reasoning_bytes in [('near_cap_history', 180000), ('reasoning_over_cap', 193000)]:
        directory = base / name
        directory.mkdir()
        project = directory / 'source'
        project.mkdir()
        original = b'SAFE\n'
        (project / 'sample.txt').write_bytes(original)
        budgets = dict(model_calls=4, tool_calls=8, seconds=90, context_chars=192000)
        draft = dict(schema_version=2, task_id='context-' + name, goal='Preserve sample.txt.',
                     inputs=['sample.txt'], scope={'write': ['sample.txt']}, commands=[], checks=['qa'],
                     context={'summary': 'Synthetic boundary regression; no provider.'}, budgets=budgets,
                     requirements=[dict(text='Preserve sample.txt.', source='user', checks=['qa'])])
        check = dict(id='qa', argv=['python3', '-B', '-c', 'pass'], cwd='.', timeout=10)
        policy = dict(read=['sample.txt'], write=['sample.txt'], checks=[check], commands=[], budgets=budgets)
        request = dict(messages=[dict(role='user', content='Execute the sealed contract.')],
                       limits=dict(max_turns=4, max_tool_calls=8, max_context_bytes=192000), timeout_ms=60000)
        for stem, value in [('draft', draft), ('operator', policy), ('request', request)]:
            (directory / (stem + '.json')).write_text(json.dumps(value), encoding='utf-8')
        env = dict(PATH=os.environ.get('PATH', ''), HOME=str(directory), LANG='C',
                   SKY_CONTEXT_FIXTURE_KEY='synthetic-loopback-context-only')
        if os.name == 'nt':
            for variable in ['SystemRoot', 'WINDIR', 'TEMP', 'TMP']:
                if variable in os.environ:
                    env[variable] = os.environ[variable]
        seal = subprocess.run([str(binary), 'contract', 'seal', '--contract', str(directory / 'draft.json'),
                               '--project', str(project), '--operator', str(directory / 'operator.json')],
                              env=env, capture_output=True, timeout=20)
        (directory / 'seal.stdout').write_bytes(seal.stdout)
        (directory / 'seal.stderr').write_bytes(seal.stderr)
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
                    step = len(received)
                    assert step <= 2
                    if step == 1:
                        tool, arguments, reasoning = 'read', {'path': 'sample.txt'}, 'r' * reasoning_bytes
                    else:
                        prior = [m for m in body['messages'] if m['role'] == 'assistant']
                        assert prior[-1]['reasoning_content'] == 'r' * reasoning_bytes
                        tool, arguments, reasoning = None, None, 'ready'
                    message = dict(role='assistant', content='', reasoning_content=reasoning,
                                   tool_calls=[dict(index=0, id='context_' + str(step), type='function',
                                                    function=dict(name=tool, arguments=json.dumps(arguments)))])
                    if tool is None:
                        message.pop('tool_calls')
                        message['content'] = 'Finished synthetic history check.'
                    # These counters are fixture data and never enter research totals.
                    event = dict(choices=[dict(index=0, delta=message, finish_reason='tool_calls' if tool else 'stop')],
                                 usage=dict(prompt_tokens=11, completion_tokens=17, total_tokens=28,
                                            completion_tokens_details=dict(reasoning_tokens=13)))
                    sent.append(event)
                    data = ('data: ' + json.dumps(event) + '\n\ndata: [DONE]\n\n').encode()
                    self.send_response(200)
                    self.send_header('Content-Type', 'text/event-stream')
                    self.send_header('Content-Length', str(len(data)))
                    self.end_headers()
                    self.wfile.write(data)
                except BaseException as error:
                    errors.append(repr(error))
                    raise

        server = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        (directory / 'client.json').write_text(json.dumps(dict(base_url=f'http://127.0.0.1:{server.server_port}/v1',
            model='fixture', api_key_env='SKY_CONTEXT_FIXTURE_KEY', max_output_tokens=12000, reasoning_effort='low')))
        try:
            process = subprocess.run([str(binary), 'model', '--contract', str(directory / 'task.contract'),
                '--project', str(project), '--operator', str(directory / 'operator.json'), '--state', str(directory / 'state'),
                '--config', str(directory / 'client.json'), '--request', str(directory / 'request.json')],
                env=env, capture_output=True, timeout=70)
        finally:
            server.shutdown()
            server.server_close()
            thread.join(5)
        for stem, value in [('stdout.json', process.stdout), ('stderr.txt', process.stderr)]:
            (directory / stem).write_bytes(value)
        (directory / 'requests.json').write_text(json.dumps(received, indent=2))
        (directory / 'responses.json').write_text(json.dumps(sent, indent=2))
        assert not errors, errors
        result = json.loads(process.stdout)
        expected_error = 'CONTEXT_LIMIT' if name == 'reasoning_over_cap' else None
        assert result['error'] == expected_error, (name, result['error'], expected_error)
        assert len(received) == (1 if name == 'reasoning_over_cap' else 2)
        assert (project / 'sample.txt').read_bytes() == original
        raw = result['turns'][0]['tool_results'][0]
        assert raw['ok'] and raw['text'] == '1: SAFE\n'
        rows.append(dict(case=name, passed=True, requests=len(received), error=result['error'],
                         context_cap=192000, reasoning_bytes=reasoning_bytes,
                         raw_receipt_retained=True, authentic_reasoning_retained=True))
        print(json.dumps(rows[-1]), flush=True)
    with args.output.open('x') as stream:
        json.dump(dict(passed=True, checks=rows, base=str(base), binary_sha256=hashlib.sha256(binary.read_bytes()).hexdigest(),
                       synthetic_usage=True, external_model_requests=0), stream, indent=2)
        stream.write('\n')


if __name__ == '__main__':
    main()
