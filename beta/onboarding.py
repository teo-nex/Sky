"""Guided project integration and a disposable, verified MCP demo."""
import argparse
import ast
from contextlib import contextmanager
import json
import queue
import subprocess
import sys
import threading
import time
import uuid
from pathlib import Path

import agent
from file_updates import mkdir_private


TASK = 'Change VALUE in sample.py from 1 to 7. Keep the file as a single assignment to VALUE.'
SAMPLE = b'VALUE = 1\n'
CHECK = b"""import ast
from pathlib import Path

tree = ast.parse(Path(__file__).with_name('sample.py').read_bytes())
expected = ast.parse('VALUE = 7')
if ast.dump(tree) != ast.dump(expected):
    raise SystemExit('Expected a single assignment: VALUE = 7')
"""


def scope(project, *, write, checks, create=(), check_inputs=(), scoped=False, read=(), codex=False, jobs=8, parallel=2):
    return argparse.Namespace(project=str(project), write=list(write), create=list(create),
                              check=list(checks), check_input=list(check_inputs), scoped=scoped, read=list(read), codex=codex,
                              max_jobs=jobs, max_parallel=parallel, check_timeout=30 if jobs == 1 else 120)


def ask(prompt):
    return input(prompt).strip()


def confirm(prompt):
    return ask(prompt).lower() in ('y', 'yes')


@contextmanager
def mcp_client(entry, project, log):
    # Real installed stdio server. Keep stdin open while an async sky_run is in flight.
    with log.open('ab') as stderr, subprocess.Popen(
        [entry['command'], *entry['args']], cwd=project, stdin=subprocess.PIPE,
        stdout=subprocess.PIPE, stderr=stderr, text=True, encoding='utf-8'
    ) as process:
        messages = queue.Queue()

        def read():
            try:
                for line in process.stdout:
                    messages.put(line)
            finally:
                messages.put(None)

        reader = threading.Thread(target=read, daemon=True)
        reader.start()
        sequence = 0

        def send(method, params, timeout=20):
            nonlocal sequence
            sequence += 1
            print(json.dumps({'jsonrpc': '2.0', 'id': sequence, 'method': method, 'params': params}),
                  file=process.stdin, flush=True)
            try:
                line = messages.get(timeout=timeout)
            except queue.Empty:
                raise ValueError(f'Sky MCP timed out. See {log}') from None
            if line is None:
                raise ValueError(f'Sky MCP stopped. See {log}')
            response = json.loads(line)
            if response.get('id') != sequence or 'result' not in response:
                raise ValueError(f'Sky MCP returned an invalid reply. See {log}')
            return response['result']

        try:
            hello = send('initialize', {'protocolVersion': agent.PROTOCOLS[0], 'capabilities': {},
                                        'clientInfo': {'name': 'sky-onboarding', 'version': '1'}})
            if hello.get('serverInfo', {}).get('name') != 'sky':
                raise ValueError('The MCP server did not identify itself as Sky')
            print('{"jsonrpc":"2.0","method":"notifications/initialized"}', file=process.stdin, flush=True)
            yield send
        finally:
            try:
                process.stdin.close()
            finally:
                try:
                    process.wait(timeout=25)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()
                reader.join(timeout=5)


def call_tool(send, name, *, timeout=20, **arguments):
    result = send('tools/call', {'name': name, 'arguments': arguments}, timeout)
    reply = result['content'][0]['text']
    if result.get('isError'):
        raise ValueError(reply)
    return json.loads(reply)


def print_json(value):
    print(json.dumps(value, ensure_ascii=True, indent=2))


def connect(sky, args):
    try:
        return connect_prompt(sky, args)
    except (EOFError, KeyboardInterrupt):
        print('\nSky project setup cancelled.')
        return 0


