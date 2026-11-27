#!/usr/bin/env python3
"""Sky closed beta: explicit project scope, native core, networkless repository checks.
SPDX-License-Identifier: MPL-2.0
"""
from __future__ import annotations
import argparse, hashlib, json, os, re, shlex, shutil, stat, subprocess, sys, tempfile, time, uuid
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack
from pathlib import Path

VERSION='0.1.0-beta.4'
MIN_RUN_DISK_BYTES=5*1024**3
REASONING_EFFORTS=('none','minimal','low','medium','high','xhigh','max')
sys.dont_write_bytecode=True
BASE=Path(__file__).resolve().parent
sys.path.insert(0,str(BASE/'runtime'))
sys.path.insert(0,str(BASE))
from file_updates import exclusive_lock, mkdir_private, publish_new, stage, write_new
IMAGE=('python@sha256:281d39ff02e3b389401586134ff9e6572954687822a58055ec07a60ded4e0b7f' if sys.platform=='darwin' else
       'python@sha256:47f36929d95852c8aa959380eeeea761ba7411ebe793d090da4cd518ac3af237')
def save(path,value):
    write_new(Path(path), (json.dumps(value,ensure_ascii=False,indent=2)+'\n').encode('utf-8'))
def read(path):return json.loads(Path(path).read_text(encoding='utf-8'))
def digest(path):return hashlib.sha256(Path(path).read_bytes()).hexdigest()
def require_run_space(prefix):
    free=shutil.disk_usage(prefix).free
    if free<MIN_RUN_DISK_BYTES:
        raise ValueError(f'Sky needs at least 5 GiB free on its installation volume ({free/1024**3:.2f} GiB available at {prefix})')
def core():return BASE/'bin'/('sky-core.exe' if os.name=='nt' else 'sky-core')
def require_parent_feedback():
    result = subprocess.run([str(core()), '--supports-parent-feedback'], capture_output=True, text=True, timeout=10)
    if result.returncode or result.stdout.strip() != 'sky::parent-feedback::v1':
        raise ValueError('This Sky native package does not support parent feedback')
def verify():
    manifest=read(BASE/'MANIFEST.json')
    for name,sha in manifest['files'].items():
        p=BASE/name
        if Path(name).is_absolute() or '..' in Path(name).parts or not p.resolve().is_relative_to(BASE) or p.is_symlink() or not p.is_file() or p.stat().st_nlink!=1 or digest(p)!=sha:raise ValueError('Package integrity failed: '+name)
    return manifest
def docker(*args, windows_executable=None):
    if sys.platform=='darwin':
        from macos_engine import invoke
        return invoke(args)
    from engine_install import local_env
    if sys.platform=='win32':
        from oci_windows import DAEMON, discover_docker
        executable = windows_executable if windows_executable is not None else discover_docker()
    else:
        from oci_linux import DAEMON, DOCKER
        executable = DOCKER
        if not Path(executable).is_file():
            raise ValueError('Local Docker Engine is required. Run the Sky installer to prepare it.')
    timeout = 600 if args and args[0] == 'pull' else 90
    return subprocess.run([str(executable),'--host='+DAEMON,*args], env=local_env(),
                          capture_output=True,text=True,timeout=timeout)
def model_config(a):
    effort=getattr(a,'reasoning_effort','high')
    if effort not in REASONING_EFFORTS:raise ValueError('Invalid reasoning effort')
    return {'base_url':a.base_url,'model':a.model,'api_key_env':a.key_env,'max_output_tokens':12000,'reasoning_effort':effort,
            'economy':{'selective_inputs':True,'prefill_sources':False,'prefill_references':False}}


def pull_toolchain(image, docker_options):
    from platform import machine

    target = 'linux/arm64' if sys.platform == 'darwin' and machine().lower() in ('arm64', 'aarch64') else 'linux/amd64'
    started = time.monotonic()
    if docker('pull', '--platform', target, image, **docker_options).returncode:
        raise ValueError('Pinned image pull failed. Check Docker and registry access, then rerun the installer.')
    inspected = docker('image', 'inspect', image, **docker_options)
    return inspected, round(time.monotonic() - started, 3)


def configure_chatgpt(args, config):
    from chatgpt_auth import Session, select_model

    started = time.monotonic()
    session = Session(BASE)
    session.ensure_root()
    if not session.read().get('refresh_token'):
        session.sign_in()
    config.update(model=select_model(session, args.model), provider='chatgpt')
    return round(time.monotonic() - started, 3)


def prepare_setup(args, config, chatgpt, docker_options):
    started = time.monotonic()
    inspected = docker('image', 'inspect', args.image, **docker_options)
    needs_pull = bool(inspected.returncode)
    if needs_pull and docker('info', **docker_options).returncode:
        raise ValueError('Container engine is unavailable. Start Docker or the existing Podman VM, then run setup again.')
    if needs_pull and not args.pull_image:
        raise ValueError('Pinned toolchain image is missing. Re-run setup with --pull-image to download it.')
    probe_seconds = round(time.monotonic() - started, 3)
    account_seconds = None
    pull_seconds = None
    if needs_pull:
        print('Downloading the pinned worker image in the background…', file=sys.stderr, flush=True)
        with ThreadPoolExecutor(max_workers=1) as pool:
            pulling = pool.submit(pull_toolchain, args.image, docker_options)
            if chatgpt:
                account_seconds = configure_chatgpt(args, config)
            if not pulling.done():
                print('Waiting for the pinned worker image…', file=sys.stderr, flush=True)
            inspected, pull_seconds = pulling.result()
    elif chatgpt:
        account_seconds = configure_chatgpt(args, config)
    if inspected.returncode:
        raise ValueError('The pinned worker image could not be inspected after download.')
    return json.loads(inspected.stdout)[0], {
        'engine_probe': probe_seconds, 'image_download': pull_seconds, 'account': account_seconds,
        'download_and_account_can_overlap': bool(needs_pull and chatgpt),
    }


