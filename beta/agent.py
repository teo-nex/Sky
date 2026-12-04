"""Project-scoped agent onboarding and a bounded, headless MCP stdio adapter.

Instructions and disabling native subagents are not an OS security boundary for
the parent. Worker isolation remains the independently pinned Sky OCI runtime.
"""
from __future__ import annotations

import errno
import hashlib
import json
import os
import re
import signal
import subprocess
import sys
import threading
import time
import tomllib
import uuid
from pathlib import Path
from file_updates import exclusive_lock, mkdir_private, publish_new, stage, write_new

PROTOCOLS = ('2025-11-25', '2025-06-18', '2025-03-26', '2024-11-05')
MARKER = '<!-- SKY AGENT POLICY v1 -->'
MAX_MESSAGE = 131072
MAX_TASK_CHARS = 1000
MAX_PLAN_STEPS = 8
MAX_WRITABLE_PATHS = 64
MAX_CHECKS = 16
SKY_RUN_TIMEOUT_SECONDS = 720
CODEX_TERMINAL_CALL = (
    'In Codex Code Mode, start functions.exec with this exact first line:\n'
    f'// @exec: {{"yield_time_ms": {SKY_RUN_TIMEOUT_SECONDS * 1000}}}\n'
    'Chain the requested follow-up operations in this same cell. Await Sky; check isError, parse content[0].text, '
    'and require state SUCCEEDED. Then await each explicitly requested delivery, read or check in order, stopping on error. '
    'Return the final result or first failure; without follow-ups return the Sky receipt. If the cell yields, resume it '
    f'with functions.wait and yield_time_ms={SKY_RUN_TIMEOUT_SECONDS * 1000}.'
)
SKY_RUN_INSTRUCTION = (
    'For one task call sky_run once. For related fixes use sky_run_plan once. Await the terminal result. '
    + CODEX_TERMINAL_CALL
)
HANDOFF_INSTRUCTION = (
    'Submit the ordered plan with sky_run_plan and wait for its terminal result. '
    'Report the status and candidate. If the job fails, report the failure without retrying. '
    + CODEX_TERMINAL_CALL
)
HANDOFF_TOOLS = frozenset(('sky_run_plan', 'sky_status', 'sky_result', 'sky_cancel'))
PROJECT_INSTRUCTION = (
    'For coding tasks the user delegates to Sky, use sky_delegate once for the related changes. '
    'Pass the absolute path of the currently open project and exact relative read, write and create paths. '
    'Select the project’s relevant acceptance commands and include their required files. '
    'Wait for the terminal result and review the candidate before applying anything. '
    'If Sky is unavailable or fails, report the reason and ask before switching execution modes. '
    + CODEX_TERMINAL_CALL
)
INSTALLATION_FILES = {'manifest_sha256': 'MANIFEST.json', 'config_sha256': 'config.json',
                      'profile_sha256': 'runtime/profile.json'}


def _mcp_log(event, **fields):
    try:
        record = {'ts': round(time.time(), 3), 'event': event, **fields}
        sys.stderr.write(json.dumps(record, ensure_ascii=False) + '\n')
        sys.stderr.flush()
    except OSError:
        pass


