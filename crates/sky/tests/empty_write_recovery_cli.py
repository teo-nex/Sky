# Sky by NEXCORE - Created by Teo
# SPDX-License-Identifier: MPL-2.0
"""Scripted CLI regression: reject an empty overwrite, then recover in one model history."""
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
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    assert not args.output.exists()
    # Keep evidence beside the requested output, including inside an installed
    # package's owned runs directory. Never fall back to the system temp root.
    base = Path(tempfile.mkdtemp(prefix='sky-file-recovery-', dir=args.output.parent))
    os.chmod(base, 0o700)
    rows = []
    cases = {'empty_write_recovery': [
        ('code_read', {'path': 'sample.txt'}),
        ('code_write', {'path': 'sample.txt', 'content': ''}),
        ('code_write', {'path': 'sample.txt', 'content': 'NEW\n'})]}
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
                        function=dict(name={'code_read':'read','code_change':'edit','code_write':'write'}.get(tool,tool), arguments=json.dumps(arguments)))])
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
        assert result.get('error') is None, result
        assert len(received) == 4
        replies = [m for m in received[2]['messages'] if m['role'] == 'tool']
        error_reply = json.loads(replies[-1]['content'])
        assert error_reply['code'] == 'INVALID_ARGUMENTS', error_reply
        assert 'Nothing changed' in error_reply['message'], error_reply
        assert 'complete replacement content' in error_reply['message'], error_reply
        assert 'SAFE' in json.dumps(received[2]), 'Original read missing from same history'
        output = directory / 'state/prepared/workspace/sample.txt'
        assert output.read_text() == 'NEW\n'
        latest_replies = [m for m in received[3]['messages'] if m['role'] == 'tool']
        assert len(latest_replies) == 3, latest_replies
        assert json.loads(latest_replies[-1]['content'])['ok'], latest_replies[-1]
        assert (project / 'sample.txt').read_text() == 'SAFE\n'
        assert not (project / 'new.txt').exists() and not (project / 'outside.txt').exists()
        rows.append(dict(case=name, passed=True, error=result.get('error'), requests=len(received)))
        print(json.dumps(rows[-1]), flush=True)
    args.output.write_text(json.dumps(dict(passed=True, checks=rows,
        binary_sha256=hashlib.sha256(binary.read_bytes()).hexdigest(), base=str(base), external_model_requests=0), indent=2) + '\n')


if __name__ == '__main__':
    main()