def setup(a):
    verify()
    if (BASE/'config.json').exists():raise ValueError('Already configured; use a fresh installation to change the beta configuration.')
    if os.name=='nt':
        from install import require_windows_acl_volume
        require_windows_acl_volume(BASE)
    chatgpt = getattr(a, 'chatgpt', False)
    provider_name = getattr(a, 'provider', None)
    native_sandbox = getattr(a, 'native_sandbox', False)
    if native_sandbox and sys.platform != 'darwin':
        raise ValueError('--native-sandbox is supported on macOS only.')
    if chatgpt and provider_name:
        raise ValueError('Use either --chatgpt or --provider, not both.')
    from custom_provider import PRESETS, validate_upstream_url
    if provider_name in PRESETS:
        preset = PRESETS[provider_name]
        if not a.model:
            a.model = preset['default_model']
        if a.base_url == 'http://127.0.0.1:20128/v1':
            a.base_url = preset['base_url']
        if a.key_env == 'SKY_API_KEY':
            a.key_env = preset['default_key_env']
    if not chatgpt and not a.model:
        raise ValueError('Use setup --chatgpt, --provider opencode-go, or specify a model with --model.')
    config=model_config(a)
    is_remote_https = a.base_url.startswith('https://')
    if provider_name or is_remote_https:
        upstream = validate_upstream_url(a.base_url)
        config['provider'] = provider_name or 'custom'
        config['upstream_url'] = upstream
        config['base_url'] = 'http://127.0.0.1:20128/v1'
    elif not re.fullmatch(r'http://127\.0\.0\.1:[1-9][0-9]{0,4}/v1',a.base_url) or not 1<=int(a.base_url.split(':')[-1].split('/')[0])<=65535:
        raise ValueError('Use a local OpenAI-compatible HTTP gateway (http://127.0.0.1:PORT/v1) or a custom https:// provider URL')
    if not re.fullmatch(r'[A-Z][A-Z0-9_]{0,63}',a.key_env):raise ValueError('Invalid API-key environment variable name')
    if native_sandbox:
        account_seconds = configure_chatgpt(a, config) if chatgpt else None
        config['sandbox'] = 'native_macos'
        timing = {'engine_probe': 0.0, 'image_download': None, 'account': account_seconds,
                  'download_and_account_can_overlap': False}
        image = None
        docker_options = {}
    else:
        if not re.fullmatch(r'(?:sha256:[0-9a-f]{64}|[a-z0-9./:_-]+@sha256:[0-9a-f]{64})',a.image):raise ValueError('--image requires an exact image digest; mutable tags are forbidden')
        docker_options={}
        if sys.platform=='win32':
            from oci_windows import DOCKER_PATH_FILE, discover_docker
            docker_options['windows_executable']=discover_docker()
        image,timing=prepare_setup(a,config,chatgpt,docker_options)
        from platform import machine
        architecture='arm64' if sys.platform=='darwin' and machine().lower() in ('arm64','aarch64') else 'amd64'
        if image['Architecture']!=architecture or image['Os']!='linux' or image['Config'].get('Volumes'):raise ValueError('Expected volume-free linux/'+architecture+' toolchain image')
    lock=exclusive_lock(BASE/'.setup-guard')
    runs=BASE/'runs'
    created_runs=False
    written=[]
    try:
        if (BASE/'config.json').exists():raise ValueError('Already configured; use a fresh installation to change the beta configuration.')
        from general_project import canonical
        canonical(runs, existing=False)
        try:
            mkdir_private(runs)
            created_runs=True
        except FileExistsError:
            if not runs.is_dir() or any(runs.iterdir()):
                raise ValueError('Existing runs directory is not empty; preserve it and use a fresh installation')
        items=[]
        if native_sandbox:
            profile={'mode':'native_macos','sandbox':'sandbox-exec','image_id':'native-macos-sandbox'}
        else:
            if sys.platform=='darwin':
                from image_profile_macos import make_profile
                from macos_engine import CONFIG, discover, load_engine
                items.append((BASE/'runtime/engine.json', load_engine() if CONFIG.exists() else discover()))
            else:
                from image_profile import make_profile
            profile=make_profile(image,runs)
        items.extend([(BASE/'runtime/profile.json',profile),
                      (BASE/'runtime/python.path',str(Path(sys.executable).resolve())+'\n')])
        if docker_options:
            items.append((BASE/'runtime'/DOCKER_PATH_FILE,str(docker_options['windows_executable'])+'\n'))
        for target, value in items:
            canonical(target, existing=False)
            if target.exists():
                # Older launchers could leave a prefix of these outputs without config.json.
                data=target.read_text(encoding='utf-8') if target.is_file() and target.stat().st_nlink==1 else None
                actual=json.loads(data) if isinstance(value,dict) and data is not None else data
                if actual!=value:
                    raise ValueError('Partial setup data differs from this setup: '+str(target))
                continue
            if isinstance(value,dict):save(target,value)
            else:write_new(target,value.encode('utf-8'))
            written.append(target)
        save(BASE/'config.json',config)
    except BaseException:
        for target in reversed(written):
            target.unlink()
        if created_runs and not any(runs.iterdir()):
            runs.rmdir()
        raise
    finally:
        lock.close()
    print(json.dumps({'ok':True,'version':VERSION,'configured':True,'image':profile['image_id'],
                      'credentials_saved':chatgpt,'setup_timing':timing,'model_route':'not_checked'}))

def check_model_route(config_path=None, env_override=None):
    try:
        env = os.environ.copy()
        if env_override:
            env.update(env_override)
        proc = subprocess.run([str(core()), '--check-model-route', str(config_path or (BASE/'config.json'))],
                              capture_output=True, encoding='utf-8', timeout=55, env=env)
        result = json.loads(proc.stdout)
        if proc.returncode == 0 and result.get('ok') is True:
            return 'ok', None
        code = result.get('code')
        if proc.returncode == 1 and isinstance(code, str) and re.fullmatch(r'[A-Z_]{1,64}', code):
            return 'failed', code
    except subprocess.TimeoutExpired:
        return 'failed', 'DEADLINE_EXCEEDED'
    except (AttributeError, OSError, ValueError):
        pass
    return 'failed', 'MODEL_PROBE_FAILED'

