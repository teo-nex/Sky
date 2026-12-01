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
    cases = [
        ('near_cap_reasoning', 180000, None, None),
        ('over_cap_reasoning', 193000, None, None),
        ('terminal_overflow', 0, None, None),
        ('large_raw_receipt', 0, None, None),
        ('intermediate_overflow', 0, None, 'CONTEXT_LIMIT'),
        ('failed_check_overflow', 0, None, 'CONTEXT_LIMIT'),
        ('parent_accept_overflow', 0, 'accept', None),
        ('parent_reject_overflow', 0, 'reject', 'PARENT_REJECTED'),
        ('parent_revise_overflow', 0, 'revise', 'CONTEXT_LIMIT'),
    ]
    for name, reasoning_bytes, review, expected_error in cases:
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
        expected_content = b'FAIL' if name == 'failed_check_overflow' else original
        check = dict(id='qa', argv=['sky-file-check', 'sha256', 'sample.txt',
                     hashlib.sha256(expected_content).hexdigest()], cwd='.', timeout=10)
        ids = [f'qa{i}' for i in range(16)] if name == 'large_raw_receipt' else ['qa']
        draft['checks'] = ids
        draft['requirements'][0]['checks'] = ids
        policy = dict(read=['sample.txt'], write=['sample.txt'], checks=[dict(check, id=id_) for id_ in ids],
                      commands=[], budgets=budgets)
        request = dict(messages=[dict(role='user', content='Execute the sealed contract.')],
                       limits=dict(max_turns=4, max_tool_calls=8, max_context_bytes=192000), timeout_ms=60000)
        if not reasoning_bytes:
            request['limits']['max_context_bytes'] = 16000
        if name == 'large_raw_receipt':
            request['limits']['max_context_bytes'] = 7000
        if review:
            request['parent_feedback'] = True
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
                    if not reasoning_bytes:
                        assert step == 1, 'unexpected extra model request'
                        tool = 'code_verify'
                        arguments = {} if name == 'intermediate_overflow' else {'complete': True}
                        reasoning = 'terminal check'
                    elif step == 1:
                        tool, arguments, reasoning = 'read', {'path': 'sample.txt'}, 'r' * reasoning_bytes
                    else:
                        prior = [m for m in body['messages'] if m['role'] == 'assistant']
                        committed = prior[-1]['reasoning_content']
                        marker = '[earlier reasoning omitted]\n'
                        assert committed.startswith(marker)
                        assert committed[len(marker):] == 'r' * (len(committed) - len(marker))
                        assert len(json.dumps(committed).encode()) == 16 * 1024
                        tool, arguments, reasoning = None, None, 'ready'
                    message = dict(role='assistant', content='', reasoning_content=reasoning,
                                   tool_calls=[dict(index=0, id='context_' + str(step), type='function',
                                                    function=dict(name=tool, arguments=json.dumps(arguments)))])
                    if not reasoning_bytes and name != 'large_raw_receipt':
                        # Initial history fits. The validated final exchange alone
                        # would exceed the model's remaining context capacity.
                        message['content'] = 'c' * 17000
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
        stop_review = threading.Event()
        review_requests = []

        def respond_to_review():
            path = directory / 'state/parent-review-0001.request.json'
            try:
                while not stop_review.wait(0.02):
                    if path.exists():
                        raw = path.read_bytes()
                        try:
                            candidate = json.loads(raw)
                        except ValueError:
                            continue
                        assert candidate['state'] == 'AWAITING_REVIEW'
                        check_result = candidate['tool_results'][-1]
                        assert check_result['checks'][0]['revision'] == check_result['revision']
                        assert check_result['checks'][0]['passed'] is True
                        review_requests.append(candidate)
                        reply = dict(round=1, request_sha256=hashlib.sha256(raw).hexdigest(),
                                     decision=review, feedback='Please revise.' if review == 'revise' else '')
                        temporary = path.with_suffix('.tmp')
                        temporary.write_text(json.dumps(reply))
                        temporary.replace(path.with_name('parent-review-0001.reply.json'))
                        return
            except Exception as error:
                errors.append(repr(error))

        reviewer = threading.Thread(target=respond_to_review, daemon=True) if review else None
        if reviewer:
            reviewer.start()
        try:
            process = subprocess.run([str(binary), 'model', '--contract', str(directory / 'task.contract'),
                '--project', str(project), '--operator', str(directory / 'operator.json'), '--state', str(directory / 'state'),
                '--config', str(directory / 'client.json'), '--request', str(directory / 'request.json')],
                env=env, capture_output=True, timeout=70)
        finally:
            stop_review.set()
            if reviewer:
                reviewer.join(5)
            server.shutdown()
            server.server_close()
            thread.join(5)
        for stem, value in [('stdout.json', process.stdout), ('stderr.txt', process.stderr)]:
            (directory / stem).write_bytes(value)
        (directory / 'requests.json').write_text(json.dumps(received, indent=2))
        (directory / 'responses.json').write_text(json.dumps(sent, indent=2))
        assert not errors, errors
        result = json.loads(process.stdout)
        assert result['error'] == expected_error, (name, result['error'], expected_error)
        assert len(received) == (2 if reasoning_bytes else 1)
        assert (project / 'sample.txt').read_bytes() == original
        raw = result['turns'][0]['tool_results'][0]
        if reasoning_bytes:
            assert raw['ok'] and raw['text'] == '1: SAFE\n'
        else:
            assert len(result['turns']) == 1 and raw['ok']
            assert [v['id'] for v in raw['checks']] == ids
            assert all(v['revision'] == raw['revision'] for v in raw['checks'])
            checked = raw['checks'][0]
            assert checked['command']['exit_code'] == (1 if name == 'failed_check_overflow' else 0)
            if name == 'large_raw_receipt':
                assert len(json.dumps(raw, separators=(',', ':')).encode()) > request['limits']['max_context_bytes']
            else:
                assert result['turns'][0]['content'] == 'c' * 17000
            assert len(review_requests) == (1 if review else 0)
            proof = directory / 'state/VERIFIED-CANDIDATE.json'
            assert proof.exists() == (expected_error is None)
            if proof.exists():
                assert json.loads(proof.read_bytes())['revision'] == raw['revision']
        rows.append(dict(case=name, passed=True, requests=len(received), parent_reviews=len(review_requests),
                         error=result['error'], context_cap=request['limits']['max_context_bytes'],
                         reasoning_bytes=reasoning_bytes, raw_receipt_retained=True))
        print(json.dumps(rows[-1]), flush=True)
    with args.output.open('x') as stream:
        json.dump(dict(passed=True, checks=rows, base=str(base), binary_sha256=hashlib.sha256(binary.read_bytes()).hexdigest(),
                       synthetic_usage=True, external_model_requests=0), stream, indent=2)
        stream.write('\n')


if __name__ == '__main__':
    main()