def sha(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def mcp_entry(sky, policy_path, policy_sha, parent_feedback=False, handoff_only=False):
    configuration = sky.read(sky.BASE / 'config.json')
    if (configuration.get('sandbox') == 'native_macos'
            or configuration.get('check_backend') == 'macos-seatbelt') and not (parent_feedback or handoff_only):
        return {
            'command': str(sky.core()),
            'args': ['mcp', 'serve', '--policy', str(policy_path), '--policy-sha256', policy_sha],
            'env_vars': [] if configuration.get('provider') == 'chatgpt' else [configuration['api_key_env']],
            'startup_timeout_sec': 10,
            'tool_timeout_sec': SKY_RUN_TIMEOUT_SECONDS,
        }
    return {
        'command': str(Path(sys.executable).resolve()),
        'args': ['-I', '-B', str(sky.BASE / 'sky.py'), 'serve', '--policy', str(policy_path),
                 '--policy-sha256', policy_sha],
        'env_vars': [] if configuration.get('provider') == 'chatgpt' else [configuration['api_key_env']],
        'startup_timeout_sec': 20,
        'tool_timeout_sec': 60 if parent_feedback else SKY_RUN_TIMEOUT_SECONDS,
    }


def registration(sky, args):
    sky.verify()
    config = sky.read(sky.BASE / 'config.json')
    entry = {
        'command': str(Path(sys.executable).resolve()),
        'args': ['-I', '-B', str(sky.BASE / 'sky.py'), 'serve', '--session-projects'],
        'env_vars': [] if config.get('provider') == 'chatgpt' else [config['api_key_env']],
        'startup_timeout_sec': 20,
        'tool_timeout_sec': SKY_RUN_TIMEOUT_SECONDS,
    }
    block = '[mcp_servers.sky]\n' + ''.join(
        key + ' = ' + json.dumps(value, ensure_ascii=False) + '\n' for key, value in entry.items()
    )
    result = {'mcp': entry, 'codex_toml': block, 'client_loaded': 'unverified',
              'prompt': 'Use Sky for all coding changes in my active project. ' + PROJECT_INSTRUCTION}
    if args.codex:
        home = Path(os.environ.get('CODEX_HOME') or (Path.home() / '.codex')).expanduser().resolve()
        home.mkdir(parents=True, exist_ok=True)
        path = home / 'config.toml'
        original = ordinary(path).read_bytes() if path.exists() or path.is_symlink() else None
        parsed = tomllib.loads((original or b'').decode('utf-8'))
        current = parsed.get('mcp_servers', {}).get('sky')
        if current != entry:
            if current is not None:
                raise ValueError('This Codex profile already has a Sky server. Choose a separate profile or merge agent-config output.')
            updated = (original or b'') + (b'\n\n' if original else b'') + block.encode('utf-8')
            tomllib.loads(updated.decode('utf-8'))
            mode = path.stat().st_mode & 0o777 if original is not None else 0o600
            temporary = stage(path, updated, mode)
            try:
                if original is None:
                    publish_new(temporary, path)
                else:
                    if ordinary(path).read_bytes() != original:
                        raise ValueError('Codex settings changed during registration. Run agent-config again.')
                    os.replace(temporary, path)
            finally:
                temporary.unlink(missing_ok=True)
        result['configured_path'] = str(path)
    return result


def request_scope(sky, args):
    from general_project import MAX_FILES

    supplied = args.get('project')
    if not isinstance(supplied, str) or not Path(supplied).is_absolute():
        raise ValueError('Pass the absolute path of the active project')
    project = Path(supplied).resolve(strict=True)
    if (not project.is_dir() or project in (Path(project.anchor), Path.home().resolve())
            or project.is_relative_to(sky.BASE) or sky.BASE.is_relative_to(project)):
        raise ValueError('Choose a project directory outside the Sky installation and below the home or drive root')

    limits = {'read': MAX_FILES, 'write': MAX_WRITABLE_PATHS, 'create': MAX_WRITABLE_PATHS,
              'checks': MAX_CHECKS, 'check_inputs': MAX_FILES}
    for key, limit in limits.items():
        value = args.get(key, [])
        if not isinstance(value, list) or len(value) > limit or not all(isinstance(item, str) for item in value):
            raise ValueError(f'{key} must be a list of at most {limit} strings')
    writes, creates = args.get('write', []), args.get('create', [])
    if any({'agents.md', '.codex', '.sky-agent'}.intersection(name.casefold().split('/'))
           for name in writes + creates):
        raise ValueError('Coding jobs cannot edit agent instructions or integration settings')
    check_inputs = args.get('check_inputs', [])
    if set(check_inputs).intersection(writes + creates):
        raise ValueError('Acceptance inputs must be read-only')
    return {'project': str(project), 'write': writes, 'create': creates, 'checks': args['checks'],
            'check_timeout': 120, 'scoped_inputs': sorted(set(args.get('read', []) + writes + check_inputs))}


def write(path, data):
    write_new(Path(path), data)


def json_bytes(value):
    return (json.dumps(value, ensure_ascii=True, indent=2) + '\n').encode()


def ordinary(path):
    path = Path(path)
    if path.is_symlink() or not path.is_file() or path.stat().st_nlink != 1:
        raise ValueError('Expected an ordinary single-link file: ' + str(path))
    return path


def validate_task(task):
    if (not isinstance(task, str) or not task.strip() or len(task) > MAX_TASK_CHARS
            or '\x00' in task or any(0xd800 <= ord(c) <= 0xdfff for c in task)):
        raise ValueError(f'Task must contain 1–{MAX_TASK_CHARS} Unicode characters of nonblank text, without NUL')
    return task


def read_task(stream):
    limit = MAX_TASK_CHARS * 4
    raw = stream.read(limit + 1)
    if len(raw) > limit:
        raise ValueError(f'Task input exceeds {limit} UTF-8 bytes')
    try:
        task = raw.decode('utf-8')
    except UnicodeDecodeError:
        raise ValueError('Task input must be valid UTF-8') from None
    return validate_task(task)


def plan_submission(args):
    if set(args) != {'request_id', 'steps'}:
        raise ValueError('Only request_id and steps are accepted; scope/model/checks cannot be overridden')
    steps = args['steps']
    if not isinstance(steps, list) or not 1 <= len(steps) <= MAX_PLAN_STEPS:
        raise ValueError(f'Plan must contain 1–{MAX_PLAN_STEPS} ordered steps')
    task = '\n'.join(f'{index}. {validate_task(step).strip()}' for index, step in enumerate(steps, 1))
    return {'request_id': args['request_id'], 'task': validate_task(task)}

def terminal_submission(name, args):
    if name == 'sky_delegate':
        return args
    # The Python launcher already returns its compact receipt for every blocking call.
    if 'summary_only' in args:
        if not isinstance(args['summary_only'], bool):
            raise ValueError('summary_only must be a boolean')
        args = {key: value for key, value in args.items() if key != 'summary_only'}
    return plan_submission(args) if name == 'sky_run_plan' else args


def under_build(name):
    return any(part.casefold() == 'build' for part in name.split('/')[:-1])


def validate_scope(project, files, write_paths, create_paths, checks, *, scoped=False):
    from check_runner import parse_command, wrapper
    from general_project import MAX_FILES, canonical, relative

    writes = sorted({relative(path) for path in write_paths})
    creates = sorted({relative(path) for path in create_paths})
    if not 1 <= len(writes) + len(creates) <= MAX_WRITABLE_PATHS or set(writes) & set(creates):
        raise ValueError(f'Declare 1–{MAX_WRITABLE_PATHS} distinct writable paths across --write and --create')
    if any(under_build(name) for name in writes + creates):
        raise ValueError('Explicitly selected build files are read-only')
    if any(path not in files for path in writes):
        raise ValueError('Writable paths must already exist and be selected')
    occupied = {path.casefold() for path in files}
    input_dirs = {folder for name in files for folder in (project / name).parents if folder.is_relative_to(project)} if scoped else set()
    for path in creates:
        target = canonical(project / path, existing=False)
        if (path.casefold() in occupied or target.exists() or not target.parent.is_dir()):
            raise ValueError('Create paths must be absent under existing directories: ' + path)
        if scoped and target.parent not in input_dirs:
            raise ValueError('Select an input under the create path parent directory: ' + path)
        occupied.add(path.casefold())
    if len(files) + len(creates) > MAX_FILES:
        raise ValueError('New files exceed the repository file limit')
    if not 1 <= len(checks) <= MAX_CHECKS:
        raise ValueError(f'Declare 1–{MAX_CHECKS} acceptance checks')
    commands = [parse_command(command) for command in checks]
    for command in commands:
        wrapper(command)
    return writes, creates, commands


def child_result(folder, returncode, key_env):
    def load(name):
        try:
            with (folder / name).open('rb') as stream:
                value = json.loads(stream.read(MAX_MESSAGE + 1))
            return value if isinstance(value, dict) else {}
        except (ValueError, OSError):
            return {}

    def diagnostic(text):
        for name in (key_env, 'SKY_EPHEMERAL_KEY'):
            secret = os.environ.get(name)
            if secret:
                text = text.replace(secret, '[redacted]')
        return ' '.join(text.split())[:1200]

    result = load('stdout.json')
    if isinstance(result.get('ok'), bool):
        returncode_ok = returncode == 0 and result['ok']
        if returncode_ok:
            return result
    else:
        error = load('stderr.log') if returncode else {}
        result = ({key: error[key] for key in ('error', 'next_step') if key in error}
                  if error.get('ok') is False else {})
    result['ok'] = False
    message = result.get('error')
    result['error'] = diagnostic(message) if isinstance(message, str) and message.strip() else (
        'Sky did not deliver a verified result; inspect retained stderr and raw evidence'
    )
    if isinstance(result.get('next_step'), str):
        result['next_step'] = diagnostic(result['next_step'])
    else:
        result.pop('next_step', None)
    return result


def init(sky, args):
    """Install only explicit project-local files; never edits home/global config."""
    sky.verify()
    parent_feedback = bool(getattr(args, 'parent_feedback', False))
    handoff_only = bool(getattr(args, 'codex_handoff_only', False))
    if handoff_only and (not args.codex or parent_feedback):
        raise ValueError('--codex-handoff-only requires --codex and conflicts with --parent-feedback')
    if parent_feedback:
        sky.require_parent_feedback()
    project = Path(args.project).resolve(strict=True)
    if not project.is_dir() or project == sky.BASE or project.is_relative_to(sky.BASE) or sky.BASE.is_relative_to(project):
        raise ValueError('Project and installation must be disjoint directories')
    from general_project import MAX_FILE, MAX_FILES, MAX_TOTAL, relative

    check_input_names = sorted(set(getattr(args, 'check_input', ())))
    include_build = sorted(set(getattr(args, 'include_build_file', ())))
    input_names = sky.scoped_inputs(args, [*check_input_names, *include_build])
    exclude_media = getattr(args, 'exclude_media', False)
    files = sky.selected(project, input_names, exclude_media=exclude_media, include_build=include_build)
    writes, creates, commands = validate_scope(project, files, args.write, args.create, args.check,
                                               scoped=input_names is not None)
    if input_names is None and 'AGENTS.md' not in files and len(files) + len(creates) >= MAX_FILES:
        raise ValueError('AGENTS.md added by onboarding would exceed the repository file limit')
    check_inputs = {}
    for name in check_input_names:
        relative(name)
        if name not in files or name in writes or name == 'AGENTS.md':
            raise ValueError('Acceptance input must be an existing read-only file: ' + name)
        check_inputs[name] = sha(files[name])
    if any(x == 'AGENTS.md' or x.startswith(('.sky-agent/', '.codex/')) for x in writes + creates):
        raise ValueError('The agent integration policy is not a worker-editable input')
    sky.validate_contract(project, files, sorted(writes + creates), commands, args.check_timeout,
                          'Validate the operator input scope.')
    owned = project / '.sky-agent'
    if owned.exists() or owned.is_symlink():
        raise ValueError('Agent integration already exists; inspect agent-doctor')
    agents = project / 'AGENTS.md'
    original_agents = ordinary(agents).read_bytes() if agents.exists() or agents.is_symlink() else None
    if original_agents and MARKER.encode() in original_agents:
        raise ValueError('Sky policy marker already exists')
    codex = project / '.codex'
    if codex.is_symlink() or (codex.exists() and not codex.is_dir()):
        raise ValueError('Invalid .codex directory')
    config_path = codex / 'config.toml'
    original_config = ordinary(config_path).read_bytes() if config_path.exists() or config_path.is_symlink() else None
    config = tomllib.loads((original_config or b'').decode())
    if args.codex and ('features' in config or 'sky' in config.get('mcp_servers', {})):
        raise ValueError('Existing [features] or Sky MCP settings require an explicit manual merge; unchanged')
    policy = {'schema': 1, 'project': str(project), 'installation': str(sky.BASE),
              'manifest_sha256': sha(sky.BASE / 'MANIFEST.json'),
              'config_sha256': sha(sky.BASE / 'config.json'),
              'profile_sha256': sha(sky.BASE / 'runtime/profile.json'),
              'write': writes, 'create': creates, 'checks': args.check, 'check_inputs': check_inputs,
              'check_timeout': args.check_timeout, 'max_jobs': args.max_jobs,
              'max_parallel': args.max_parallel, 'allow_apply': False,
              'native_subagents_disabled_in_project_config': bool(args.codex),
              'parent_bypass_prevention': False, 'nested_workers': False,
              'parent_feedback': parent_feedback}
    if handoff_only:
        policy['handoff_only'] = True
    if input_names is not None:
        policy['scoped_inputs'] = input_names
    if exclude_media:
        policy['exclude_media'] = True
    if include_build:
        policy['include_build_files'] = include_build
    policy_data = json_bytes(policy)
    policy_sha = hashlib.sha256(policy_data).hexdigest()
    workflow = (
        'Use sky_submit, sky_status, sky_review, sky_feedback and sky_result with summary_only=true. '
        if policy['parent_feedback'] else
        SKY_RUN_INSTRUCTION + ' '
        'Use sky_policy if you need to inspect the configured scope. '
        'The asynchronous tools remain available for explicit lifecycle control. '
    )
    if handoff_only:
        workflow = HANDOFF_INSTRUCTION + ' '
    text = ('\n\n' + MARKER + '\n## Sky delegation\n'
            'These instructions govern the parent agent. Delegate additional coding agents only through the Sky MCP tools.\n'
            + workflow + 'Never launch native subagents, nested agent CLIs,\n'
            'direct model APIs or alternative worker services as a fallback. If Sky fails or the task is outside\n'
            'its declared scope, report the limitation. Do not silently retry a failed task.\n'
            'The operator fixes writable files, acceptance commands, model and limits. Do not edit .sky-agent,\n'
            '.codex, the installation or policy to broaden authority. Workers use their sealed tools; no nesting.\n'
            'Return the terminal status and candidate to the operator for review before applying. A tool success\n'
            'or lower token count does not establish correctness. This policy does not sandbox the parent.\n'
            '<!-- END SKY AGENT POLICY -->\n').encode()
    new_agents = (original_agents or b'') + text
    added_bytes = len(text) if input_names is None or 'AGENTS.md' in files else 0
    if len(new_agents) > MAX_FILE or sum(path.stat().st_size for path in files.values()) + added_bytes > MAX_TOTAL:
        raise ValueError('Agent onboarding would exceed the repository byte limit')
    entry = mcp_entry(sky, owned / 'policy.json', policy_sha, parent_feedback, handoff_only)
    new_config = None
    if args.codex:
        features = ['multi_agent', 'multi_agent_v2']
        top_level = ''
        agent_config = ''
        if handoff_only:
            features = ['multi_agent_v2', 'shell_tool', 'unified_exec', 'apps', 'plugins', 'code_mode']
            if set(config) & {'web_search', 'sandbox_mode', 'approval_policy', 'agents'}:
                raise ValueError('Existing Codex permissions or agent settings require a manual merge; unchanged')
            top_level = 'web_search = "disabled"\nsandbox_mode = "read-only"\napproval_policy = "never"\n\n'
            agent_config = '[agents]\nenabled = false\n\n'
            entry['enabled_tools'] = sorted(HANDOFF_TOOLS)
        block = ('\n\n# Sky project-local integration.\n' + agent_config + '[features]\n'
                 + ''.join(f'{name} = false\n' for name in features) + '\n[mcp_servers.sky]\n')
        block += ''.join(key + ' = ' + json.dumps(value, ensure_ascii=False) + '\n' for key, value in entry.items())
        new_config = top_level.encode() + (original_config or b'') + block.encode()
        tomllib.loads(new_config.decode())
    # All conflict and scope checks precede project writes. Save exact originals.
    mkdir_private(owned)
    written = []
    temporary_files = []
    created_codex = False
    try:
        write(owned / 'policy.json', policy_data)
        if original_agents is not None:
            write(owned / 'AGENTS.original', original_agents)
        if original_config is not None:
            write(owned / 'config.original', original_config)
        if new_config is not None:
            try:
                mkdir_private(codex)
                created_codex = True
            except FileExistsError:
                if codex.is_symlink() or not codex.is_dir():
                    raise ValueError('Invalid .codex directory')
        updates = [(agents, original_agents, new_agents)]
        if new_config is not None:
            updates.append((config_path, original_config, new_config))
        for target, original, content in updates:
            mode = (ordinary(target).stat().st_mode & 0o777) if original is not None else 0o600
            before = stage(target, original, mode) if original is not None else None
            if before is not None:
                temporary_files.append(before)
            after = stage(target, content, mode)
            temporary_files.append(after)
            if before is None:
                publish_new(after, target)
            else:
                if ordinary(target).read_bytes() != original:
                    raise ValueError('Project file changed during agent-init: ' + str(target))
                os.replace(after, target)
            written.append((target, before, content))
            after.unlink(missing_ok=True)
        receipt = {'schema': 1, 'project': str(project), 'policy_sha256': policy_sha,
                   'agents_sha256': sha(agents), 'had_agents': original_agents is not None,
                   'codex_config_sha256': sha(config_path) if new_config is not None else None,
                   'had_codex_config': original_config is not None, 'created_codex_directory': created_codex,
                   'agents_original_sha256': hashlib.sha256(original_agents).hexdigest() if original_agents is not None else None,
                   'config_original_sha256': hashlib.sha256(original_config).hexdigest() if original_config is not None else None,
                   'model_calls': 0, 'global_changes': False}
        write(owned / 'INSTALL.json', json_bytes(receipt))
    except BaseException as failure:
        conflicts = []
        for path, before, content in reversed(written):
            try:
                if ordinary(path).read_bytes() != content:
                    raise ValueError('Project file changed during rollback')
                if before is None:
                    path.unlink()
                else:
                    os.replace(before, path)
            except (OSError, ValueError):
                conflicts.append(str(path))
        if conflicts:
            raise ValueError('Agent-init rollback incomplete for ' + ', '.join(conflicts)
                             + '. Originals retained in ' + str(owned)) from failure
        for name in ('policy.json', 'AGENTS.original', 'config.original', 'INSTALL.json'):
            (owned / name).unlink(missing_ok=True)
        owned.rmdir()
        raise
    finally:
        for temporary in temporary_files:
            temporary.unlink(missing_ok=True)
        if created_codex and not (owned / 'INSTALL.json').is_file() and not any(codex.iterdir()):
            codex.rmdir()
    return {'ok': True, 'project': str(project), 'policy_sha256': policy_sha,
            'headless': True, 'global_changes': False, 'parent_bypass_prevention': False, 'mcp': entry,
            'next': ('Restart/reload the trusted project in Codex, then call sky_run_plan.'
                     if handoff_only else
                     'Restart/reload the trusted project in the client, then call sky_policy. Client loading is not yet verified.')}


def doctor(sky, args, *, removing=False):
    project = Path(args.project).resolve(strict=True)
    owned = project / '.sky-agent'
    receipt = sky.read(ordinary(owned / 'INSTALL.json'))
    policy = sky.read(ordinary(owned / 'policy.json'))
    if receipt['project'] != str(project) or receipt['policy_sha256'] != sha(owned / 'policy.json'):
        raise ValueError('Project policy or instructions changed')
    for target, installed, original, error in [
        (project/'AGENTS.md', receipt['agents_sha256'], receipt['agents_original_sha256'], 'Project policy or instructions changed'),
        (project/'.codex/config.toml', receipt['codex_config_sha256'], receipt['config_original_sha256'], 'Client configuration changed'),
    ]:
        if installed is None:
            continue
        actual = sha(ordinary(target)) if os.path.lexists(target) else None
        if actual != installed and not (removing and actual == original):
            raise ValueError(error)
    for name, field in [('AGENTS.original','agents_original_sha256'),('config.original','config_original_sha256')]:
        if receipt[field] is not None and sha(ordinary(owned / name)) != receipt[field]:
            raise ValueError('Original-file backup changed; refusing restoration')
    Manager.check_policy(sky, owned / 'policy.json', receipt['policy_sha256'])
    return {'ok': True, 'model_calls': 0, 'policy': policy,
            'client_loaded': 'not established by file inspection',
            'parent_bypass_prevention': False}


def remove(sky, args):
    doctor(sky, args, removing=True)
    project = Path(args.project).resolve(strict=True)
    owned = project / '.sky-agent'
    r = sky.read(owned / 'INSTALL.json')
    # Refuse deletion of unknown files and preserve all job evidence in install/runs.
    allowed = {'policy.json', 'INSTALL.json', 'AGENTS.original', 'config.original'}
    if any(x.name not in allowed or x.is_symlink() or not x.is_file() for x in owned.iterdir()):
        raise ValueError('Unrecognized integration files; refusing removal')
    for target, backup, existed in [(project / 'AGENTS.md', 'AGENTS.original', r['had_agents']),
                                   (project / '.codex/config.toml', 'config.original', r['had_codex_config'])]:
        if target.name == 'config.toml' and r['codex_config_sha256'] is None:
            continue
        if existed:
            data = ordinary(owned / backup).read_bytes()
            if ordinary(target).read_bytes() != data:
                tmp = stage(target, data, target.stat().st_mode & 0o777)
                try:
                    os.replace(tmp, target)
                finally:
                    tmp.unlink(missing_ok=True)
        else:
            target.unlink(missing_ok=True)
    if r['created_codex_directory'] and (project / '.codex').is_dir() and not any((project / '.codex').iterdir()):
        (project / '.codex').rmdir()
    for x in owned.iterdir():
        x.unlink()
    owned.rmdir()
    return {'ok': True, 'project_files_restored': True, 'job_evidence_preserved': True, 'global_changes': False}


class Manager:
    @staticmethod
    def check_policy(sky, path, expected):
        sky.verify()
        if sha(ordinary(path)) != expected:
            raise ValueError('Policy SHA mismatch; refusing work')
        p = sky.read(path)
        if p.get('schema') != 1 or p.get('installation') != str(sky.BASE):
            raise ValueError('Invalid policy installation')
        for field, name in INSTALLATION_FILES.items():
            if p.get(field) != sha(ordinary(sky.BASE / name)):
                raise ValueError('Pinned installation configuration changed')
        if not 1 <= p['max_jobs'] <= 64 or not 1 <= p['max_parallel'] <= 8 or p.get('allow_apply') is not False or p.get('nested_workers') is not False:
            raise ValueError('Invalid delegation limits')
        if not 1 <= len(p['write']) + len(p['create']) <= MAX_WRITABLE_PATHS:
            raise ValueError(f'Policy must declare 1–{MAX_WRITABLE_PATHS} writable paths')
        if not 1 <= len(p['checks']) <= MAX_CHECKS or not 1 <= p['check_timeout'] <= 120:
            raise ValueError(f'Policy must declare 1–{MAX_CHECKS} checks and a timeout of 1–120 seconds')
        if 'exclude_media' in p and (p['exclude_media'] is not True or 'scoped_inputs' in p):
            raise ValueError('Invalid media exclusion policy')
        if 'scoped_inputs' in p:
            paths = p['scoped_inputs']
            if (not isinstance(paths, list) or not all(isinstance(name, str) for name in paths)
                    or not set(p['write']).union(p.get('check_inputs', {})).issubset(paths)):
                raise ValueError('Invalid scoped input policy')
        build_files = p.get('include_build_files', [])
        if not isinstance(build_files, list) or not all(isinstance(name, str) for name in build_files):
            raise ValueError('Invalid exact build input policy')
        return p

    def __init__(self, sky, path=None, expected=None):
        self.sky, self.path, self.expected = sky, Path(path) if path is not None else None, expected
        self.mutex = threading.Lock()
        self.jobs = {}
        self.threads = []
        self.closing = False
        self.lock = None
        if self.path is None:
            sky.verify()
            self.session_pins = {name: sha(ordinary(sky.BASE / name)) for name in INSTALLATION_FILES.values()}
            self.policy = {'max_jobs': 64, 'max_parallel': 1}
            self.root = sky.BASE / 'runs' / ('agent-session-' + uuid.uuid4().hex)
            return
        self.policy = self.check_policy(sky, self.path, expected)
        self.root = sky.BASE / 'runs' / ('agent-' + expected[:24])
        self.root.mkdir(mode=0o700, exist_ok=True)
        self.lock_path = self.root / 'SERVER.guard'
        try:
            self.lock = exclusive_lock(self.lock_path)
        except OSError as error:
            if error.errno in (errno.EACCES, errno.EAGAIN, errno.EWOULDBLOCK):
                raise FileExistsError('Another Sky MCP server is serving this policy') from error
            raise
        try:
            self.recover_jobs()
        except BaseException:
            self.lock.close()
            raise

    def ensure_policy(self):
        if self.path is None:
            self.sky.verify()
            if any(sha(ordinary(self.sky.BASE / name)) != digest for name, digest in self.session_pins.items()):
                raise ValueError('Sky installation settings changed. Reopen the coding client.')
        else:
            self.check_policy(self.sky, self.path, self.expected)

    def recover_jobs(self):
        for folder in sorted(self.root.glob('job-*')):
            request = folder / 'REQUEST.json'
            done = folder / 'FINAL.json'
            # A crash before REQUEST is published did not allow a child to start.
            if not request.exists():
                continue
            req = self.sky.read(ordinary(request))
            ident = req['request_id']
            if ident in self.jobs or req.get('policy_sha256', self.expected) != self.expected:
                raise ValueError('Invalid or duplicate saved Sky request')
            if done.exists():
                final = self.sky.read(ordinary(done))
            else:
                cancel = folder / 'CANCEL'
                if not cancel.exists():
                    write(cancel, b'1')
                final = {'state': 'INTERRUPTED', 'error': 'The MCP server stopped before saving a final result',
                         'usage': {'state': 'unknown'}, 'finished_at': time.time(), 'retries': 0}
                write(done, json_bytes(final))
            self.jobs[ident] = {'folder': folder, 'request': req, 'final': final}

    def submit(self, args):
        dynamic = self.path is None
        core_fields = {'request_id', 'task'}
        if dynamic:
            required = core_fields | {'project', 'checks'}
            if not required <= args.keys() or args.keys() - required - {'read', 'write', 'create', 'check_inputs'}:
                raise ValueError('Provide request_id, task, project, checks and the exact file scope for this task')
        elif set(args) != core_fields:
            raise ValueError('Only request_id and task are accepted; scope/model/checks cannot be overridden')
        ident, task = args['request_id'], args['task']
        if not isinstance(ident, str) or not re.fullmatch(r'[A-Za-z0-9_-]{1,64}', ident):
            raise ValueError('Invalid request identity')
        validate_task(task)
        scope = {key: value for key, value in args.items() if key not in core_fields}
        with self.mutex:
            self.ensure_policy()
            if self.closing:
                raise ValueError('Server is closing')
            if ident in self.jobs:
                previous = self.jobs[ident]['request']
                if previous['task'] != task or previous.get('scope', {}) != scope:
                    raise ValueError('Request identity reused for a different task')
                return self.status({'request_id': ident})
            receipts = (job.get('final', {}) for job in self.jobs.values())
            if sum(not (r.get('state') == 'FAILED' and r.get('worker_started') is False)
                   for r in receipts) >= self.policy['max_jobs']:
                raise ValueError('Project submission budget exhausted; no automatic reset')
            if sum('final' not in j for j in self.jobs.values()) >= self.policy['max_parallel']:
                raise ValueError('Parallel job limit reached; no hidden queue')
            self.sky.require_run_space(self.sky.BASE)
            policy = request_scope(self.sky, args) if dynamic else self.policy
            project = Path(policy['project'])
            input_names = policy.get('scoped_inputs')
            files = self.sky.selected(project, input_names, exclude_media=policy.get('exclude_media', False),
                                      include_build=policy.get('include_build_files', ()))
            writes, creates, commands = validate_scope(project, files, policy['write'], policy['create'],
                                                       policy['checks'], scoped=input_names is not None)
            check_inputs = ({name: sha(files[name]) for name in set(args.get('check_inputs', []))}
                            if dynamic else policy.get('check_inputs', {}))
            if dynamic:
                policy.update(write=writes, create=creates, check_inputs=check_inputs)
            if any(name not in files or sha(files[name]) != digest for name, digest in check_inputs.items()):
                raise ValueError('Pinned acceptance inputs have changed; review the project configuration')
            self.sky.validate_contract(project, files, sorted(writes + creates), commands,
                                       policy['check_timeout'], task)
            if dynamic:
                self.root.mkdir(mode=0o700, exist_ok=True)
            folder = self.root / ('job-' + uuid.uuid4().hex)
            folder.mkdir(mode=0o700)
            req = {'request_id': ident, 'task': task, 'policy_sha256': self.expected,
                   'started_at': time.time(), 'retries': 0}
            if dynamic:
                req['scope'] = scope
            write(folder / 'REQUEST.json', json_bytes(req))
            self.jobs[ident] = {'folder': folder, 'request': req, 'policy': policy}
            thread = threading.Thread(target=self.execute, args=(ident,), daemon=False)
            self.threads.append(thread)
            thread.start()
            return self.status({'request_id': ident})

    def submit_and_notify(self, args, notify):
        if self.policy.get('parent_feedback'):
            raise ValueError('Use asynchronous tools when parent feedback is enabled')
        self.submit(args)
        with self.mutex:
            job = self.jobs[args['request_id']]
            final = job.get('final')
            if final is None:
                if 'notify' in job:
                    raise ValueError('A caller already awaits this job; use sky_status or sky_result')
                job['notify'] = notify
                return
        notify(self.terminal_result(job, final))

    def delivered_final(self, final):
        if final is None or final['state'] != 'SUCCEEDED':
            return final
        result = final.get('result') or {}
        try:
            run = Path(result['artifacts'])
            expected = result['candidate_receipt_sha256']
            if (not isinstance(expected, str) or not re.fullmatch(r'[0-9a-f]{64}', expected)
                    or run.parent != self.sky.BASE / 'runs' or not run.name.startswith('run-')
                    or Path(result['candidate']) != run / 'state/prepared/workspace'):
                raise ValueError('Invalid delivery reference')
            _, receipt = self.sky.candidate_receipt(run, expected)
            if receipt['revision'] != result['candidate_revision']:
                raise ValueError('Invalid delivery revision')
        except (ValueError, OSError, TypeError, KeyError):
            failure = {'ok': False, 'error': 'CANDIDATE_INVALIDATED: verified candidate changed or is missing'}
            failure.update((name, result[name]) for name in ('usage', 'run_id', 'worker_telemetry')
                           if name in result)
            return final | {'state': 'FAILED', 'result': failure}
        return final

    def terminal_result(self, job, final):
        final = self.delivered_final(final)
        value = {'request_id': job['request']['request_id'], 'state': final['state'],
                 'evidence_directory': str(job['folder'])}
        details = final.get('result', final)
        value['usage'] = details.get('usage', {'state': 'unknown'})
        names = (('candidate', 'candidate_revision', 'candidate_receipt_sha256', 'changed_file_count', 'checks')
                 if final['state'] == 'SUCCEEDED' else ('status', 'error', 'error_code', 'next_step', 'timed_out_checks'))
        value.update((name, details[name]) for name in (*names, 'run_id', 'worker_telemetry') if name in details)
        value['summary_json_bytes'] = len(json.dumps(value, ensure_ascii=True, separators=(',', ':')).encode())
        return value

    def execute(self, ident):
        j = self.jobs[ident]
        p, folder = j['policy'], j['folder']
        command = [sys.executable, '-I', '-B', str(self.sky.BASE / 'sky.py'), 'run',
                   '--project', p['project'], '--task-stdin',
                   '--check-timeout', str(p['check_timeout']), '--cancel-file', str(folder / 'CANCEL')]
        for key in ('write', 'create'):
            for name in p[key]:
                command.append('--' + key + '=' + name)
        for check in p['checks']:
            command.append('--check=' + check)
        if p.get('parent_feedback'):
            command.extend(['--parent-feedback-control', str(folder)])
        proc = None
        try:
            path, digest = self.path, self.expected
            if path is None:
                path = folder / 'INPUT-POLICY.json'
                data = json_bytes(p)
                write(path, data)
                digest = hashlib.sha256(data).hexdigest()
            command.extend(['--mcp-input-policy', str(path), '--mcp-input-policy-sha256', digest])
            _mcp_log('job_start', request_id=ident, folder=str(folder))
            with (folder / 'stdout.json').open('xb') as out, (folder / 'stderr.log').open('xb') as err:
                proc = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=out, stderr=err, shell=False)
                j['process'] = proc
                proc.communicate(j['request']['task'].encode('utf-8'))
                rc = proc.returncode  # sky.run owns deadline, cooperative cancellation and cleanup.
            result = child_result(folder, rc, self.sky.read(self.sky.BASE / 'config.json')['api_key_env'])
            status = result.get('status')
            cancelled = status == 'CANCELLED' or (status is None and (folder / 'CANCEL').exists())
            state = 'SUCCEEDED' if rc == 0 and result.get('ok') is True else 'CANCELLED' if cancelled else 'FAILED'
            _mcp_log('job_done', request_id=ident, state=state, exit_code=rc, error=result.get('error'))
            final = {'state': state,
                     'exit_code': rc, 'result': result, 'finished_at': time.time(), 'retries': 0}
        except Exception as e:
            final = {'state': 'FAILED', 'error': type(e).__name__, 'finished_at': time.time(), 'retries': 0}
            if proc is None:
                final['worker_started'] = False
        try:
            write(folder / 'FINAL.json', json_bytes(final))
        except OSError:
            final = {'state': 'FAILED', 'error': 'Could not persist final receipt',
                     'finished_at': time.time(), 'retries': 0}
        with self.mutex:
            j['final'] = final
            notify = j.pop('notify', None)
        if notify is not None:
            notify(self.terminal_result(j, final))

    def job(self, args):
        if set(args) != {'request_id'} or not isinstance(args['request_id'], str) or args['request_id'] not in self.jobs:
            raise ValueError('Unknown request identity')
        return self.jobs[args['request_id']]

    def pending(self, j):
        if not self.policy.get('parent_feedback') or 'final' in j:
            return None
        pointer = j['folder'] / 'PARENT-CHANNEL.json'
        if not pointer.exists():
            return None
        channel = self.sky.read(ordinary(pointer))
        state = Path(channel['state'])
        run = Path(channel['run'])
        if state != run / 'state' or run.parent != self.sky.BASE / 'runs' or not run.name.startswith('run-'):
            raise ValueError('Invalid bound parent channel')
        if not state.exists():
            return None
        if state.is_symlink() or run.is_symlink():
            raise ValueError('Parent channel changed')
        for path in sorted(state.glob('parent-review-*.request.json')):
            reply = path.with_name(path.name.replace('.request.json','.reply.json'))
            if reply.exists():
                continue
            data = ordinary(path).read_bytes()
            request = json.loads(data)
            if request.get('candidate') != str(state / 'prepared' / 'workspace'):
                raise ValueError('Candidate is outside the bound worker state')
            return dict(request, request_sha256=hashlib.sha256(data).hexdigest(), channel_file=str(path))
        return None

    def review(self, args):
        j = self.job(args)
        pending = self.pending(j)
        if pending is None:
            raise ValueError('Worker has no pending parent review')
        return {k:v for k,v in pending.items() if k != 'channel_file'}

    def feedback(self, args):
        if set(args) != {'request_id','round','request_sha256','decision','feedback'}:
            raise ValueError('Expected request identity, round, digest, decision and feedback')
        with self.mutex:
            j = self.job({'request_id':args['request_id']})
            pending = self.pending(j)
            if pending is None or type(args['round']) is not int or args['round'] != pending['round'] or args['request_sha256'] != pending['request_sha256']:
                raise ValueError('Stale or replayed parent feedback')
            decision, text = args['decision'], args['feedback']
            if decision not in {'accept','revise','reject'} or not isinstance(text,str) or len(text.encode()) > 16000 or '\x00' in text:
                raise ValueError('Invalid parent feedback')
            if (decision == 'revise' and not text.strip()) or (decision == 'accept' and text):
                raise ValueError('Revision needs comments; accept needs empty feedback')
            path = Path(pending['channel_file'])
            target = path.with_name(path.name.replace('.request.json','.reply.json'))
            stage = path.with_name('.feedback-' + uuid.uuid4().hex)
            value = {k:args[k] for k in ('round','request_sha256','decision','feedback')}
            write(stage,json_bytes(value))
            if target.exists():
                raise ValueError('Feedback already published')
            os.rename(stage,target)  # Complete JSON becomes visible in one operation.
            write(j['folder'] / ('PARENT-FEEDBACK-%04d.json' % args['round']),json_bytes(value))
        return self.status({'request_id':args['request_id']})

    def job_status(self, j, final):
        if final is not None:
            state = final['state']
        else:
            state = 'AWAITING_REVIEW' if self.pending(j) is not None else 'RUNNING'
        log = j['folder'] / 'stderr.log'
        run_id = (final or {}).get('result', {}).get('run_id')
        if isinstance(run_id, str) and re.fullmatch(r'run-[0-9a-f]{32}', run_id):
            events = self.sky.BASE / 'runs' / run_id / 'events.jsonl'
            if events.is_file() and events.resolve() == events:
                log = events
        value = {'request_id': j['request']['request_id'], 'state': state,
                 'cancel_requested': (j['folder'] / 'CANCEL').exists(), 'retries': 0,
                 'live_log': str(log) if log.is_file() else None,
                 'job_stderr': str(j['folder'] / 'stderr.log')}
        if final is not None and state != 'SUCCEEDED':
            details = final.get('result', final)
            value.update((name, details[name]) for name in ('status', 'error', 'error_code', 'timed_out_checks')
                         if name in details)
        return value

    def status(self, args):
        j = self.job(args)
        return self.job_status(j, self.delivered_final(j.get('final')))

    def result(self, args):
        if not isinstance(args.get('summary_only', False), bool):
            raise ValueError('summary_only must be a boolean')
        j = self.job({key: value for key, value in args.items() if key != 'summary_only'})
        final = j.get('final')
        if args.get('summary_only') and final is not None:
            return self.terminal_result(j, final)
        final = self.delivered_final(final)
        return self.job_status(j, final) | {'evidence_directory': str(j['folder']), 'final': final}

    def cancel(self, args):
        j = self.job(args)
        if 'final' not in j and not (j['folder'] / 'CANCEL').exists():
            write(j['folder'] / 'CANCEL', b'1')
        return self.status(args)

    def close(self):
        self.closing = True
        for ident in list(self.jobs):
            self.cancel({'request_id': ident})
        for thread in self.threads:
            thread.join()
        if self.lock is not None:
            self.lock.close()