def doctor(a):
    verify()
    try:
        config = read(BASE/'config.json')
    except FileNotFoundError as error:
        raise ValueError('Sky setup is incomplete. Re-run the same installer or finish sky setup before sky doctor.') from error
    probe_model = getattr(a, 'check_model', False)
    chatgpt = config.get('provider') == 'chatgpt'
    native_sandbox = config.get('sandbox') == 'native_macos'
    if probe_model and chatgpt:
        raise ValueError('doctor --check-model checks a configured local gateway. Use the Sky sample task to check ChatGPT sign-in.')
    run=BASE/'runs'/('doctor-'+uuid.uuid4().hex);run.mkdir(mode=0o700);project=run/'project';project.mkdir()
    (project/'probe.py').write_text("print('SKY_OCI_OK')\n")
    if native_sandbox:
        probe = subprocess.run(['/usr/bin/sandbox-exec', '-p', '(version 1)(deny default)(allow process-exec*)(allow file-read*)', '/bin/echo', 'SKY_NATIVE_OK'],
                               capture_output=True, text=True, timeout=15)
        if probe.returncode != 0 or 'SKY_NATIVE_OK' not in probe.stdout:
            raise ValueError('Native macOS sandbox-exec self-test failed: ' + probe.stderr.strip())
    else:
        from oci_environment import OCIEnvironment
        env=None
        try:
            env=OCIEnvironment(project,run/'oci',profile=BASE/'runtime/profile.json',readonly=True,root_seconds=60)
            result=env.execute_argv(['python3','-I','-B','-c',"print('SKY_OCI_OK')"],timeout=30)
            if result['returncode']!=0 or 'SKY_OCI_OK' not in result['output'] or not env.scope_valid:raise ValueError('OCI self-test failed')
        except RuntimeError as error:
            if sys.platform == 'darwin' and 'no_network_interface' in str(error):
                raise ValueError('The engine failed the networkless worker check. On macOS, '
                                 'try a compatible rootless Podman machine with a fresh Sky prefix. '
                                 f'Engine details: {error}') from error
            raise
        finally:
            if env:env.close()
    free=shutil.disk_usage(BASE).free
    available = bool(os.environ.get(config['api_key_env']))
    if chatgpt:
        from chatgpt_auth import Session
        available = bool(Session(BASE).read().get('refresh_token'))
    out={'ok':True,'version':VERSION,'native_core':subprocess.check_output([str(core()),'--version'],encoding='utf-8').strip(),
         'oci':'native macOS sandbox-exec (networkless)' if native_sandbox else 'networkless Linux container',
         'model':config['model'],'key_available':available,
         'model_route':'not_checked','model_probe_attempts':0,'container_cleanup_verified':True,
         'run_disk_ready':free>=MIN_RUN_DISK_BYTES,'run_disk_free_bytes':free,'run_disk_min_bytes':MIN_RUN_DISK_BYTES}
    if probe_model:
        upstream_url = config.get('upstream_url')
        if upstream_url:
            api_key = os.environ.get(config['api_key_env'])
            if not api_key:
                out['model_route'], code = 'failed', 'MISSING_CREDENTIAL'
            else:
                from custom_provider import Bridge as CustomBridge
                probe_cfg = dict(config)
                probe_cfg.pop('provider', None)
                probe_cfg.pop('upstream_url', None)
                probe_cfg.pop('sandbox', None)
                bridge = CustomBridge(upstream_url, api_key, probe_cfg['model'], log_path=run/'stderr.log')
                with bridge.listen() as endpoint:
                    probe_cfg['base_url'] = endpoint
                    probe_cfg['api_key_env'] = 'SKY_EPHEMERAL_KEY'
                    save(run/'probe-config.json', probe_cfg)
                    out['model_route'], code = check_model_route(run/'probe-config.json', {'SKY_EPHEMERAL_KEY': bridge.token})
                if code and bridge.failure:
                    out['model_detail'] = bridge.failure
        else:
            out['model_route'], code = check_model_route()
        out['model_probe_attempts'] = 1
        if code:
            out.update(ok=False, model_error=code)
            if code == 'MODEL_PROVIDER_UNAVAILABLE':
                out['model_hint'] = ('Check the local gateway upstream. For OmniRoute codex-app-server, verify '
                                     'the app-server WebSocket URL, matching token-file reference and working directory.')
    else:
        out['model_calls'] = 0
    save(run/'RESULT.json',out);print(json.dumps(out))
    return 0 if out['ok'] else 1
def project_file_names(project):
    from general_project import canonical, excluded

    for root, dirs, names in os.walk(project, topdown=True, followlinks=False):
        dirs[:] = sorted(name for name in dirs if not excluded(name))
        for name in dirs:
            canonical(Path(root) / name)
        for name in sorted(names):
            if not excluded(name):
                yield (Path(root) / name).relative_to(project).as_posix()


def scoped_inputs(args, extra=()):
    reads = getattr(args, 'read', ())
    manifest = getattr(args, 'scoped_input_manifest', None)
    if not getattr(args, 'scoped', False):
        if reads or manifest:
            raise ValueError('--read requires --scoped')
        return None
    if manifest:
        reads = read(manifest)
        if not isinstance(reads, list) or not all(isinstance(name, str) for name in reads):
            raise ValueError('Invalid scoped input manifest')
    return sorted(set(reads) | set(args.write) | set(extra))


