#!/usr/bin/env python3
"""Exercise a fresh release package, actual MCP/OCI worker, and deterministic model wire."""

import argparse
import hashlib
import json
import os
import queue
import shutil
import subprocess
import sys
import threading
import time
import tomllib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path


KEY_NAME = 'SKY_ACCEPTANCE_FIXTURE_KEY'


class Provider(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        try:
            assert self.path == '/v1/chat/completions'
            assert self.headers.get('Authorization') == 'Bearer offline-test-fixture-key'
            request = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
            calls = self.server.plan.get_nowait()
            names = {tool['function']['name'] for tool in request['tools']}
            assert request['model'] == 'sky-acceptance-fixture', request['model']
            assert request['stream_options']['include_usage'] is True
            selected = []
            for index, (name, arguments) in enumerate(calls):
                assert name in names, (name, sorted(names))
                selected.append({'index': index, 'id': 'call-%d' % index, 'type': 'function',
                                 'function': {'name': name, 'arguments': json.dumps(arguments)}})
            delta = {'role': 'assistant', 'tool_calls': selected} if selected else {'content': 'Stopped'}
            chunks = [{'choices': [{'index': 0, 'delta': delta, 'finish_reason': 'tool_calls' if selected else 'stop'}]},
                      {'choices': [], 'usage': {'prompt_tokens': 80, 'completion_tokens': 20,
                                               'total_tokens': 100, 'prompt_tokens_details': {'cached_tokens': 10}}}]
            self.server.calls.append(len(selected))
            self.send_response(200)
            self.send_header('Content-Type', 'text/event-stream')
            self.end_headers()
            for chunk in chunks:
                self.wfile.write(b'data: ' + json.dumps(chunk).encode() + b'\n\n')
            self.wfile.write(b'data: [DONE]\n\n')
        except Exception as err:
            self.server.errors.append(str(err))
            self.send_error(400, 'Unexpected fixture request')


class Client:
    def __init__(self, project, env):
        configuration = tomllib.loads((project / '.codex/config.toml').read_text(encoding='utf-8'))
        entry = configuration['mcp_servers']['sky']
        self.messages = queue.Queue()
        self.stderr = (project.parent / (project.name + '.mcp.log')).open('ab')
        self.proc = subprocess.Popen([entry['command'], *entry['args']], cwd=project, env=env,
                                     stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                     stderr=self.stderr, text=True, encoding='utf-8', bufsize=1)
        self.reader = threading.Thread(target=self.read)
        self.reader.start()
        self.ident = 0

    def read(self):
        for line in self.proc.stdout:
            self.messages.put(json.loads(line))
        self.messages.put(None)

    def call(self, method, params):
        self.ident += 1
        self.proc.stdin.write(json.dumps({'jsonrpc': '2.0', 'id': self.ident,
                                         'method': method, 'params': params}) + '\n')
        self.proc.stdin.flush()
        result = self.messages.get(timeout=85)
        assert result and result['id'] == self.ident and 'result' in result, result
        return result['result']

    def tool(self, name, **arguments):
        result = self.call('tools/call', {'name': name, 'arguments': arguments})
        text = result['content'][0]['text']
        return text if result['isError'] else json.loads(text)

    def __enter__(self):
        self.call('initialize', {'protocolVersion': '2025-11-25', 'capabilities': {},
                                 'clientInfo': {'name': 'sky-e2e', 'version': '1'}})
        self.proc.stdin.write('{"jsonrpc":"2.0","method":"notifications/initialized"}\n')
        self.proc.stdin.flush()
        return self

    def __exit__(self, *error):
        self.proc.stdin.close()
        try:
            self.proc.wait(timeout=30)
        except subprocess.TimeoutExpired:
            self.proc.kill()
            self.proc.wait()
        self.reader.join(timeout=5)
        self.proc.stdout.close()
        self.stderr.close()


def install_releases(args):
    root = args.workspace.resolve()
    root.mkdir(exist_ok=False)
    prefix = root / 'installed'
    env = os.environ | {KEY_NAME: 'offline-test-fixture-key'}
    with ThreadingHTTPServer(('127.0.0.1', 0), Provider) as relay:
        relay.plan = queue.Queue()
        relay.calls = []
        relay.errors = []
        daemon = threading.Thread(target=relay.serve_forever)
        daemon.start()
        try:
            return exercise(args, root, prefix, env, relay)
        finally:
            relay.shutdown()
            daemon.join(timeout=5)


def exercise(args, root, prefix, env, relay):
    def run(label, argv):
        p = subprocess.run([sys.executable, '-I', '-B', *map(str, argv)], env=env,
                           capture_output=True, timeout=90)
        (root / (label + '.out')).write_bytes(p.stdout)
        (root / (label + '.err')).write_bytes(p.stderr)
        assert p.returncode == 0, (label, p.returncode, p.stderr.decode(errors='replace'))
        return json.loads(p.stdout)

    run('install', [args.package / 'install.py', '--prefix', prefix])
    sky = prefix / 'sky.py'
    alternate_docker = None
    if args.windows_docker_path_regression:
        if sys.platform != 'win32':
            raise ValueError('The Docker path regression requires Windows')
        original_path = env['PATH']
        docker_cli = shutil.which('docker.exe', path=original_path)
        if docker_cli is None:
            docker_cli = Path(os.environ['ProgramFiles']) / 'Docker/Docker/resources/bin/docker.exe'
        alternate_docker = root / 'Alternate Docker CLI' / 'docker.exe'
        alternate_docker.parent.mkdir()
        shutil.copy2(docker_cli, alternate_docker)
        env['PATH'] = str(alternate_docker.parent) + os.pathsep + original_path
    run('setup', [sky, 'setup', '--image', args.image, '--model', 'sky-acceptance-fixture',
                  '--key-env', KEY_NAME, '--base-url', f'http://127.0.0.1:{relay.server_port}/v1'])
    if alternate_docker is not None:
        pinned = (prefix / 'runtime/docker.path').read_text(encoding='utf-8').strip()
        assert Path(pinned) == alternate_docker
        env['PATH'] = original_path
    assert run('doctor', [sky, 'doctor'])['container_cleanup_verified']
    outcomes = {}
    for case in ('pass', 'fail', 'feedback'):
        project = root / case
        project.mkdir()
        source = project / 'sample.py'
        source.write_bytes(b'VALUE = 1\n')
        expected = 9 if case == 'fail' else 7
        (project / 'acceptance.py').write_text(f'from sample import VALUE\nassert VALUE == {expected}\n',
                                               encoding='utf-8')
        flags = ['--parent-feedback'] if case == 'feedback' else []
        run('onboard-' + case, [sky, 'agent-init', '--project', project, '--write', 'sample.py',
                              '--check', 'python3 -B acceptance.py', '--check-input', 'acceptance.py',
                              '--max-jobs', '1', '--codex', *flags])
        relay.plan.put([('read', {'path': 'sample.py'})])
        relay.plan.put([('write', {'path': 'sample.py', 'content': 'VALUE = 7\n'}),
                        ('code_verify', {'complete': True})])
        if case == 'fail':
            relay.plan.put([])
        with Client(project, env) as client:
            assert client.tool('sky_policy')['check_inputs'].keys() == {'acceptance.py'}
            arguments = {'request_id': case, 'task': 'Set VALUE to 7 in sample.py'}
            invalid = client.tool('sky_submit', request_id='invalid', task='x' * 1001)
            assert '1000' in invalid, invalid
            if case == 'feedback':
                client.tool('sky_submit', **arguments)
                deadline = time.monotonic() + 75
                while time.monotonic() < deadline:
                    state = client.tool('sky_status', request_id=case)
                    if state['state'] != 'RUNNING':
                        break
                    time.sleep(.15)
                assert state['state'] == 'AWAITING_REVIEW', state
                review = client.tool('sky_review', request_id=case)
                client.tool('sky_feedback', request_id=case, round=review['round'],
                            request_sha256=review['request_sha256'], decision='accept', feedback='')
                while time.monotonic() < deadline:
                    final = client.tool('sky_result', request_id=case)
                    if final['state'] != 'RUNNING':
                        break
                    time.sleep(.15)
                status = final['state']
                result = final['final']['result']
            else:
                result = client.tool('sky_run', **arguments)
                status = result['state']
            assert status == ('FAILED' if case == 'fail' else 'SUCCEEDED'), (case, result, relay.errors)
            calls = 3 if case == 'fail' else 2
            usage = result['usage']
            assert usage['state'] == 'complete' and usage['observed_attempts'] == calls, usage
            assert (usage['input_tokens'], usage['cached_input_tokens'], usage['output_tokens']) == (
                80 * calls, 10 * calls, 20 * calls), usage
            assert source.read_bytes() == b'VALUE = 1\n'
            outcomes[case] = {'state': status, 'usage': usage}
            if status == 'SUCCEEDED':
                candidate = Path(result['candidate'])
                assert (candidate / 'sample.py').read_bytes() == b'VALUE = 7\n'
                proof = candidate.parents[1] / 'VERIFIED-CANDIDATE.json'
                assert hashlib.sha256(proof.read_bytes()).hexdigest() == result['candidate_receipt_sha256']
                assert json.loads(proof.read_bytes())['revision'] == result['candidate_revision']
                assert result['changed_file_count'] == 1
                (candidate / 'sample.py').write_bytes(b'VALUE = 8\n')
                again = client.tool('sky_result' if case == 'feedback' else 'sky_run',
                                    **({'request_id': case} if case == 'feedback' else arguments))
                assert again['state'] == 'FAILED' and 'CANDIDATE_INVALIDATED' in again['error'], again
                outcomes[case]['invalidated_after_edit'] = True
        assert relay.plan.empty() and not relay.errors, relay.errors
    evidence = {'outcomes': outcomes, 'fixture_requests': len(relay.calls), 'external_model_calls': 0}
    if alternate_docker is not None:
        observations = [json.loads(p.read_bytes()) for p in (prefix / 'runs').rglob('ENVIRONMENT.json')
                        if p.with_name('CREATE.json').exists()]
        assert len(observations) >= 4, observations
        assert all(Path(row['docker_executable']) == alternate_docker for row in observations)
        evidence['docker_path_regression'] = {'executable': str(alternate_docker),
                                              'container_observations': len(observations),
                                              'alternate_directory_removed_from_path_after_setup': True}
    return evidence


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--package', type=Path, required=True, help='Extracted release package directory')
    parser.add_argument('--workspace', type=Path, required=True, help='Absent path for test results')
    parser.add_argument('--image', required=True, help='Locally installed pinned OCI image')
    parser.add_argument('--windows-docker-path-regression', action='store_true',
                        help='Run Windows checks through a copied Docker CLI outside Program Files')
    print(json.dumps(install_releases(parser.parse_args()), indent=2))