def tools(parent_feedback=False, handoff_only=False, session_projects=False):
    ident = {'type': 'string', 'pattern': '^[A-Za-z0-9_-]{1,64}$'}
    submission = {'request_id': ident, 'task': {'type': 'string', 'minLength': 1, 'maxLength': MAX_TASK_CHARS}}
    def tool(name, description, properties, required):
        return {'name': name, 'description': description, 'inputSchema': {
            'type': 'object', 'properties': properties, 'required': required, 'additionalProperties': False}}
    lifecycle = [tool('sky_' + name, description, {'request_id': ident}, ['request_id']) for name, description in [
                ('status', 'Read job lifecycle state; RUNNING is not a successful solution.'),
                ('cancel', 'Request cooperative cancellation; poll until terminal, retain all evidence.')]]
    lifecycle.append(tool('sky_result', 'Read terminal result and evidence paths. Use summary_only for compact status.',
                          {'request_id': ident, 'summary_only': {'type': 'boolean'}}, ['request_id']))
    if session_projects:
        paths = {'type': 'array', 'items': {'type': 'string'}}
        scope = {**submission, 'project': {'type': 'string', 'description': 'Absolute path of the active project'},
                 'read': {**paths, 'description': 'Exact existing paths, relative to project'},
                 'write': {**paths, 'description': 'Exact existing paths the worker can edit'},
                 'create': {**paths, 'description': 'Exact new paths the worker can create'},
                 'check_inputs': {**paths, 'description': 'Existing read-only acceptance files, pinned before execution'},
                 'checks': {**paths, 'minItems': 1, 'maxItems': MAX_CHECKS,
                            'description': 'Acceptance commands run without network inside the configured isolation backend'}}
        return [tool('sky_delegate', PROJECT_INSTRUCTION + ' Declare one or more writable paths. '
                     'Returns a verified candidate without applying it. The request_id is idempotent in this server session.',
                     scope, ['request_id', 'task', 'project', 'checks']), *lifecycle]
    result = [tool('sky_policy', 'Read operator scope, limits and enforcement limitations. No inference.', {}, []),
              tool('sky_submit', 'Submit one coding worker through Sky; fixed operator scope/model/checks. Idempotent request_id; no retries or auto-apply.',
                   submission, ['request_id', 'task']), *lifecycle]
    if parent_feedback:
        result.extend([
            tool('sky_review','Read verified candidate and current review identity. No inference.',{'request_id':ident},['request_id']),
            tool('sky_feedback','Accept, reject, or send concrete comments to the SAME worker. No reset of history, time or counters.',
                 {'request_id':ident,'round':{'type':'integer','minimum':1},'request_sha256':{'type':'string'},
                  'decision':{'type':'string','enum':['accept','revise','reject']},'feedback':{'type':'string','maxLength':16000}},
                 ['request_id','round','request_sha256','decision','feedback'])])
    else:
        summary = {'type': 'boolean', 'description': 'Return the compact terminal receipt. This launcher already uses it by default.'}
        result.append(tool('sky_run', 'Submit one coding worker and wait for its terminal status and candidate. '
                           'Use this single call for routine delegation; request_id is idempotent. '
                           'The candidate is never applied automatically. ' + CODEX_TERMINAL_CALL,
                           {**submission, 'summary_only': summary}, ['request_id', 'task']))
        result.append(tool('sky_run_plan',
                           'Delegate a related set of fixes in one call and wait for one verified candidate. '
                           'Provide ordered steps on the same project. A single worker follows them in one workspace '
                           'with the configured scope and checks. Combined steps including numbering must fit '
                           '1000 characters. Use this for related fixes and stop after the terminal result. '
                           'The candidate is never applied automatically. ' + CODEX_TERMINAL_CALL,
                           {'request_id': ident, 'summary_only': summary, 'steps': {'type': 'array', 'minItems': 1,
                             'maxItems': MAX_PLAN_STEPS, 'items': submission['task']}},
                           ['request_id', 'steps']))
    return [tool for tool in result if tool['name'] in HANDOFF_TOOLS] if handoff_only else result