def selected(project, input_names=None):
    from general_project import MAX_FILE, MAX_FILES, MAX_TOTAL, canonical, excluded, relative

    canonical(project)
    files = {}
    sizes = {}
    folded = set()
    total = 0
    for name in project_file_names(project) if input_names is None else input_names:
        relative_name = relative(name)
        if input_names is not None:
            if any(excluded(part) for part in name.split('/')):
                raise ValueError('Scoped input is excluded by project policy: ' + name)
            if not (project / name).exists():
                raise ValueError('Scoped input file is missing: ' + name)
        path = canonical(project / name)
        metadata = path.lstat()
        if not stat.S_ISREG(metadata.st_mode) or metadata.st_nlink != 1:
            raise ValueError('Only ordinary single-link project files are supported')
        folded_name = relative_name.casefold()
        if folded_name in folded:
            raise ValueError('Case-colliding project paths')
        size = metadata.st_size
        if size > MAX_FILE:
            raise ValueError(
                f'Repository snapshot per-file limit exceeded: {json.dumps(relative_name)} is '
                f'{size:,} bytes (limit: {MAX_FILE:,} bytes).'
            )
        count = len(files) + 1
        if count > MAX_FILES:
            raise ValueError(
                f'Repository snapshot file-count limit exceeded: at least {count:,} selected files '
                f'(limit: {MAX_FILES:,}).'
            )
        total += size
        sizes[relative_name] = size
        if total > MAX_TOTAL:
            largest = sorted(sizes.items(), key=lambda item: (-item[1], item[0]))[:3]
            details = ', '.join(f'{json.dumps(name)} ({size:,} bytes)' for name, size in largest)
            raise ValueError(
                f'Repository snapshot total-size limit exceeded: at least {total:,} bytes '
                f'(limit: {MAX_TOTAL:,} bytes). Largest files counted so far: {details}.'
            )
        files[relative_name] = path
        folded.add(folded_name)
    if not files:
        raise ValueError('No selected project files')
    return files

def verified(response,check_ids=None):
    check_ids=set(check_ids or ['acceptance'])
    turns=response.get('turns') or []
    if response.get('error') or not turns:return False
    last=turns[-1];calls=last.get('tool_calls') or [];results=last.get('tool_results') or []
    return (last.get('error') is None and bool(calls) and len(calls)==len(results)
            and all(r.get('ok') is True for r in results)
            and calls[-1].get('name')=='code_verify'
            and calls[-1].get('arguments',{}).get('complete') is True
            and results[-1].get('id')==calls[-1].get('id')
            and {r.get('id') for r in results[-1].get('checks',[])}==check_ids
            and all(r.get('passed') is True for r in results[-1]['checks']))

def task_file_goal(name, project, baseline, writable):
    from general_project import canonical, relative
    name = relative(name)
    if name not in baseline or name in writable:
        raise ValueError('--task-file must name a selected read-only project file')
    path = canonical(project / name)
    with path.open('rb') as file:
        data = file.read(16001)
    if not 1 <= len(data) <= 16000 or b'\x00' in data or not data.decode('utf-8').strip():
        raise ValueError('--task-file must contain 1–16000 bytes of UTF-8 task text')
    if hashlib.sha256(data).hexdigest() != baseline[name]:
        raise ValueError('Task file changed during snapshot')
    return (
        f'Read {json.dumps(name, ensure_ascii=False)} for the full task specification before editing. '
        'Implement all requirements within the sealed writable scope. ' + VERIFY_CANDIDATE
    )

VERIFY_CANDIDATE = (
    'When the full candidate is ready, call code_verify with complete=true. '
    'It runs all declared checks. If a check fails, use its diagnostic to repair '
    'the candidate in this session and verify again.'
)


def contract_documents(files, writable, commands, timeout, requirement, goal, *, native=False):
    from check_runner import wrapper

    budget = {'model_calls': 32, 'tool_calls': 96, 'seconds': 600, 'context_chars': 192000}
    checks = [{'id': 'acceptance' if len(commands) == 1 else 'check' + str(i + 1),
               'argv': command if native else wrapper(command), 'cwd': '.', 'timeout': timeout} for i, command in enumerate(commands)]
    check_ids = [check['id'] for check in checks]
    command_ids = ['run_' + check for check in check_ids]
    draft = {'schema_version': 2, 'task_id': 'beta-project', 'goal': goal, 'inputs': sorted(files),
             'scope': {'write': writable}, 'commands': command_ids, 'checks': check_ids,
             'context': {'summary': 'Read selected project files; do not preload source.'},
             'budgets': budget, 'requirements': [{'text': requirement, 'source': 'user', 'checks': check_ids}]}
    operator = {'read': sorted(files), 'write': writable, 'checks': checks,
                'commands': [check | {'id': name} for check, name in zip(checks, command_ids)], 'budgets': budget}
    return draft, operator


def validate_scoped_contract(project, files, writable, commands, timeout, task):
    draft, operator = contract_documents(files, writable, commands, timeout, task, task)
    with tempfile.TemporaryDirectory(prefix='preflight-', dir=BASE/'runs') as directory:
        folder = Path(directory)
        save(folder/'draft.json', draft)
        save(folder/'operator.json', operator)
        try:
            result = subprocess.run([str(core()), 'contract', 'draft-validate', '--project', str(project),
                                     '--contract', str(folder/'draft.json'), '--operator', str(folder/'operator.json')],
                                    capture_output=True, encoding='utf-8', timeout=30)
        except subprocess.TimeoutExpired as error:
            raise ValueError('Scoped contract preflight did not finish in 30 seconds') from error
    if result.returncode != 0:
        try:
            report = json.loads(result.stdout)
        except ValueError:
            report = {}
        detail = report.get('message') or report.get('error') or f'core exited with status {result.returncode}'
        raise ValueError(f'Scoped contract rejected during preflight: {detail}')


def snapshot_file(source, target):
    shutil.copyfile(source,target)
    if os.name!='nt':
        target.chmod(0o644 | (source.stat().st_mode & 0o111))



