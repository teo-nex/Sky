"""Small opt-in Codex comparison. All inputs originate in the built-in task pack."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import time

from onboarding import (TASK, accepted, call_tool, case_directory, fixture_mcp,
                        mcp_client, print_json, public_fixture, sky_candidate_accepted)

TASK_ID = 'value-assignment-v1'
REQUEST_ID = 'guided-benchmark'
TOKEN_FIELDS = ('input_tokens', 'output_tokens', 'cached_input_tokens')
BENCH_TIMEOUT = 840


def valid_count(value):
    return type(value) is int and value >= 0


def parent_usage(events, completed):
    counts = {name: [] for name in TOKEN_FIELDS}
    turns = started = 0
    clean = completed
    with events.open(encoding='utf-8', errors='replace') as stream:
        for line in stream:
            try:
                event = json.loads(line)
            except ValueError:
                clean = False
                continue
            if not isinstance(event, dict):
                clean = False
                continue
            clean = clean and event.get('type') != 'turn.failed'
            started += event.get('type') == 'turn.started'
            if event.get('type') != 'turn.completed':
                continue
            turns += 1
            usage = event.get('usage')
            if isinstance(usage, dict):
                for name, values in counts.items():
                    if valid_count(usage.get(name)):
                        values.append(usage[name])
    attempts = max(started, turns)
    known = {name: sum(values) for name, values in counts.items() if values}
    totals = {name: known[name] if clean and attempts and len(values) == attempts else None
              for name, values in counts.items()}
    state = 'complete' if all(totals[name] is not None for name in TOKEN_FIELDS[:2]) else (
        'partial' if known else 'unknown')
    return {'state': state, 'turns': attempts, 'known_tokens': known, **totals}


def combined_usage(parent, worker):
    counters = {name: parent[name] + worker[name]
                if valid_count(parent.get(name)) and valid_count(worker.get(name)) else None
                for name in TOKEN_FIELDS}
    if parent['state'] != 'complete' or worker.get('state') != 'complete':
        counters = dict.fromkeys(TOKEN_FIELDS)
    return counters


def git_fixture(project):
    subprocess.run(['git', '-c', 'init.templateDir=', 'init', '--quiet'], cwd=project,
                   stdin=subprocess.DEVNULL, capture_output=True, timeout=15, check=True)


def codex_binary(requested, windows):
    found = shutil.which(requested or ('codex.exe' if windows else 'codex'))
    if windows and not requested and not found:
        found = shutil.which('codex.cmd')
        if found:
            # Launch the executable from the official npm layout directly.
            # cmd.exe would reinterpret parts of the project path and prompt.
            layout = Path('vendor/x86_64-pc-windows-msvc/bin/codex.exe')
            packages = Path(found).parent / 'node_modules'
            architecture = '@openai/codex-win32-x64'
            candidates = [packages / architecture / layout,
                          packages / '@openai/codex/node_modules' / architecture / layout]
            found = next((str(path) for path in candidates if path.is_file()), None)
    if not found or (windows and Path(found).suffix.lower() != '.exe'):
        raise ValueError('Install Codex and provide the native Codex executable with --codex-bin.')
    return str(Path(found).resolve(strict=True))


def run_parent(binary, project, home, model, effort, prompt, *, mcp=None):
    # Project trust normally comes from user config. Pass the one generated
    # MCP server as a process-local override while ignoring that config.
    command = [binary, '-a', 'never', 'exec', '--ignore-user-config', '--ignore-rules',
               '--ephemeral', '--sandbox', 'workspace-write', '--json', '--cd', str(project),
               '-m', model, '-c', 'model_reasoning_effort=' + json.dumps(effort),
               '-c', 'features.multi_agent=false', '-c', 'features.multi_agent_v2=false',
               '-c', 'agents.enabled=false']
    if mcp is not None:
        fields = ', '.join(key + ' = ' + json.dumps(value, ensure_ascii=False) for key, value in mcp.items())
        command.extend(['-c', 'mcp_servers.sky={' + fields + '}'])
    command.append(prompt)
    logs = project.with_name(project.name + '-events.jsonl')
    stderr = project.with_name(project.name + '-stderr.log')
    env = os.environ | {'CODEX_HOME': str(home)}
    for key in ('CODEX_API_KEY', 'OPENAI_API_KEY', 'OPENAI_BASE_URL', 'CODEX_THREAD_ID'):
        env.pop(key, None)
    start = time.monotonic()
    with logs.open('xb') as out, stderr.open('xb') as err:
        try:
            process = subprocess.run(command, env=env, cwd=project,
                                     stdin=subprocess.DEVNULL, stdout=out, stderr=err, timeout=BENCH_TIMEOUT)
            status, code = 'exited', process.returncode
        except subprocess.TimeoutExpired:
            status, code = 'timeout', None
        except OSError:
            status, code = 'launch_failed', None
    return {'status': status, 'returncode': code, 'seconds': round(time.monotonic() - start, 3),
            'usage': parent_usage(logs, code == 0)}


def benchmark(sky, args):
    if not args.allow_model_calls:
        raise ValueError('Benchmark uses two Codex runs and up to one Sky job. Rerun with --allow-model-calls.')
    home = Path(args.codex_home).expanduser().resolve(strict=True)
    if (home == (Path.home() / '.codex').resolve() or not home.is_dir()
            or any((home / name).exists() or (home / name).is_symlink()
                   for name in ('skills', 'AGENTS.md', 'AGENTS.override.md'))):
        raise ValueError('Use a dedicated signed-in Codex home without personal instructions or skills.')
    if not (home / 'auth.json').is_file():
        raise ValueError('Sign in to Codex in the dedicated home with file-backed credentials first.')
    auth = sky.read(home / 'auth.json')
    if not isinstance(auth, dict) or auth.get('auth_mode') != 'chatgpt':
        raise ValueError('The dedicated Codex home must use ChatGPT sign-in.')
    del auth
    binary = codex_binary(args.codex_bin, os.name == 'nt')
    version = subprocess.check_output([binary, '--version'], encoding='utf-8', timeout=15).strip()
    if not version.startswith('codex-cli '):
        raise ValueError('Expected the Codex CLI executable')
    if not shutil.which('git'):
        raise ValueError('Git is required to start both Codex arms in isolated repositories.')

    root = case_directory(sky, 'sky-benchmark')
    solo = public_fixture(root / 'codex')
    team = public_fixture(root / 'codex-sky')
    for project in (solo, team):
        git_fixture(project)
    entry = fixture_mcp(sky, team, codex=True)
    with mcp_client(entry, team, root / 'mcp.log') as send:
        tools = send('tools/list', {})['tools']
        if not any(tool['name'] == 'sky_run' for tool in tools):
            raise ValueError('Sky MCP did not advertise sky_run')
    print(f'Benchmark workspaces and local evidence: {root}', file=sys.stderr, flush=True)

    solo_result = run_parent(binary, solo, home, args.model, args.reasoning_effort,
                             TASK + ' Edit the file directly without delegation.')
    solo_result['accepted'] = (solo_result['returncode'] == 0 and accepted(solo, solo)
                               and {file.name for file in solo.iterdir()} == {'.git', 'sample.py', 'acceptance.py'})
    team_prompt = (TASK + ' Do not edit files yourself. Call the Sky MCP sky_run tool once with request_id '
                   + REQUEST_ID + ' and the original task as its task argument. Wait for terminal status. '
                   'Return the candidate reference without applying it. No fallback or retries.')
    team_result = run_parent(binary, team, home, args.model, args.reasoning_effort, team_prompt, mcp=entry)
    try:
        with mcp_client(entry, team, root / 'mcp.log') as send:
            job = call_tool(send, 'sky_result', request_id=REQUEST_ID)
        worker_state = job['state']
        final = job.get('final') or {}
        worker = (final.get('result') or final) | {'state': worker_state}
        candidate_ok = sky_candidate_accepted(team, worker)
        worker_usage = worker.get('usage', {'state': 'unknown'})
    except (OSError, ValueError, KeyError):
        candidate_ok, worker_state, worker_usage = False, 'unavailable', {'state': 'unknown'}
    team_result['accepted'] = team_result['returncode'] == 0 and candidate_ok
    team_result['worker_state'] = worker_state
    team_result['worker_usage'] = worker_usage
    team_result['combined_tokens'] = combined_usage(team_result['usage'], worker_usage)

    solo_tokens, team_tokens = solo_result['usage'], team_result['combined_tokens']
    delta = {name: team_tokens[name] - solo_tokens[name]
             for name in TOKEN_FIELDS if valid_count(team_tokens[name]) and valid_count(solo_tokens[name])}
    both_pass = solo_result['accepted'] and team_result['accepted']
    worker_config = sky.read(sky.BASE / 'config.json')
    report = {
        'schema': 1, 'task': TASK_ID, 'sky_version': sky.VERSION, 'codex_version': version,
        'codex_model_requested': args.model, 'codex_reasoning_effort': args.reasoning_effort,
        'worker_model_configured': worker_config['model'],
        'worker_reasoning_effort': worker_config.get('reasoning_effort'),
        'codex': solo_result, 'codex_sky': team_result,
        'sky_minus_codex_tokens': delta if both_pass and all(name in delta for name in TOKEN_FIELDS[:2]) else None,
        'billing_estimate': None, 'automatic_retries': 0,
    }
    sky.save(root / 'BENCHMARK.json', report)
    print_json(report | {'report': str(root / 'BENCHMARK.json')})
    return 0 if both_pass else 2


def parser(sub, efforts):
    command = sub.add_parser('benchmark', help='Compare Codex and Codex + Sky on one built-in task')
    command.add_argument('--against', required=True, choices=['codex'])
    command.add_argument('--codex-home', required=True, help='Dedicated signed-in CODEX_HOME')
    command.add_argument('--codex-bin', help='Path to a native Codex executable')
    command.add_argument('--model', required=True, help='Use this parent model in both arms')
    command.add_argument('--reasoning-effort', choices=efforts, default='medium')
    command.add_argument('--allow-model-calls', action='store_true')
