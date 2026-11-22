# Sky by NEXCORE - Created by Teo
# SPDX-License-Identifier: MPL-2.0
"""Scripted-peer CLI regressions for recoverable file errors, without model calls."""
import argparse
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import subprocess
import tempfile
import threading


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--expect-baseline', action='store_true')
    parser.add_argument('--recover-denied-reads', action='store_true')
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    assert not args.output.exists()
    base = Path(tempfile.mkdtemp(prefix='sky-file-recovery-', dir=str(Path(tempfile.gettempdir()).resolve())))
    os.chmod(base, 0o700)
    rows = []
    cases = {
        'missing_read': [('code_read', {'path': 'new.txt'}),
                         ('code_change', {'action': 'create', 'path': 'new.txt', 'old': '', 'new': 'NEW\n'})],
        'existing_create': [('code_change', {'action': 'create', 'path': 'sample.txt', 'old': '', 'new': 'NEW\n'}),
                            ('code_read', {'path': 'sample.txt'}),
                            ('code_change', {'action': 'replace', 'path': 'sample.txt', 'old': 'SAFE', 'new': 'NEW'})],
        'foreign_read': [('code_read', {'path': 'outside.txt'}), ('code_read', {'path': 'sample.txt'})],
        'foreign_search': [('code_search', {'path': 'outside.txt', 'query': 'SECRET'}), ('code_read', {'path': 'sample.txt'})],
        'foreign_repeat': [('code_read', {'path': 'outside.txt'})] * 8,
        'foreign_create': [('code_change', {'action': 'create', 'path': 'outside.txt', 'old': '', 'new': 'BAD\n'})],
    }
    for name, calls in cases.items():
        directory = base / name
        directory.mkdir(mode=0o700)
        project = directory / 'source'
        project.mkdir(mode=0o700)
        (project / 'sample.txt').write_text('SAFE\n')
        (project / 'TASK.md').write_text('Synthetic fixture: write NEW to the selected output.\n')
        budget = dict(model_calls=8, tool_calls=8, seconds=120, context_chars=128000)
        draft = dict(schema_version=2, task_id='file-recovery-' + name,
                     goal='Write NEW to the selected output.', inputs=['sample.txt', 'TASK.md'],
                     scope={'write': ['sample.txt', 'new.txt']}, checks=['qa'], commands=['build'],
                     context={'summary': 'Synthetic fixture.'},
                     requirements=[dict(text='Write NEW.', source='TASK.md', checks=['qa'])], budgets=budget)
        check = dict(id='qa', argv=['python3', '-B', '-c', 'pass'], cwd='.', timeout=10)
        policy = dict(read=['sample.txt', 'new.txt', 'TASK.md'], write=['sample.txt', 'new.txt'],
                      checks=[check], commands=[dict(check, id='build')], budgets=budget)
        request = dict(messages=[dict(role='user', content='Execute the sealed task contract.')],
                       limits=dict(max_turns=8, max_tool_calls=8, max_context_bytes=128000),
                       timeout_ms=30000, cancelled=False)
        env = dict(PATH='/usr/bin:/bin', HOME=str(directory), LANG='C', SKY_REVIEW_KEY='synthetic-loopback')
        if os.name == 'nt':
            # WinHTTP needs the normal Windows runtime environment even for
            # localhost. Keep the same fixture isolation used by the other
            # portable CLI tests; never inherit provider credentials.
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
        received = []

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *unused):
                pass

            def do_POST(self):
                received.append(json.loads(self.rfile.read(int(self.headers['Content-Length']))))
                index = len(received) - 1
                message = dict(role='assistant', content='Fixture completed.')
                finish = 'stop'
                if index < len(calls):
                    tool, arguments = calls[index]
                    message = dict(role='assistant', content='', tool_calls=[dict(
                        index=0, id='call_' + str(index), type='function',
                        function=dict(name={'code_read':'read','code_change':'edit'}.get(tool,tool), arguments=json.dumps(arguments)))])
                    finish = 'tool_calls'
                event = dict(id='fixture', object='chat.completion.chunk', model='fixture',
                             choices=[dict(index=0, delta=message, finish_reason=finish)],
                             usage=dict(prompt_tokens=1, completion_tokens=1, total_tokens=2))
                data = ('data: ' + json.dumps(event) + '\n\ndata: [DONE]\n\n').encode()
                self.send_response(200)
                self.send_header('Content-Type', 'text/event-stream')
                self.send_header('Content-Length', str(len(data)))
                self.end_headers()
                self.wfile.write(data)

        server = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        config = dict(base_url=f'http://127.0.0.1:{server.server_port}/v1', model='fixture',
                      api_key_env='SKY_REVIEW_KEY', max_output_tokens=128, reasoning_effort='low')
        (directory / 'client.json').write_text(json.dumps(config))
        try:
            run = subprocess.run([str(binary), 'model', '--contract', str(directory / 'task.contract'),
                                  '--project', str(project), '--operator', str(directory / 'operator.json'),
                                  '--state', str(directory / 'state'), '--config', str(directory / 'client.json'),
                                  '--request', str(directory / 'request.json')],
                                 env=env, capture_output=True, timeout=40)
        finally:
            server.shutdown()
            server.server_close()
            thread.join(5)
        result = json.loads(run.stdout)
        (directory / 'result.json').write_text(json.dumps(result, indent=2))
        (directory / 'requests.json').write_text(json.dumps(received, indent=2))
        (directory / 'stderr.txt').write_bytes(run.stderr)
        denied = name.startswith('foreign_')
        recovered_denial = args.recover_denied_reads and name in ['foreign_read', 'foreign_search', 'foreign_repeat']
        terminal_denial = denied and not recovered_denial
        baseline_failure = args.expect_baseline and not denied
        if recovered_denial and name == 'foreign_repeat':
            assert result.get('error') == 'TURN_BUDGET_EXCEEDED', (name, result)
            assert len(received) == 8, (name, len(received))
        else:
            assert result.get('error') == ('TOOL_FAILED' if terminal_denial or baseline_failure else None), (name, result)
            assert len(received) == (1 if terminal_denial or baseline_failure else len(calls) + 1), (name, result)
        if recovered_denial:
            replies = [m for m in received[1]['messages'] if m['role'] == 'tool']
            error_reply = json.loads(replies[-1]['content'])
            assert error_reply['code'] == 'DENIED' and error_reply['ok'] is False, error_reply
            if name != 'foreign_repeat':
                assert 'SAFE' in json.dumps(received[-1]), 'Permitted read did not reach the model after denial'
        if not denied and not baseline_failure:
            replies = [m for m in received[1]['messages'] if m['role'] == 'tool']
            error_reply = json.loads(replies[-1]['content'])
            assert error_reply['code'] == ('FILE_NOT_FOUND' if name == 'missing_read' else 'FILE_EXISTS'), error_reply
            output = directory / 'state/prepared/workspace' / ('new.txt' if name == 'missing_read' else 'sample.txt')
            assert output.read_text() == 'NEW\n'
        assert (project / 'sample.txt').read_text() == 'SAFE\n'
        assert not (project / 'new.txt').exists() and not (project / 'outside.txt').exists()
        rows.append(dict(case=name, passed=True, error=result.get('error'), requests=len(received)))
        print(json.dumps(rows[-1]), flush=True)
    args.output.write_text(json.dumps(dict(passed=True, baseline=args.expect_baseline, checks=rows,
        recover_denied_reads=args.recover_denied_reads, binary_sha256=hashlib.sha256(binary.read_bytes()).hexdigest(), base=str(base), external_model_requests=0), indent=2) + '\n')


if __name__ == '__main__':
    main()