def serve(sky, args):
    session_projects = getattr(args, 'session_projects', False)
    if (not session_projects and not args.policy_sha256) or (session_projects and args.policy_sha256):
        raise ValueError('Supply both --policy and --policy-sha256 for a fixed project, or --session-projects alone')
    manager = Manager(sky, args.policy, args.policy_sha256)
    handoff_only = bool(manager.policy.get('handoff_only'))
    initialized = False
    stdout_mutex = threading.Lock()

    def reply(response):
        with stdout_mutex:
            print(json.dumps(response, ensure_ascii=True), flush=True)

    def tool_value(result):
        return {'content': [{'type': 'text', 'text': json.dumps(result, ensure_ascii=True)}], 'isError': False}

    def complete(ident, result):
        try:
            reply({'jsonrpc': '2.0', 'id': ident, 'result': tool_value(result)})
        except BrokenPipeError:
            pass  # The client disconnected. The final receipt is already on disk.

    def stop(signum, frame):
        raise KeyboardInterrupt
    previous = signal.signal(signal.SIGTERM, stop)
    try:
        while True:
            line = sys.stdin.buffer.readline(MAX_MESSAGE + 1)
            if not line:
                break
            ident = None
            try:
                if len(line) > MAX_MESSAGE or not line.endswith(b'\n'):
                    raise ValueError('MCP message exceeds the framing limit')
                req = json.loads(line)
                if not isinstance(req, dict) or req.get('jsonrpc') != '2.0' or not isinstance(req.get('method'), str):
                    raise ValueError('Invalid JSON-RPC request')
                ident = req.get('id')
                if ident is None:  # Notifications never receive a response.
                    continue
                method, params = req['method'], req.get('params', {})
                if not isinstance(params, dict):
                    raise ValueError('Expected object params')
                if method == 'initialize':
                    requested = params.get('protocolVersion')
                    protocol = requested if requested in PROTOCOLS else PROTOCOLS[0]
                    workflow = ('Read sky_policy.' if manager.policy.get('parent_feedback') else
                                SKY_RUN_INSTRUCTION)
                    if handoff_only:
                        workflow = HANDOFF_INSTRUCTION
                    if session_projects:
                        workflow = 'Use sky_delegate for a project task and wait for its terminal receipt.'
                    value = {'protocolVersion': protocol, 'capabilities': {'tools': {'listChanged': False}},
                             'serverInfo': {'name': 'sky', 'version': sky.VERSION},
                             'instructions': (workflow if session_projects else
                                              'Delegate only through Sky. ' + workflow + ' No hidden retries. '
                                              'Parent bypass prevention is not established.')}
                    initialized = True
                elif not initialized:
                    raise ValueError('Initialize before using tools')
                elif method == 'ping':
                    value = {}
                elif method == 'tools/list':
                    value = {'tools': tools(bool(manager.policy.get('parent_feedback')), handoff_only, session_projects)}
                elif method == 'tools/call':
                    try:
                        if not session_projects:
                            manager.ensure_policy()
                        name, arguments = params.get('name'), params.get('arguments', {})
                        if handoff_only and name not in HANDOFF_TOOLS:
                            raise ValueError('Tool is unavailable in the handoff-only profile')
                        if not isinstance(arguments, dict):
                            raise ValueError('Expected object tool arguments')
                        if session_projects and name not in ('sky_delegate', 'sky_status', 'sky_cancel', 'sky_result'):
                            raise ValueError('Unknown session project tool')
                        terminal = ('sky_delegate',) if session_projects else ('sky_run', 'sky_run_plan')
                        if name in terminal:
                            submission = terminal_submission(name, arguments)
                            manager.submit_and_notify(submission, lambda result, ident=ident: complete(ident, result))
                            continue
                        if name == 'sky_policy' and not arguments:
                            result = manager.policy
                        else:
                            handlers = {'sky_submit': manager.submit, 'sky_status': manager.status,
                                        'sky_cancel': manager.cancel, 'sky_result': manager.result}
                            if manager.policy.get('parent_feedback'):
                                handlers.update(sky_review=manager.review,sky_feedback=manager.feedback)
                            if name not in handlers:
                                raise ValueError('Unknown tool or invalid arguments')
                            result = handlers[name](arguments)
                        value = tool_value(result)
                    except (ValueError, OSError, RuntimeError) as e:
                        value = {'content': [{'type': 'text', 'text': str(e)}], 'isError': True}
                else:
                    response = {'jsonrpc': '2.0', 'id': ident, 'error': {'code': -32601, 'message': 'Method not found'}}
                    reply(response)
                    continue
                response = {'jsonrpc': '2.0', 'id': ident, 'result': value}
            except (ValueError, TypeError, KeyError) as e:
                response = {'jsonrpc': '2.0', 'id': ident, 'error': {'code': -32600, 'message': str(e)}}
            reply(response)
            if len(line) > MAX_MESSAGE:
                break
    except KeyboardInterrupt:
        # SIGTERM/SIGINT are cooperative server shutdown, not a failed RPC.
        # The same drain below must finish before returning to the client.
        pass
    finally:
        manager.close()
        signal.signal(signal.SIGTERM, previous)