def candidate_receipt(run_dir, expected_sha=None):
    from general_project import MAX_FILE, MAX_TOTAL, canonical

    receipt_path = canonical(run_dir / 'state/VERIFIED-CANDIDATE.json')
    if not receipt_path.is_file() or receipt_path.stat().st_nlink != 1 or receipt_path.stat().st_size > 1024**2:
        raise ValueError('Invalid candidate receipt')
    data = receipt_path.read_bytes()
    sha = hashlib.sha256(data).hexdigest()
    if expected_sha is not None and sha != expected_sha:
        raise ValueError('Candidate receipt changed')
    receipt = json.loads(data)
    files = dict(receipt['files'])
    directories = set(receipt['directories'])
    workspace = canonical(run_dir / 'state/prepared/workspace')
    if not workspace.is_dir():
        raise ValueError('Candidate workspace missing')
    total = 0
    todo = [workspace]
    while todo:
        for item in todo.pop().iterdir():
            name = item.relative_to(workspace).as_posix()
            canonical(item)
            info = item.lstat()
            if stat.S_ISDIR(info.st_mode) and name in directories:
                directories.remove(name)
                todo.append(item)
                continue
            total += info.st_size
            if (name not in files or not stat.S_ISREG(info.st_mode) or info.st_nlink != 1
                    or info.st_size > MAX_FILE or total > MAX_TOTAL or digest(item) != files.pop(name)):
                raise ValueError('Candidate differs from verified revision: ' + name)
    if files or directories:
        raise ValueError('Candidate files or directories are missing')
    return sha, receipt


def worker_environment(key_env, research=False):
    platform_vars = {'PATH', 'HOME', 'USER', 'LOGNAME', 'USERPROFILE', 'USERNAME', 'SYSTEMROOT',
                     'SYSTEMDRIVE', 'WINDIR', 'COMSPEC', 'PATHEXT', 'TEMP', 'TMP', 'TMPDIR',
                     'APPDATA', 'LOCALAPPDATA', 'PROGRAMDATA', 'PROGRAMFILES', 'XDG_RUNTIME_DIR',
                     'LANG', 'LC_ALL', 'TZ', 'SKY_STATUS_FILE', 'SKY_EVENT_LOG'}
    return {key: value for key, value in os.environ.items()
            if key == key_env or key.upper() in platform_vars or (research and key.startswith('SKY_STUDY_'))}


def worker_usage(response, stderr):
    attempts = 0
    with stderr.open('rb') as stream:
        for line in stream:
            if b'"reasoning_route"' in line:
                try:
                    attempts += json.loads(line).get('event') == 'reasoning_route'
                except (ValueError, AttributeError):
                    pass
    wanted = ('input_tokens', 'output_tokens', 'cached_input_tokens')
    known = {name: 0 for name in wanted}
    counts = {name: 0 for name in wanted}
    turns = response.get('turns') or []
    for turn in turns:
        usage = turn.get('usage')
        if not isinstance(usage, dict):
            continue
        details = usage.get('prompt_tokens_details') or usage.get('input_tokens_details')
        cached = details.get('cached_tokens') if isinstance(details, dict) else None
        values = (usage.get('prompt_tokens', usage.get('input_tokens')),
                  usage.get('completion_tokens', usage.get('output_tokens')), cached)
        for name, value in zip(wanted, values):
            if type(value) is int and value >= 0:
                known[name] += value
                counts[name] += 1
    attempts = max(attempts, len(turns))
    complete = bool(attempts) and all(counts[name] == attempts for name in wanted[:2])
    return {'state': 'complete' if complete else 'partial' if any(counts.values()) else 'unknown',
            'observed_attempts': attempts, 'input_tokens': known['input_tokens'] if complete else None,
            'output_tokens': known['output_tokens'] if complete else None,
            'cached_input_tokens': known['cached_input_tokens']
            if attempts and counts['cached_input_tokens'] == attempts else None,
            'known_tokens': {name: known[name] for name in wanted if counts[name]},
            'usage_counts': counts}

def apply_candidate(project, candidate, run_dir, baseline, modes, writable, creates, verified_files, *, input_names=None):
    from general_project import canonical
    originals=run_dir/'originals'
    originals.mkdir()
    entries=[]
    temporaries=[]
    written=[]
    conflicts=[]
    try:
        for name in writable:
            target=canonical(project/name, existing=name not in creates)
            candidate_bytes=(candidate/name).read_bytes()
            if hashlib.sha256(candidate_bytes).hexdigest() != verified_files.get(name):
                raise ValueError('Candidate changed before application: ' + name)
            before=None
            mode=modes.get(name,0o644)
            if mode & 0o7000:
                raise ValueError('Special mode on apply destination: '+name)
            if name not in creates:
                data=target.read_bytes()
                if hashlib.sha256(data).hexdigest()!=baseline[name]:
                    raise ValueError('Source project changed during apply preparation: '+name)
                backup=originals/name
                backup.parent.mkdir(parents=True,exist_ok=True)
                write_new(backup,data)
                before=stage(target,data,mode)
                temporaries.append(before)
            if before is not None and hashlib.sha256(candidate_bytes).hexdigest()==baseline[name]:
                continue
            after=stage(target,candidate_bytes,mode)
            temporaries.append(after)
            entries.append((name,target,before,after,digest(after)))
        save(run_dir/'APPLY-PLAN.json',{'source':str(project),'created':sorted(creates),'paths':{
            name:{'before_sha256':baseline.get(name),'before_mode':modes.get(name),
                  'candidate_sha256':sha} for name,_,_,_,sha in entries}})
        current=selected(project, input_names)
        if set(current)!=baseline.keys() or any(
            digest(p)!=baseline[n] or stat.S_IMODE(p.stat().st_mode)!=modes[n]
            for n,p in current.items()
        ):
            raise ValueError('Source project changed during run; refusing apply')
        for entry in entries:
            name,target,before,after,sha=entry
            canonical(target,existing=before is not None)
            if before is None:
                publish_new(after,target)
            else:
                if (not target.is_file() or target.stat().st_nlink!=1 or digest(target)!=baseline[name]
                        or stat.S_IMODE(target.stat().st_mode)!=modes[name]):
                    raise ValueError('Source project changed during apply: '+name)
                os.replace(after,target)
            written.append(entry)
            after.unlink(missing_ok=True)
        save(run_dir/'APPLY-STATUS.json', {'status':'applied','written':[entry[0] for entry in written]})
    except (Exception,KeyboardInterrupt) as failure:
        for name,target,before,after,sha in reversed(written):
            try:
                canonical(target)
                mode=modes.get(name,0o644)
                if (not target.is_file() or target.stat().st_nlink!=1 or digest(target)!=sha or
                        (os.name!='nt' and stat.S_IMODE(target.stat().st_mode)!=mode)):
                    raise ValueError('Destination changed after publication')
                if before is None:
                    target.unlink()
                else:
                    os.replace(before,target)
            except (ValueError,OSError):
                conflicts.append(name)
        save(run_dir/'APPLY-STATUS.json',{'status':'rollback_incomplete' if conflicts else 'rolled_back',
                                          'written':[entry[0] for entry in written],'conflicts':conflicts})
        if conflicts:
            raise ValueError('Apply rollback incomplete; inspect APPLY-STATUS.json and originals: '+str(run_dir)) from failure
        raise ValueError('Apply failed; source changes rolled back: '+str(failure)) from failure
    finally:
        for temporary in temporaries:
            temporary.unlink(missing_ok=True)