def connect_prompt(sky, args):
    project_path = args.project or ask('Project folder (enter its full path, or press Enter to quit): ')
    if not project_path:
        return 0
    if len(project_path) >= 2 and project_path[0] == project_path[-1] and project_path[0] in "'\"":
        project_path = project_path[1:-1]
    supplied = Path(project_path).expanduser()
    if not supplied.is_absolute():
        raise ValueError('Enter the full path to the project folder')
    project = supplied.resolve(strict=True)
    if not project.is_dir() or sky.BASE.is_relative_to(project) or project.is_relative_to(sky.BASE):
        raise ValueError('Choose an existing project outside the Sky installation')
    owned = project / '.sky-agent'
    if owned.exists() or owned.is_symlink():
        args = argparse.Namespace(project=str(project))
        policy = agent.doctor(sky, args)['policy']
        entry = agent.mcp_entry(sky, owned / 'policy.json', agent.sha(owned / 'policy.json'),
                                policy.get('parent_feedback', False), policy.get('handoff_only', False))
        codex = policy['native_subagents_disabled_in_project_config']
    else:
        client = ask('Parent client [1] Codex (default)  [2] Other stdio MCP: ') or '1'
        if client not in ('1', '2'):
            raise ValueError('Choose 1 for Codex or 2 for manual MCP')
        codex = client == '1'

        def paths(prompt):
            return [path.strip() for path in ask(prompt).split(',') if path.strip()]

        write = paths('Writable existing files, comma separated (relative paths): ')
        create = paths('New files allowed, comma separated (optional): ')
        if not write and not create:
            raise ValueError('Specify at least one writable or new file')
        check = ask('Acceptance command, run in the Linux worker (e.g. python3 -B tests.py): ')
        if not check:
            raise ValueError('An acceptance command is required')
        inputs = paths('Pin read-only acceptance files, comma separated (optional): ')
        scoped = confirm('Use only declared files in the worker snapshot? [y/N] ')
        reads = paths('Additional input files, comma separated (optional): ') if scoped else []
        print(f'\nSky will update {project / "AGENTS.md"} and create {owned}.')
        if codex:
            print(f'It will also configure {project / ".codex/config.toml"} and disable native subagents in this project.')
        print_json({'write': write, 'create': create, 'check': check, 'pinned_checks': inputs,
                    'snapshot': 'explicit' if scoped else 'project', 'additional_inputs': reads})
        if not confirm('Apply this project setup? [y/N] '):
            return 0
        configuration = scope(project, write=write, checks=[check], create=create,
                              check_inputs=inputs, scoped=scoped, read=reads, codex=codex)
        entry = agent.init(sky, configuration)['mcp']
        policy = agent.doctor(sky, configuration)['policy']
    # Logs are kept with Sky, outside the project. The handshake starts no model.
    log = sky.BASE / 'runs' / ('connect-' + uuid.uuid4().hex + '.log')
    with mcp_client(entry, project, log) as send:
        names = {tool['name'] for tool in send('tools/list', {})['tools']}
        handoff = policy.get('handoff_only', False)
        feedback = policy.get('parent_feedback', False)
        expected = {tool['name'] for tool in agent.tools(feedback, handoff)}
        if not expected.issubset(names) or (handoff and names != expected):
            raise ValueError('Sky MCP did not return the expected project tools')
        if not handoff and call_tool(send, 'sky_policy')['project'] != str(project):
            raise ValueError('Sky MCP did not return the expected project policy')
    print_json({'ok': True, 'project': str(project), 'model_calls': 0, 'mcp_stdio': 'verified',
                'parent_client_loaded': 'unverified',
                'manual_mcp': None if codex else {'sky': entry}})
    if codex:
        print('Reload this folder as a trusted project in Codex.')
    else:
        print('Add the stdio command and args above to your MCP client, then reload it.')
    if handoff:
        print('Ask your agent to submit the approved steps with sky_run_plan.')
    elif feedback:
        print('Ask your agent to call sky_policy and submit a task with sky_submit for review.')
    else:
        print('Ask your agent to call sky_policy, then delegate a small task inside the approved scope.')
    return 0


def case_directory(sky, name):
    sky.verify()
    sky.require_run_space(sky.BASE)
    root = sky.BASE.parent / (name + '-' + uuid.uuid4().hex)
    mkdir_private(root)
    return root


def public_fixture(project):
    mkdir_private(project)
    (project / 'sample.py').write_bytes(SAMPLE)
    (project / 'acceptance.py').write_bytes(CHECK)
    return project


def fixture_mcp(sky, project, *, codex=False):
    return agent.init(sky, scope(project, write=['sample.py'], checks=['python3 -I -B acceptance.py'],
                                 check_inputs=['acceptance.py'], codex=codex, jobs=1, parallel=1))['mcp']


def accepted(project, candidate):
    try:
        target = agent.ordinary(candidate / 'sample.py')
        if target.stat().st_size > 4096 or agent.ordinary(project / 'acceptance.py').read_bytes() != CHECK:
            return False
        return ast.dump(ast.parse(target.read_bytes())) == ast.dump(ast.parse('VALUE = 7'))
    except (OSError, ValueError, SyntaxError):
        return False


def sky_candidate_accepted(project, result):
    return (result.get('state') == 'SUCCEEDED' and bool(result.get('candidate_receipt_sha256'))
            and agent.ordinary(project / 'sample.py').read_bytes() == SAMPLE
            and accepted(project, Path(result['candidate'])))


def demo(sky, args):
    if not args.allow_model_calls:
        raise ValueError('Demo uses one Sky job and may consume model quota. Rerun with --allow-model-calls.')
    started = time.monotonic()
    root = case_directory(sky, 'sky-demo')
    project = public_fixture(root / 'project')
    entry = fixture_mcp(sky, project)
    log = root / 'mcp.log'
    print(f'Running one Sky job in {project}.', file=sys.stderr, flush=True)
    with mcp_client(entry, project, log) as send:
        result = call_tool(send, 'sky_run', request_id='guided-demo', task=TASK,
                           timeout=agent.SKY_RUN_TIMEOUT_SECONDS)
    ok = sky_candidate_accepted(project, result)
    report = {'ok': ok, 'scenario': 'public MCP demo', 'sky_version': sky.VERSION, 'result': result,
              'independent_acceptance': ok, 'parent_client': 'built-in MCP test client',
              'duration_seconds': round(time.monotonic()-started, 3)}
    sky.save(root / 'DEMO.json', report)
    print_json(report | {'report': str(root / 'DEMO.json')})
    return 0 if ok else 2


def menu(sky, _args):
    try:
        choice = ask('\n[1] Connect a project (default)\n[2] Run a sample task with Sky\n[3] Finish for now\nChoose: ') or '1'
        if choice == '1':
            return connect(sky, argparse.Namespace(project=None))
        if choice == '2':
            if confirm('Run one Sky job on a built-in sample using your model quota? [y/N] '):
                return demo(sky, argparse.Namespace(allow_model_calls=True))
            return 0
        if choice == '3':
            return 0
        raise ValueError('Choose 1, 2 or 3, or rerun with the connect or demo command.')
    except (EOFError, KeyboardInterrupt):
        print('\nSky is installed. Run connect or demo when ready.')
        return 0


def parsers(sub):
    sub.add_parser('onboard', help='Choose what to do with an installed Sky')
    connect_parser = sub.add_parser('connect', help='Configure and verify a project-local MCP connection')
    connect_parser.add_argument('--project', help='Full path to the project folder')
    demo_parser = sub.add_parser('demo', help='Prove candidate delivery on a disposable MCP task')
    demo_parser.add_argument('--allow-model-calls', action='store_true')