def snapshot_options(parser):
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument('--scoped', action='store_true', help='Snapshot only declared input files')
    modes.add_argument('--exclude-media', action='store_true', help='Omit files with common image, audio and video extensions')


def parsers(sub):
    registration_parser = sub.add_parser('agent-config', help='Configure Sky once in a coding client, for any active project')
    registration_parser.add_argument('--codex', action='store_true', help='Register Sky in this Codex profile')
    init_parser = sub.add_parser('agent-init', help='Install project-local parent instructions and optional Codex MCP settings')
    init_parser.add_argument('--project', required=True)
    init_parser.add_argument('--write', action='append', default=[])
    init_parser.add_argument('--create', action='append', default=[])
    snapshot_options(init_parser)
    init_parser.add_argument('--read', action='append', default=[], help='Additional exact input path (requires --scoped)')
    init_parser.add_argument('--include-build-file', action='append', default=[],
                             help='Include an exact read-only file under build/')
    init_parser.add_argument('--check', action='append', required=True)
    init_parser.add_argument('--check-input', action='append', default=[],
                             help='Pin an existing read-only acceptance file for every delegated job')
    init_parser.add_argument('--check-timeout', type=int, choices=range(1, 121), default=120)
    init_parser.add_argument('--max-jobs', type=int, choices=range(1, 65), default=8)
    init_parser.add_argument('--max-parallel', type=int, choices=range(1, 9), default=2)
    init_parser.add_argument('--parent-feedback',action='store_true',help='Wait for parent review before accepting each verified candidate; continue the same worker for comments')
    init_parser.add_argument('--codex', action='store_true', help='Add project config; disables native subagent tools, not parent shell/network')
    init_parser.add_argument('--codex-handoff-only', action='store_true',
                             help='With --codex, use a read-only project profile for terminal plan delegation')
    for name in ('agent-doctor', 'agent-remove'):
        parser = sub.add_parser(name)
        parser.add_argument('--project', required=True)
    server = sub.add_parser('serve', help='Headless MCP stdio server; stdout contains only protocol messages')
    mode = server.add_mutually_exclusive_group(required=True)
    mode.add_argument('--policy')
    mode.add_argument('--session-projects', action='store_true')
    server.add_argument('--policy-sha256')