def run(a):
    manifest=verify();config=read(BASE/'config.json');project=Path(a.project).resolve(strict=True)
    if project==BASE or project.is_relative_to(BASE) or BASE.is_relative_to(project):raise ValueError('Project and installation must be disjoint')
    require_run_space(BASE)
    from agent import validate_scope, validate_task
    task_file=getattr(a,'task_file',None)
    pinned=json.loads(getattr(a, 'pinned_check_inputs', '{}'))
    if not isinstance(pinned,dict):
        raise ValueError('Invalid pinned acceptance inputs')
    input_names=scoped_inputs(a, [*pinned, *([task_file] if task_file else [])])
    files=selected(project, input_names)
    writes,create_paths,commands=validate_scope(project,files,a.write,a.create,a.check,scoped=input_names is not None)
    writable=sorted(writes+create_paths)
    creates=set(create_paths)
    baseline={n:digest(p) for n,p in files.items()}
    if any(name in writable or baseline.get(name)!=expected for name,expected in pinned.items()):
        raise ValueError('Pinned acceptance inputs changed before snapshot')
    modes={n:stat.S_IMODE(p.stat().st_mode) for n,p in files.items()} if a.apply else {}
    if task_file is not None:
        goal=task_file_goal(task_file,project,baseline,writable)
        requirement=goal
    else:
        requirement=validate_task(a.task)
        goal = a.task + '\nRead selected files yourself. Only edit within the sealed writable scope. ' + VERIFY_CANDIDATE
    native_sandbox = config.pop('sandbox', None) == 'native_macos'
    draft, operator = contract_documents(files, writable, commands, a.check_timeout, requirement, goal, native=native_sandbox)
    check_ids = draft['checks']
    run=BASE/'runs'/('run-'+uuid.uuid4().hex);run.mkdir(mode=0o700);public=run/'project';public.mkdir()
    for n,p in files.items():
        d=public/n;d.parent.mkdir(parents=True,exist_ok=True);snapshot_file(p,d)
        if digest(d)!=baseline[n]:
            raise ValueError('Source file changed during snapshot: '+n)
    if task_file is not None:
        if digest(public/task_file)!=baseline[task_file]:
            raise ValueError('Task file changed during snapshot')
        save(run/'TASK-INPUT.json',{'path':task_file,'sha256':baseline[task_file]})
    save(run/'SELECTION.json',{'source':str(project),'selected_files':baseline,'snapshot_scope':'explicit' if input_names is not None else 'project','checks':commands,'dependency_source':'native macOS sandbox-exec' if native_sandbox else 'operator-pinned image; offline at runtime','build_workspace':'native scratch tmpdir' if native_sandbox else 'disposable /scratch/check-project','preload_sources':False})
    save(run/'draft.json',draft);save(run/'operator.json',operator)
    seal=subprocess.run([str(core()),'contract','seal','--project',str(public),'--contract',str(run/'draft.json'),'--operator',str(run/'operator.json')],capture_output=True,encoding='utf-8',timeout=30)
    (run/'seal.stdout').write_text(seal.stdout,encoding='utf-8');(run/'seal.stderr').write_text(seal.stderr,encoding='utf-8')
    try:
        value=json.loads(seal.stdout)
    except ValueError:
        value={}
    if seal.returncode or not value.get('ok'):
        reason=value.get('message') or value.get('error') or value.get('code')
        detail=': '+reason if isinstance(reason,str) else ''
        raise ValueError('Contract seal failed'+detail+'; see '+str(run/'seal.stdout'))
    save(run/'task.contract',value['contract'])
    request={'messages':[{'role':'user','content':goal}],'limits':{'max_turns':32,'max_tool_calls':96,'max_context_bytes':192000},'timeout_ms':600000,'cancelled':False}
    if getattr(a,'parent_feedback_control',None):
        require_parent_feedback()
        control=Path(a.parent_feedback_control).resolve(strict=True)
        if not control.is_relative_to(BASE/'runs') or control.is_symlink() or not control.is_dir():raise ValueError('Invalid parent feedback control directory')
        request['parent_feedback']=True
        save(control/'PARENT-CHANNEL.json',{'state':str(run/'state'),'run':str(run),'schema':1})
    save(run/'request.json',request)
    bridge = provider = None
    provider_kind = config.pop('provider', None)
    upstream_url = config.pop('upstream_url', None)
    chatgpt = provider_kind == 'chatgpt'
    custom_remote = bool(upstream_url)
    ephemeral = {'SKY_NATIVE_SANDBOX': '1', 'SKY_NATIVE_PYTHON': str(Path(sys.executable).resolve())} if native_sandbox else {}
    if (chatgpt or custom_remote) and a.stdio:
        raise ValueError('This provider installation uses its own local model transport.')
    if native_sandbox:
        latest_link = BASE / 'runs' / 'latest.log'
        try:
            tmp_link = BASE / 'runs' / ('.latest-' + uuid.uuid4().hex)
            tmp_link.symlink_to(run / 'stderr.log')
            os.replace(tmp_link, latest_link)
        except OSError:
            pass
    with ExitStack() as cleanup:
        if a.stdio:
            from stdio_bridge import Bridge
            bridge = Bridge({'model':config['model']},sys.stdin.buffer,sys.stdout.buffer,run/'relay').start()
            cleanup.callback(bridge.close)
            config['base_url'] = bridge.endpoint.removesuffix('/chat/completions')
            config['api_key_env'] = 'SKY_EPHEMERAL_KEY'
            ephemeral[config['api_key_env']] = bridge.token
        elif chatgpt:
            from chatgpt_auth import Session
            from chatgpt_provider import Bridge
            provider = Bridge(Session(BASE), config['model'], log_path=run/'stderr.log')
            config['base_url'] = cleanup.enter_context(provider.listen())
            config['api_key_env'] = 'SKY_EPHEMERAL_KEY'
            ephemeral[config['api_key_env']] = provider.token
        elif custom_remote:
            api_key = os.environ.get(config['api_key_env'])
            if not api_key:
                raise ValueError('Missing '+config['api_key_env']+' in environment; provider credentials are never saved by Sky')
            from custom_provider import Bridge as CustomBridge
            provider = CustomBridge(upstream_url, api_key, config['model'], log_path=run/'stderr.log')
            config['base_url'] = cleanup.enter_context(provider.listen())
            config['api_key_env'] = 'SKY_EPHEMERAL_KEY'
            ephemeral[config['api_key_env']] = provider.token
        elif not os.environ.get(config['api_key_env']):
            raise ValueError('Missing '+config['api_key_env']+' in environment; gateway credentials are never saved by Sky')
        save(run/'config.json',config)
        cmd=[str(core()),'model','--contract',str(run/'task.contract'),'--project',str(public),'--operator',str(run/'operator.json'),'--state',str(run/'state'),'--config',str(run/'config.json'),'--request',str(run/'request.json')]
        started=time.monotonic();proc=None
        with (run/'stdout.json').open('xb') as out,(run/'stderr.log').open('ab') as err:
            if getattr(a, 'cancel_file', None) and Path(a.cancel_file).exists():
                raise ValueError('Run cancelled before launching the provider')
            proc=subprocess.Popen(cmd,stdout=out,stderr=err,env=worker_environment(
                config['api_key_env'], manifest.get('profile') == 'research') | ephemeral)
            try:
                while proc.poll() is None:
                    if getattr(a,'cancel_file',None) and Path(a.cancel_file).exists():
                        raise KeyboardInterrupt
                    if time.monotonic()-started>630:raise subprocess.TimeoutExpired(cmd,630)
                    time.sleep(0.05)
                rc=proc.returncode
            except (KeyboardInterrupt,subprocess.TimeoutExpired):
                until=time.monotonic()+25
                while proc.poll() is None and time.monotonic()<until:
                    cancel=run/'state/cancel'
                    if cancel.is_file() and not cancel.is_symlink() and cancel.stat().st_nlink==1:cancel.write_bytes(b'1')
                    time.sleep(0.05)
                if proc.poll() is None:proc.terminate();proc.wait(timeout=20)
                raise ValueError('Run cancelled/timed out; partial artifacts retained at '+str(run))
        try:
            response=read(run/'stdout.json')
        except (ValueError, OSError):
            response={'error': 'NATIVE_OUTPUT_UNAVAILABLE'}
        candidate=run/'state/prepared/workspace'
        ok=rc==0 and verified(response,check_ids)
        error=response.get('error')
        if not ok and provider is not None and provider.failure:
            error = provider.failure
        receipt_sha=None
        receipt=None
        if ok:
            try:
                receipt_sha, receipt = candidate_receipt(run)
                verification = response['turns'][-1]['tool_results'][-1]
                if receipt['revision'] != verification['revision'] or any(
                    check.get('revision') != receipt['revision'] for check in verification['checks']
                ):
                    raise ValueError('Candidate receipt does not match the acceptance revision')
                if set(selected(candidate))!=set(files)|creates:
                    raise ValueError('Candidate file set changed')
                if any(receipt['files'].get(n)!=sha for n,sha in baseline.items() if n not in writable):
                    raise ValueError('Candidate changed read-only inputs')
            except (ValueError,OSError,KeyError,TypeError) as failure:
                ok=False
                error='CANDIDATE_INVALIDATED: '+str(failure)
        elif error is None:
            error='INCOMPLETE_SUBMISSION: worker did not complete all acceptance checks'
        applied=False
        apply_error=None
        if ok and a.apply:
            try:
                apply_candidate(project,candidate,run,baseline,modes,writable,creates,receipt['files'],input_names=input_names)
                applied=True
            except (ValueError,OSError,KeyboardInterrupt) as failure:
                apply_error=str(failure)
        result={'ok':ok and apply_error is None,'version':VERSION,'submitted':ok,'applied':applied,
                'candidate':str(candidate) if ok else None,'artifacts':str(run),
                'seconds':time.monotonic()-started,'error':apply_error or error,'model':config['model'],
                'model_provider':'chatgpt_plan' if chatgpt else 'gateway',
                'source_changed_without_apply':False,'usage':worker_usage(response,run/'stderr.log')}
        if ok:
            changed=sum(receipt['files'].get(name)!=baseline.get(name) for name in writable)
            result.update(candidate_revision=receipt['revision'], candidate_receipt_sha256=receipt_sha,
                          changed_file_count=changed)
        if task_file is not None:
            result.update(status='DONE' if result['ok'] else 'FAILED', task_input_sha256=baseline[task_file])
        save(run/'RESULT.json',result)
        if bridge:bridge.emit({'type':'result','result':result})
        else:print(json.dumps(result))
        return 0 if result['ok'] else 1
