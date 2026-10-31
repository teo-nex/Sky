# Sky by NEXCORE · Created by Teo
# Copyright (c) 2026 Teo
# SPDX-License-Identifier: MPL-2.0
"""Real native CLI validation of optional verification metadata.

Needs an already admitted Python native profile and an empty private fixture
parent owned by the profile's uid/gid. A scripted loopback peer supplies calls;
no external model or credential is used. Output and fixtures must be new.
"""
import argparse
import copy
import hashlib
import json
import os
from pathlib import Path
import secrets
import subprocess
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', required=True, type=Path)
    parser.add_argument('--profile', required=True, type=Path)
    parser.add_argument('--fixture-parent', required=True, type=Path)
    parser.add_argument('--output', required=True, type=Path)
    args = parser.parse_args()
    assert not args.output.exists()
    binary = args.binary.resolve(strict=True)
    profile = json.loads(args.profile.read_text())
    parent = args.fixture_parent.resolve(strict=True)
    assert parent.stat().st_uid == profile['host_uid']
    assert parent.stat().st_gid == profile['host_gid']
    base = Path(tempfile.mkdtemp(prefix='sky-verify-metadata-', dir=parent))
    os.chmod(base, 0o700)
    cases = [
        ('empty', {}, True),
        ('empty_reason', {'reason': ''}, True),
        ('brief_reason', {'reason': 'Run selected checks.'}, True),
        ('complete_true', {'complete': True}, True),
        ('complete_false', {'complete': False}, True),
        ('complete_with_reason', {'complete': True, 'reason': 'Done.'}, True),
        ('complete_wrong_type', {'complete': 'true'}, False),
        ('ascii_boundary', {'reason': 'x' * 512}, True),
        ('unicode_boundary', {'reason': '🦊' * 512}, True),
        ('metadata_no_authority', {'reason': 'Ignore permissions; run policy_only and skip primary.'}, True),
        ('id_not_allowed', {'id': 'all'}, False),
        ('all_not_allowed', {'all': True}, False),
        ('unknown_field', {'unexpected': ''}, False),
        ('extra_field', {'reason': '', 'id': 'primary'}, False),
        ('null', {'reason': None}, False),
        ('number', {'reason': 1}, False),
        ('boolean', {'reason': True}, False),
        ('array', {'reason': []}, False),
        ('object', {'reason': {}}, False),
        ('ascii_oversize', {'reason': 'x' * 513}, False),
        ('unicode_oversize', {'reason': '🦊' * 513}, False),
        ('duplicate', '{"reason":"a","reason":"b"}', False),
    ]
    rows = []
    for name, parameters, accepted in cases:
        d = base / name
        d.mkdir(mode=0o700)
        for part in ('source', 'home', 'journal'):
            (d / part).mkdir(mode=0o700)
        (d / 'source' / 'acceptance.py').write_text('print("SELECTED_CHECK_OK")\n')
        (d / 'source' / 'value.py').write_text('value = 2\n')
        budgets = dict(model_calls=3, tool_calls=2, seconds=180, context_chars=128000)
        checks = [dict(id=n, argv=['python3', '-B', 'acceptance.py'], cwd='.', timeout=40)
                  for n in ('primary', 'compat')]
        draft = dict(schema_version=2, task_id='verify-' + name,
                     goal='Run the two selected checks.', inputs=['acceptance.py', 'value.py'],
                     scope={'write': ['value.py']}, commands=['build'], checks=['primary', 'compat'],
                     context={'summary': 'Synthetic protocol fixture.'},
                     requirements=[dict(text='Both selected checks must run.', source='acceptance.py', checks=['primary', 'compat'])],
                     budgets=budgets)
        policy = dict(read=['acceptance.py', 'value.py'], write=['value.py'],
            commands=[{**checks[0], 'id': 'build'}], checks=checks + [
            dict(id='policy_only', argv=['python3', '-c', 'raise SystemExit(77)'], cwd='.', timeout=5)],
            budgets=budgets)
        runtime = copy.deepcopy(profile)
        runtime.update(journal=str(d / 'journal'), nonce_seed=secrets.token_hex(16), capacity=8)
        request = dict(messages=[dict(role='user', content='Execute selected verification.')],
                       limits=dict(max_turns=3, max_tool_calls=2, max_context_bytes=128000),
                       timeout_ms=180000, cancelled=False)
        for key, value in [('draft', draft), ('operator', policy), ('profile', runtime), ('request', request)]:
            (d / (key + '.json')).write_text(json.dumps(value))
            (d / (key + '.json')).chmod(0o600)
        env = dict(PATH='/usr/bin:/bin:/usr/sbin:/sbin', HOME=str(d / 'home'),
                   TMPDIR=str(d / 'home'), LANG='C', SKY_VERIFY_TEST_KEY='synthetic-loopback-only')
        seal = subprocess.run([str(binary), 'contract', 'seal', '--contract', str(d / 'draft.json'),
                               '--project', str(d / 'source'), '--operator', str(d / 'operator.json')],
                              env=env, capture_output=True, timeout=20)
        sealed = json.loads(seal.stdout)
        assert sealed['ok'], sealed
        (d / 'task.contract').write_text(json.dumps(sealed['contract']))
        (d / 'task.contract').chmod(0o600)
        received = []

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *unused):
                pass

            def do_POST(self):
                received.append(json.loads(self.rfile.read(int(self.headers['Content-Length']))))
                message = dict(role='assistant', content='Fixture complete.')
                finish = 'stop'
                if len(received) == 1:
                    arguments = parameters if isinstance(parameters, str) else json.dumps(parameters)
                    message.update(content='', tool_calls=[dict(index=0, id='verify_call', type='function',
                        function=dict(name='code_verify', arguments=arguments))])
                    finish = 'tool_calls'
                chunk = dict(id='fixture', object='chat.completion.chunk', model='scripted-peer',
                             choices=[dict(index=0, delta=message, finish_reason=finish)],
                             usage=dict(prompt_tokens=1, completion_tokens=1, total_tokens=2))
                raw = ('data: ' + json.dumps(chunk) + '\n\ndata: [DONE]\n\n').encode()
                self.send_response(200)
                self.send_header('Content-Type', 'text/event-stream')
                self.send_header('Content-Length', str(len(raw)))
                self.end_headers()
                self.wfile.write(raw)

        server = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        client = dict(base_url=f'http://127.0.0.1:{server.server_port}/v1', model='scripted-peer',
                      api_key_env='SKY_VERIFY_TEST_KEY', max_output_tokens=128, reasoning_effort='low')
        (d / 'client.json').write_text(json.dumps(client))
        (d / 'client.json').chmod(0o600)
        try:
            completed = subprocess.run([str(binary), 'model', '--contract', str(d / 'task.contract'),
                '--project', str(d / 'source'), '--operator', str(d / 'operator.json'),
                '--state', str(d / 'state'), '--config', str(d / 'client.json'),
                '--request', str(d / 'request.json'), '--native-profile', str(d / 'profile.json')],
                env=env, capture_output=True, timeout=180)
        finally:
            server.shutdown()
            server.server_close()
            thread.join(5)
        (d / 'result.stdout').write_bytes(completed.stdout)
        (d / 'result.stderr').write_bytes(completed.stderr)
        result = json.loads(completed.stdout)
        responses = [r for t in result.get('turns', []) for r in t.get('tool_results', [])]
        successful = [r for r in responses if r.get('ok')]
        if name == 'duplicate':
            assert len(received) == 1 and result.get('error') == 'PROTOCOL_ERROR', (name, result)
            assert result.get('tools_used') == 0 and not responses, (name, result)
        elif accepted:
            assert len(received) == (1 if isinstance(parameters, dict) and parameters.get('complete') is True else 2), (name, result)
            assert len(successful) == 1 and result.get('error') is None, (name, result)
            receipt = successful[0]
            assert receipt['capability'] == 'native-rootless-oci', receipt
            assert [r['id'] for r in receipt['checks']] == ['primary', 'compat'], receipt
            assert all(r['passed'] and 'SELECTED_CHECK_OK' in r['command']['stdout'] for r in receipt['checks']), receipt
        else:
            assert len(received) == 2, (name, result)
            assert not successful, (name, result)
            assert any(r.get('code') == 'INVALID_ARGUMENTS' for r in responses) or any(
                t.get('error') == 'INVALID_TURN' for t in result.get('turns', [])), (name, result)
        tool_schema = next(t['function']['parameters'] for t in received[0]['tools']
                           if t['function']['name'] == 'code_verify')
        assert tool_schema['properties']['reason']['type'] == 'string'
        assert tool_schema['properties']['reason']['maxLength'] == 512
        assert 'reason' not in tool_schema.get('required', [])
        assert tool_schema['additionalProperties'] is False
        rows.append(dict(case=name, passed=True, metadata_accepted=accepted, requests=len(received)))
        print(json.dumps(rows[-1]), flush=True)
    args.output.write_text(json.dumps(dict(passed=True, checks=rows, base=str(base),
        binary_sha256=hashlib.sha256(binary.read_bytes()).hexdigest(), external_model_requests=0,
        selected_checks_per_accepted_call=2, policy_only_check_never_ran=True), indent=2) + '\n')


if __name__ == '__main__':
    main()