def uninstall(a):
    if not a.yes:raise ValueError('Use uninstall --yes [--purge] after saving any run artifacts')
    if os.name=='nt' and Path(sys.executable).resolve().is_relative_to(BASE):
        raise ValueError('Run uninstall with the Python interpreter from the extracted Windows archive, '
                         'because Windows keeps the installed Python locked while it runs.')
    manifest=verify();install=read(BASE/'INSTALL.json')
    if install['prefix']!=str(BASE) or BASE==Path.home() or len(BASE.parts)<3:raise ValueError('Invalid installation ownership marker')
    allowed=set(manifest['files'])|{'MANIFEST.json','INSTALL.json','config.json','runtime/profile.json','runtime/python.path','runtime/engine.json','runtime/docker.path','.setup-guard','auth/chatgpt.json','auth/host-id','auth/session.lock'}
    unexpected=[p.relative_to(BASE).as_posix() for p in BASE.rglob('*') if p.is_file() and p.relative_to(BASE).as_posix() not in allowed and 'runs' not in p.relative_to(BASE).parts]
    if unexpected:raise ValueError('Unrecognized files prevent uninstall: '+repr(unexpected[:5]))
    runs=BASE/'runs'
    if runs.exists() and any(runs.iterdir()) and not a.purge:raise ValueError('Run artifacts exist. Archive them, then use uninstall --yes --purge.')
    if (BASE/'auth/chatgpt.json').exists():
        from chatgpt_auth import Session
        if not Session(BASE).sign_out():
            print('Remote session revocation not confirmed. Disconnect Sky in ChatGPT Settings.', file=sys.stderr)
    shutil.rmtree(BASE);print(json.dumps({'ok':True,'removed':str(BASE),'global_settings_changed':False}))
def main():
    p=argparse.ArgumentParser(description='Sky closed beta — bounded repository work. Installer includes Python and can set up a local container engine.');p.add_argument('--version',action='version',version=VERSION)
    sub=p.add_subparsers(dest='command',required=True)
    s=sub.add_parser('setup');s.add_argument('--base-url',default='http://127.0.0.1:20128/v1');s.add_argument('--model');s.add_argument('--chatgpt',action='store_true',help='Use your ChatGPT plan without an external model gateway');s.add_argument('--provider',choices=['custom','opencode-go'],help='Use a custom HTTPS OpenAI-compatible provider or built-in preset (e.g. opencode-go)');s.add_argument('--native-sandbox',action='store_true',help='macOS only: use native sandbox-exec instead of Docker/Podman');s.add_argument('--key-env',default='SKY_API_KEY');s.add_argument('--pull-image',action='store_true');s.add_argument('--image',default=IMAGE,help='Trusted toolchain image: exact sha256 ID or registry@sha256 digest')
    s.add_argument('--reasoning-effort',choices=REASONING_EFFORTS,default='high',help='Fixed model reasoning effort for this fresh installation; default: high. Must be supported by the selected provider/model.')
    d=sub.add_parser('doctor')
    d.add_argument('--check-model',action='store_true',
                   help='also send one bounded streaming completion to the configured local gateway (may use quota)')
    login = sub.add_parser('chatgpt-login', help='Open official browser sign-in for this installation')
    login.add_argument('--new-account', action='store_true', help='Register a different account after signing out')
    sub.add_parser('chatgpt-logout', help='Clear this installation’s ChatGPT session')
    r=sub.add_parser('run');r.add_argument('--project',required=True);r.add_argument('--write',action='append',default=[]);r.add_argument('--create',action='append',default=[]);r.add_argument('--check',action='append',required=True);r.add_argument('--check-timeout',type=int,choices=range(1,121),default=120,metavar='1..120');r.add_argument('--apply',action='store_true');r.add_argument('--stdio',action='store_true',help='Use framed SSH stdio relay; gateway key stays on the parent')
    task=r.add_mutually_exclusive_group(required=True)
    task.add_argument('--task',help='Short inline task')
    task.add_argument('--task-file',help='Selected read-only UTF-8 task file relative to --project (up to 16000 bytes)')
    r.add_argument('--cancel-file',help=argparse.SUPPRESS)
    r.add_argument('--scoped', action='store_true', help='Snapshot only declared input files')
    r.add_argument('--read', action='append', default=[], help='Additional exact input path (requires --scoped)')
    r.add_argument('--scoped-input-manifest', help=argparse.SUPPRESS)
    r.add_argument('--pinned-check-inputs',default='{}',help=argparse.SUPPRESS)
    r.add_argument('--parent-feedback-control',help=argparse.SUPPRESS)
    u=sub.add_parser('uninstall');u.add_argument('--yes',action='store_true');u.add_argument('--purge',action='store_true')
    import agent, benchmark, onboarding
    agent.parsers(sub)
    onboarding.parsers(sub)
    benchmark.parser(sub, REASONING_EFFORTS)
    a=p.parse_args()
    try:
        guided = {'onboard': onboarding.menu, 'connect': onboarding.connect,
                  'demo': onboarding.demo, 'benchmark': benchmark.benchmark}
        if a.command in guided:
            return guided[a.command](sys.modules[__name__], a)
        if a.command in ('chatgpt-login', 'chatgpt-logout'):
            verify()
            from chatgpt_auth import Session
            session = Session(BASE)
            if a.command == 'chatgpt-login':
                session.sign_in(change_account=a.new_account)
                print(json.dumps({'ok': True, 'models': session.models()}))
            else:
                print(json.dumps({'ok': True, 'remote_revocation_confirmed': session.sign_out()}))
            return 0
        if a.command in ('agent-init','agent-doctor','agent-remove','serve'):
            handler={'agent-init':agent.init,'agent-doctor':agent.doctor,'agent-remove':agent.remove,'serve':agent.serve}[a.command]
            value=handler(sys.modules[__name__],a)
            if value is not None:print(json.dumps(value,ensure_ascii=True))
            return 0
        return {'setup':setup,'doctor':doctor,'run':run,'uninstall':uninstall}[a.command](a) or 0
    except (ValueError,OSError,RuntimeError,subprocess.SubprocessError) as e:
        next_step = ('Resolve the reported failure and rerun the same installer or setup step.'
                     if a.command in ('setup', 'doctor')
                     else 'Run doctor; include run RESULT.json/stderr.log in a private bug report. Never attach keys.')
        print(json.dumps({'ok':False,'error':str(e),'next_step':next_step}),file=sys.stderr)
        return 2
if __name__=='__main__':sys.exit(main())
