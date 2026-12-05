#!/usr/bin/env python3
"""Sky closed beta: explicit project scope, native core, networkless repository checks.
SPDX-License-Identifier: MPL-2.0
"""
from __future__ import annotations
import argparse, hashlib, json, os, re, secrets, shlex, shutil, stat, subprocess, sys, tempfile, time, uuid
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack, contextmanager
from itertools import chain
from pathlib import Path

VERSION='0.1.0-beta.4.7'
MIN_RUN_DISK_BYTES=5*1024**3
WORKER_TIMEOUT_SECONDS = 630
WORKER_CANCEL_GRACE_SECONDS = 25
TERMINAL_FAILURE_STATUS = {
    'CANCELLED': 'CANCELLED',
    'DEADLINE_EXCEEDED': 'TIMEOUT',
    'CHECK_TIMEOUT': 'TIMEOUT',
}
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
def run_event(trace, event, **fields):
    row = {'schema': 1, 'ts_ms': time.time_ns() // 1_000_000, 'event': event, **fields}
    try:
        with trace.open('ab') as log:
            log.write((json.dumps(row, separators=(',', ':')) + '\n').encode('utf-8'))
    except OSError:
        pass

@contextmanager
def run_phase(trace, phase, **fields):
    start = time.monotonic_ns()
    run_event(trace, phase + '_start', **fields)
    ok = False
    try:
        yield
        ok = True
    finally:
        run_event(trace, phase + '_done', ok=ok, elapsed_ms=(time.monotonic_ns() - start) // 1_000_000)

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
def docker(*args, windows_executable=None, macos_selection=None):
    from engine_install import local_engine_command, local_env
    command = local_engine_command(windows_executable=windows_executable, macos_selection=macos_selection)
    timeout = 600 if args and args[0] == 'pull' else 90
    result = subprocess.run([*command, *args], env=local_env(), stdin=subprocess.DEVNULL,
                            capture_output=True, text=True, timeout=timeout)
    if sys.platform == 'darwin' and result.returncode == 0 and args[:2] == ('image', 'inspect'):
        images = json.loads(result.stdout)
        for image in images:
            if len(image.get('Id', '')) == 64:
                image['Id'] = 'sha256:' + image['Id']
        result.stdout = json.dumps(images)
    return result

def model_config(a):
    effort=getattr(a,'reasoning_effort','high')
    if effort not in REASONING_EFFORTS:raise ValueError('Invalid reasoning effort')
    config = {'base_url':a.base_url,'model':a.model,'api_key_env':a.key_env,'max_output_tokens':12000,'reasoning_effort':effort,
              'economy':{'selective_inputs':True,'prefill_sources':False,'prefill_references':False}}
    turn_seconds = getattr(a, 'model_turn_seconds', None)
    if getattr(a, 'chatgpt', False):
        from chatgpt_provider import DEFAULT_TURN_SECONDS, validate_turn_seconds
        turn_seconds = DEFAULT_TURN_SECONDS if turn_seconds is None else turn_seconds
        validate_turn_seconds(turn_seconds)
        config['model_turn_seconds'] = turn_seconds
    elif turn_seconds is not None:
        raise ValueError('--model-turn-seconds requires --chatgpt')
    return config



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


def probe_native_sandbox(root):
    workspace = root / 'workspace'
    mkdir_private(workspace)
    mkdir_private(root / 'scratch')
    write_new(workspace / 'input', b'sky')
    result = subprocess.run(
        [str(core()), '--check-macos-sandbox', str(root)],
        capture_output=True, encoding='utf-8', timeout=35,
        env=worker_environment('') | {'SKY_NATIVE_SANDBOX': '1'},
    )
    if result.returncode != 0 or result.stdout.strip() != 'sky::macos-seatbelt::v1':
        raise ValueError('Native macOS sandbox self-test failed: ' + result.stderr.strip())


def setup(a):
    verify()
    if (BASE/'config.json').exists():raise ValueError('Already configured; use a fresh installation to change the beta configuration.')
    if os.name=='nt':
        from install import require_windows_acl_volume
        require_windows_acl_volume(BASE)
    chatgpt = getattr(a, 'chatgpt', False)
    provider_name = getattr(a, 'provider', None)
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
    if not re.fullmatch(r'(?:sha256:[0-9a-f]{64}|[a-z0-9./:_-]+@sha256:[0-9a-f]{64})',a.image):raise ValueError('--image requires an exact image digest; mutable tags are forbidden')
    native = getattr(a, 'native_sandbox', False)
    docker_options = {}
    if native:
        if sys.platform != 'darwin':
            raise ValueError('--native-sandbox is available on macOS only')
        if a.pull_image or a.image != IMAGE:
            raise ValueError('--native-sandbox cannot be combined with container image settings')
        with tempfile.TemporaryDirectory(prefix='native-probe-', dir=BASE) as probe:
            probe_native_sandbox(Path(probe).resolve())
        if not (BASE/'python/bin/python3').is_file() and not os.access('/usr/bin/python3', os.X_OK):
            raise ValueError('Native Python checks require the bundled runtime or /usr/bin/python3')
        config['check_backend'] = 'macos-seatbelt'
        timing = {'engine_probe': 0, 'image_download': None,
                  'account': configure_chatgpt(a, config) if chatgpt else None,
                  'download_and_account_can_overlap': False}
    else:
        if sys.platform=='win32':
            from engine_install import local_engine_command
            from oci_windows import DOCKER_PATH_FILE
            docker_options['windows_executable'] = local_engine_command()[0]
        elif sys.platform == 'darwin':
            from engine_install import selected_macos_engine
            docker_options['macos_selection'] = selected_macos_engine()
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
        if native:
            profile = {'mode': 'macos-seatbelt', 'image_id': None}
        else:
            if sys.platform=='darwin':
                from image_profile_macos import make_profile
                items.append((BASE/'runtime/engine.json', docker_options['macos_selection']))
            else:
                from image_profile import make_profile
            profile=make_profile(image,runs)
        items.extend([(BASE/'runtime/profile.json',profile),
                      (BASE/'runtime/python.path',str(Path(sys.executable).resolve())+'\n')])
        if 'windows_executable' in docker_options:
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
                      'credentials_saved':chatgpt,'setup_timing':timing,'model_route':'not_checked',
                      'check_backend':config.get('check_backend', 'oci')}))

def check_model_route(config_path=None, env_override=None):
    try:
        env = os.environ.copy()
        if env_override:
            env.update(env_override)
        if config_path is None:
            config_path = BASE/'config.json'
            config = read(config_path)
            with ExitStack() as cleanup:
                if any(key in config for key in ('check_backend', 'provider', 'upstream_url')):
                    for key in ('check_backend', 'provider', 'upstream_url'):
                        config.pop(key, None)
                    directory = cleanup.enter_context(tempfile.TemporaryDirectory(dir=BASE/'runs'))
                    config_path = Path(directory)/'config.json'
                    save(config_path, config)
                proc = subprocess.run([str(core()), '--check-model-route', str(config_path)],
                                      capture_output=True, encoding='utf-8', timeout=55, env=env)
        else:
            proc = subprocess.run([str(core()), '--check-model-route', str(config_path)],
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
    native = config.get('check_backend') == 'macos-seatbelt'
    run=BASE/'runs'/('doctor-'+uuid.uuid4().hex)
    mkdir_private(run)
    if native:
        probe_native_sandbox(run)
    else:
        from oci_environment import OCIEnvironment
        project=run/'project';project.mkdir()
        (project/'probe.py').write_text("print('SKY_OCI_OK')\n")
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
    out={'ok':free>=MIN_RUN_DISK_BYTES,'version':VERSION,'native_core':subprocess.check_output([str(core()),'--version'],encoding='utf-8').strip(),
         'oci':None if native else 'networkless Linux container','model':config['model'],
         'key_available':bool(os.environ.get(config['api_key_env'])) if not chatgpt else False,
         'check_backend':'macos-seatbelt' if native else 'oci',
         'model_route':'not_checked','model_probe_attempts':0,'container_cleanup_verified':None if native else True,
         'run_disk_ready':free>=MIN_RUN_DISK_BYTES,'run_disk_free_bytes':free,'run_disk_min_bytes':MIN_RUN_DISK_BYTES}
    if not out['run_disk_ready']:
        out['disk_hint'] = f'Free up at least {MIN_RUN_DISK_BYTES / 1024**3:g} GiB on the drive containing Sky.'
    if chatgpt:
        from chatgpt_auth import Session

        out['model_calls'] = 0
        try:
            models = Session(BASE).models()
        except (ValueError, OSError, KeyError) as error:
            out.update(ok=False, model_route='failed', model_error='CHATGPT_CATALOG_UNAVAILABLE',
                       model_hint=str(error) + ' Check your network and run chatgpt-login if the session has expired.')
        else:
            out['key_available'] = True
            if config['model'] in models:
                out['model_route'] = 'catalog_verified'
            else:
                out.update(ok=False, model_route='failed', model_error='CHATGPT_MODEL_UNLISTED',
                           model_hint='The configured model is absent from your ChatGPT catalog. '
                                      'Use a fresh installer prefix with --model set to an available model.')
    elif probe_model:
        upstream_url = config.get('upstream_url')
        if upstream_url:
            api_key = os.environ.get(config['api_key_env'])
            if not api_key:
                out['model_route'], code = 'failed', 'MISSING_CREDENTIAL'
            else:
                from custom_provider import Bridge as CustomBridge
                probe_cfg = dict(config)
                for key in ('provider', 'upstream_url', 'check_backend', 'sandbox'):
                    probe_cfg.pop(key, None)
                bridge = CustomBridge(upstream_url, api_key, probe_cfg['model'], log_path=run/'stderr.log')
                with bridge.listen() as endpoint:
                    probe_cfg['base_url'] = endpoint
                    probe_cfg['api_key_env'] = 'SKY_EPHEMERAL_KEY'
                    save(run/'probe-config.json', probe_cfg)
                    out['model_route'], code = check_model_route(run/'probe-config.json', {'SKY_EPHEMERAL_KEY': bridge.token})
                if code and bridge.failure:
                    out['model_detail'] = str(bridge.failure)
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
    for key in ('disk_hint', 'model_hint'):
        if key in out:
            print(out[key], file=sys.stderr)
    if out['ok'] and chatgpt:
        print('Sky is ready. Isolation passed and the selected model is listed for this ChatGPT session. '
              'No task or model completion was run.', file=sys.stderr)
    return 0 if out['ok'] else 1


def work(a):
    from general_project import canonical

    requested = Path(a.workspace).expanduser().absolute() if a.workspace else Path.home() / 'Sky'
    project = canonical(requested.parent.resolve(strict=True) / requested.name, existing=False)
    if project == Path.home().resolve() or project.is_relative_to(BASE) or BASE.is_relative_to(project):
        raise ValueError('Choose a dedicated Sky workspace outside the installation directory')
    inputs = canonical(project / 'Inputs', existing=False)
    task = canonical(project / 'TASK.md', existing=False)
    if a.prepare:
        project.mkdir(mode=0o700, exist_ok=True)
        inputs.mkdir(mode=0o700, exist_ok=True)
        print(json.dumps({'workspace': str(project), 'inputs': str(inputs), 'task': str(task)}))
        return 0
    if not inputs.is_dir() or not task.is_file():
        raise ValueError(f'Save your task as UTF-8 in {task}. Run work --prepare to create the workspace.')
    report = 'Result-' + uuid.uuid4().hex[:12] + '.md'
    check = 'from pathlib import Path; text=Path(' + repr(report) + ').read_text(encoding="utf-8"); assert text.strip() and chr(0) not in text'
    args = argparse.Namespace(
        project=str(project), task=None, task_file='TASK.md',
        scoped=True, read=['Inputs/' + name for name in project_file_names(inputs)],
        write=[], create=[report], check=[shlex.join(['python3', '-I', '-B', '-c', check])],
        check_timeout=30, apply=True, stdio=False, workspace_report=report,
    )
    code = run(args)
    if code == 0:
        print(f'Report saved to {project / report}', file=sys.stderr)
    return code


MEDIA_SUFFIXES = frozenset({
    '.aac', '.avif', '.bmp', '.flac', '.gif', '.ico', '.jpeg', '.jpg', '.m4a', '.m4v',
    '.mkv', '.mov', '.mp3', '.mp4', '.ogg', '.ogv', '.png', '.tif', '.tiff', '.wav',
    '.webm', '.webp',
})


def project_file_names(project, *, exclude_media=False):
    from general_project import canonical, excluded

    for root, dirs, names in os.walk(project, topdown=True, followlinks=False):
        dirs[:] = sorted(name for name in dirs if not excluded(name))
        for name in dirs:
            canonical(Path(root) / name)
        for name in sorted(names):
            if not excluded(name) and not (exclude_media and Path(name).suffix.lower() in MEDIA_SUFFIXES):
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


def selected(project, input_names=None, *, exclude_media=False, include_build=()):
    from agent import under_build
    from general_project import MAX_FILE, MAX_FILES, MAX_TOTAL, canonical, excluded, relative

    if input_names is not None and exclude_media:
        raise ValueError('--exclude-media cannot be combined with --scoped')
    canonical(project)
    files = {}
    sizes = {}
    folded = set()
    total = 0
    build_names = set()
    for name in include_build:
        parts = relative(name).split('/')
        if (not under_build(name) or excluded(parts[-1])
                or any(excluded(part) and part.casefold() != 'build' for part in parts[:-1])):
            raise ValueError('--include-build-file requires an exact file under a build directory: ' + name)
        build_names.add(name)
    names = project_file_names(project, exclude_media=exclude_media) if input_names is None else input_names
    if build_names:
        names = chain((name for name in names if name not in build_names), sorted(build_names))
    for name in names:
        relative_name = relative(name)
        if input_names is not None or name in build_names:
            parts = name.split('/')
            if name not in build_names and (excluded(parts[-1]) or
                    any(excluded(part) and part.casefold() != 'build' for part in parts[:-1])):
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
                f'(limit: {MAX_FILES:,}). Select explicit inputs with --scoped and --read.'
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

def timed_out_checks(response, check_ids):
    latest = {}
    for turn in response.get('turns') or []:
        for call, result in zip(turn.get('tool_calls') or [], turn.get('tool_results') or []):
            if (call.get('name') != 'code_verify' or call.get('id') != result.get('id')
                    or result.get('ok') is not True):
                continue
            for check in result.get('checks', []):
                latest[check.get('id')] = check
    return [check_id for check_id in check_ids if check_id in latest
            and latest[check_id].get('passed') is False
            and (latest[check_id].get('command') or {}).get('timed_out') is True]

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


def validate_contract(project, files, writable, commands, timeout, task):
    config = read(BASE/'config.json')
    draft, operator = contract_documents(files, writable, commands, timeout, task, task,
                                         native=config.get('check_backend') == 'macos-seatbelt')
    with tempfile.TemporaryDirectory(prefix='preflight-', dir=BASE/'runs') as directory:
        folder = Path(directory)
        save(folder/'draft.json', draft)
        save(folder/'operator.json', operator)
        try:
            result = subprocess.run([str(core()), 'contract', 'draft-validate', '--project', str(project),
                                     '--contract', str(folder/'draft.json'), '--operator', str(folder/'operator.json')],
                                    capture_output=True, encoding='utf-8', timeout=30)
        except subprocess.TimeoutExpired as error:
            raise ValueError('Contract preflight did not finish in 30 seconds') from error
    if result.returncode != 0:
        try:
            report = json.loads(result.stdout)
        except ValueError:
            report = {}
        detail = report.get('message') or report.get('error') or f'core exited with status {result.returncode}'
        raise ValueError(f'Contract rejected during preflight: {detail}')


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
                     'LANG', 'LC_ALL', 'TZ'}
    return {key: value for key, value in os.environ.items()
            if key == key_env or key.upper() in platform_vars or (research and key.startswith('SKY_STUDY_'))}


def worker_observations(stderr, error):
    attempts = 0
    measured = total = peak = 0
    diagnostic = None
    with stderr.open('rb') as stream:
        for line in stream:
            if not line.startswith(b'{') or len(line) > 2048:
                continue
            try:
                event = json.loads(line)
            except ValueError:
                continue
            if not isinstance(event, dict):
                continue
            kind, stage = event.get('event'), event.get('stage')
            if kind == 'reasoning_route':
                attempts += 1
                size = event.get('request_bytes')
                if type(size) is int and 0 < size <= 256_000:
                    measured += 1
                    total += size
                    peak = max(peak, size)
            elif error == 'CONTEXT_LIMIT' and kind == 'context_limit' and stage == 'append_tool_history':
                limit, history = event.get('limit_bytes'), event.get('history_bytes')
                if type(limit) is int and type(history) is int and 0 <= history <= limit <= 192_000:
                    diagnostic = {'stage': stage, 'limit_bytes': limit, 'history_bytes': history}
            elif error == 'PROTOCOL_ERROR' and kind == 'model_protocol_failure' and stage in (
                    'http_framing', 'sse_decode', 'sse_finish', 'stream_event', 'stream_finish'):
                reason = event.get('reason')
                if isinstance(reason, str) and re.fullmatch(r'[A-Z_]{1,64}', reason):
                    diagnostic = {'stage': stage, 'reason': reason}
    telemetry = {'request_bytes': total if measured else None, 'peak_request_bytes': peak if measured else None,
                 'measured_requests': measured}
    if diagnostic:
        telemetry['diagnostic'] = diagnostic
    return attempts, telemetry


def worker_usage(response, stderr, *, attempts=None):
    if attempts is None:
        attempts, _ = worker_observations(stderr, None)
    wanted = ('input_tokens', 'output_tokens', 'cached_input_tokens')
    known = {name: 0 for name in wanted}
    counts = {name: 0 for name in wanted}
    turns = response.get('turns') or []
    estimated = reported = 0
    for turn in turns:
        usage = turn.get('usage')
        if not isinstance(usage, dict):
            continue
        details = usage.get('prompt_tokens_details') or usage.get('input_tokens_details')
        cached = details.get('cached_tokens') if isinstance(details, dict) else None
        if cached is None:
            cached = usage.get('prompt_cache_hit_tokens')
        values = (usage.get('prompt_tokens', usage.get('input_tokens')),
                  usage.get('completion_tokens', usage.get('output_tokens')), cached)
        detail = usage.get('completion_tokens_details') or usage.get('output_tokens_details')
        other_counts = (usage.get('prompt_cache_miss_tokens'), detail.get('reasoning_tokens') if isinstance(detail, dict) else None)
        if any(type(value) is int and value >= 0 for value in values + other_counts):
            origin = usage.get('usage_evidence', 'reported')
            if usage.get('estimated') is True or origin in ('estimated', 'mixed'):
                estimated += 1
            elif origin in ('provider', 'reported'):
                reported += 1
        for name, value in zip(wanted, values):
            if type(value) is int and value >= 0:
                known[name] += value
                counts[name] += 1
    attempts = max(attempts, len(turns))
    complete = bool(attempts) and all(counts[name] == attempts for name in wanted[:2])
    return {'state': 'complete' if complete else 'partial' if any(counts.values()) else 'unknown',
            'usage_evidence': 'mixed' if estimated and reported else 'estimated' if estimated else 'reported' if reported and reported == attempts else 'unknown',
            'estimated_attempts': estimated, 'reported_attempts': reported,
            'unknown_usage_attempts': attempts - estimated - reported,
            'observed_attempts': attempts, 'input_tokens': known['input_tokens'] if complete else None,
            'output_tokens': known['output_tokens'] if complete else None,
            'cached_input_tokens': known['cached_input_tokens']
            if attempts and counts['cached_input_tokens'] == attempts else None,
            'known_tokens': {name: known[name] for name in wanted if counts[name]},
            'usage_counts': counts}

def wait_for_worker(process, run, cancel_file, started):
    interruption = None
    try:
        while process.poll() is None:
            if cancel_file is not None and cancel_file.exists():
                interruption = 'CANCELLED'
                break
            if time.monotonic() - started > WORKER_TIMEOUT_SECONDS:
                interruption = 'DEADLINE_EXCEEDED'
                break
            time.sleep(0.05)
    except KeyboardInterrupt:
        interruption = 'CANCELLED'
    if interruption is None:
        return None

    cancel = run / 'state' / 'cancel'
    grace_deadline = time.monotonic() + WORKER_CANCEL_GRACE_SECONDS
    signalled = False
    while process.poll() is None and time.monotonic() < grace_deadline:
        if not signalled:
            try:
                if cancel.is_file() and not cancel.is_symlink() and cancel.stat().st_nlink == 1:
                    cancel.write_bytes(b'1')
                    signalled = True
            except OSError:
                pass  # The worker may still be starting or may have exited.
        time.sleep(0.05)
    if process.poll() is None:
        process.terminate()
        try:
            process.wait(timeout=20)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait(timeout=5)
    return interruption

def apply_candidate(project, candidate, run_dir, baseline, modes, writable, creates, verified_files, *,
                    input_names=None, exclude_media=False, include_build=()):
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
        current=selected(project, input_names, exclude_media=exclude_media, include_build=include_build)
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

@contextmanager
def run_journal(trace, **fields):
    run_event(trace, 'run_start', **fields)
    try:
        yield
    except BaseException as error:
        # Keep the original CLI error. Either terminal marker can release a
        # follower when writing the other one fails.
        result_path = trace.parent / 'RESULT.json'
        if not result_path.exists():
            status = 'CANCELLED' if isinstance(error, KeyboardInterrupt) else 'FAILED'
            failure = {'ok': False, 'status': status, 'error': type(error).__name__,
                       'run_id': trace.parent.name, 'artifacts': str(trace.parent)}
            try:
                save(result_path, failure)
            except OSError:
                pass
            run_event(trace, 'run_done', ok=False, status=status, error=failure['error'])
        raise


def run(a):
    with ExitStack() as journal:
        return run_task(a, journal)


def run_task(a, journal):
    from agent import ordinary, read_task, validate_scope, validate_task

    inline_task = a.task
    if getattr(a, 'task_stdin', False):
        if a.stdio:
            raise ValueError('--task-stdin conflicts with --stdio')
        inline_task = read_task(sys.stdin.buffer)
    manifest=verify();config=read(BASE/'config.json');project=Path(a.project).resolve(strict=True)
    if project==BASE or project.is_relative_to(BASE) or BASE.is_relative_to(project):raise ValueError('Project and installation must be disjoint')
    require_run_space(BASE)
    task_file=getattr(a,'task_file',None)
    policy_path = getattr(a, 'mcp_input_policy', None)
    policy_sha = getattr(a, 'mcp_input_policy_sha256', None)
    if policy_path is not None or policy_sha is not None:
        if not policy_path or not policy_sha:
            raise ValueError('Missing MCP input policy or digest')
        with ordinary(Path(policy_path)).open('rb') as stream:
            data = stream.read(1_048_577)
        if len(data) > 1_048_576 or hashlib.sha256(data).hexdigest() != policy_sha:
            raise ValueError('Invalid MCP input policy length or digest')
        policy = json.loads(data)
        if 'scoped_inputs' in policy:
            a.scoped, a.read = True, policy['scoped_inputs']
        a.include_build_file = policy.get('include_build_files', [])
        a.exclude_media = policy.get('exclude_media', False)
        a.pinned_check_inputs = json.dumps(policy.get('check_inputs', {}))
    pinned=json.loads(getattr(a, 'pinned_check_inputs', '{}'))
    if not isinstance(pinned,dict):
        raise ValueError('Invalid pinned acceptance inputs')
    include_build=getattr(a, 'include_build_file', ())
    input_names=scoped_inputs(a, [*pinned, *include_build, *([task_file] if task_file else [])])
    exclude_media=getattr(a, 'exclude_media', False)
    files=selected(project, input_names, exclude_media=exclude_media, include_build=include_build)
    writes,create_paths,commands=validate_scope(project,files,a.write,a.create,a.check,scoped=input_names is not None)
    writable=sorted(writes+create_paths)
    creates=set(create_paths)
    baseline={n:digest(p) for n,p in files.items()}
    if any(name in writable or baseline.get(name)!=expected for name,expected in pinned.items()):
        raise ValueError('Pinned acceptance inputs changed before snapshot')
    modes={n:stat.S_IMODE(p.stat().st_mode) for n,p in files.items()} if a.apply else {}
    if task_file is not None:
        goal=task_file_goal(task_file,project,baseline,writable)
        if getattr(a, 'workspace_report', None):
            goal += f' Deliver the answer as one UTF-8 Markdown file at {a.workspace_report}.'
        requirement=goal
    else:
        requirement=validate_task(inline_task)
        goal = requirement + '\nRead selected files yourself. Only edit within the sealed writable scope. ' + VERIFY_CANDIDATE
    native = config.pop('check_backend', None) == 'macos-seatbelt'
    if native and sys.platform != 'darwin':
        raise ValueError('Configured macOS sandbox is unavailable on this host')
    draft, operator = contract_documents(files, writable, commands, a.check_timeout, requirement, goal, native=native)
    check_ids = draft['checks']
    run=BASE/'runs'/('run-'+uuid.uuid4().hex);run.mkdir(mode=0o700);public=run/'project';public.mkdir()
    trace = run/'events.jsonl'
    write_new(trace, b'')
    journal.enter_context(run_journal(trace, check_backend='macos-seatbelt' if native else 'oci',
                                      apply_requested=a.apply, checks=len(check_ids)))
    with run_phase(trace, 'snapshot', selected_files=len(files), writable_files=len(writable)):
        for n,p in files.items():
            d=public/n;d.parent.mkdir(parents=True,exist_ok=True);snapshot_file(p,d)
            if digest(d)!=baseline[n]:
                raise ValueError('Source file changed during snapshot: '+n)
    if task_file is not None:
        if digest(public/task_file)!=baseline[task_file]:
            raise ValueError('Task file changed during snapshot')
        save(run/'TASK-INPUT.json',{'path':task_file,'sha256':baseline[task_file]})
    snapshot_scope = 'explicit' if input_names is not None else 'project-without-media' if exclude_media else 'project'
    save(run/'SELECTION.json',{'source':str(project),'selected_files':baseline,'snapshot_scope':snapshot_scope,'checks':commands,'dependency_source':'local macOS toolchain' if native else 'operator-pinned image; offline at runtime','build_workspace':'disposable macOS scratch' if native else 'disposable /scratch/check-project','preload_sources':False})
    save(run/'draft.json',draft);save(run/'operator.json',operator)
    with run_phase(trace, 'seal'):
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
    turn_seconds = config.pop('model_turn_seconds', None)
    cancel_file = Path(a.cancel_file) if getattr(a, 'cancel_file', None) else None
    ephemeral = {'SKY_RUN_EVENTS': str(trace)}
    if native:
        ephemeral['SKY_NATIVE_SANDBOX'] = '1'
        ephemeral['SKY_NATIVE_PYTHON'] = str(Path(sys.executable).resolve())
        if not (BASE/'python/bin/python3').is_file():
            ephemeral['SKY_STANDALONE_PYTHON'] = '/usr/bin/python3'
    if (chatgpt or custom_remote) and a.stdio:
        raise ValueError('This provider installation uses its own local model transport.')
    if native:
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
            from chatgpt_provider import Bridge, DEFAULT_TURN_SECONDS
            provider = Bridge(Session(BASE), config['model'],
                              DEFAULT_TURN_SECONDS if turn_seconds is None else turn_seconds,
                              log_path=run/'stderr.log')
            config['base_url'] = cleanup.enter_context(provider.listen())
            config['api_key_env'] = 'SKY_EPHEMERAL_KEY'
            ephemeral[config['api_key_env']] = provider.token
        elif custom_remote:
            api_key = os.environ.get(config['api_key_env'])
            if not api_key:
                raise ValueError('Missing '+config['api_key_env']+' in environment; provider credentials are never saved by Sky')
            from custom_provider import Bridge as CustomBridge
            provider = CustomBridge(
                upstream_url,
                api_key,
                config['model'],
                log_path=run / 'stderr.log',
                session_id=secrets.token_hex(16) if config.get('provider') == 'opencode-go' else None,
            )
            config['base_url'] = cleanup.enter_context(provider.listen())
            config['api_key_env'] = 'SKY_EPHEMERAL_KEY'
            ephemeral[config['api_key_env']] = provider.token
        elif not os.environ.get(config['api_key_env']):
            raise ValueError('Missing '+config['api_key_env']+' in environment; gateway credentials are never saved by Sky')
        save(run/'config.json',config)
        cmd=[str(core()),'model','--contract',str(run/'task.contract'),'--project',str(public),'--operator',str(run/'operator.json'),'--state',str(run/'state'),'--config',str(run/'config.json'),'--request',str(run/'request.json')]
        started = time.monotonic()
        with (run/'stdout.json').open('xb') as out,(run/'stderr.log').open('ab') as err:
            if cancel_file is not None and cancel_file.exists():
                interruption, rc = 'CANCELLED', None
            else:
                proc = subprocess.Popen(cmd, stdout=out, stderr=err, env=worker_environment(
                    config['api_key_env'], manifest.get('profile') == 'research') | ephemeral)
                interruption = wait_for_worker(proc, run, cancel_file, started)
                rc = proc.returncode
        try:
            response=read(run/'stdout.json')
        except (ValueError, OSError):
            response={'error': 'NATIVE_OUTPUT_UNAVAILABLE'}
        candidate=run/'state/prepared/workspace'
        ok = interruption is None and rc == 0 and verified(response, check_ids)
        error = interruption or response.get('error')
        status = TERMINAL_FAILURE_STATUS.get(error)
        checks_exceeded = []
        error_code = None
        if not ok and error == 'TOOL_FAILED':
            turns = response.get('turns') or []
            if turns and any(item.get('code') == 'CHECK_BACKEND_FAILED'
                             for item in turns[-1].get('tool_results', [])):
                error_code = 'CHECK_BACKEND_FAILED'
        if not ok and status is None and error_code is None and provider is not None and provider.failure:
            error_code = provider.failure.code
            error = str(provider.failure)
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
                if set(receipt['files'])!=set(files)|creates:
                    raise ValueError('Candidate file set changed')
                if any(receipt['files'].get(n)!=sha for n,sha in baseline.items() if n not in writable):
                    raise ValueError('Candidate changed read-only inputs')
            except (ValueError,OSError,KeyError,TypeError) as failure:
                ok=False
                error='CANDIDATE_INVALIDATED: '+str(failure)
        elif error in (None, 'INCOMPLETE_SUBMISSION'):
            checks_exceeded = timed_out_checks(response, check_ids)
            if checks_exceeded:
                error = 'CHECK_TIMEOUT'
                status = TERMINAL_FAILURE_STATUS[error]
            else:
                status = 'INCOMPLETE_SUBMISSION'
                error = error or 'INCOMPLETE_SUBMISSION: worker did not complete all acceptance checks'
        applied=False
        apply_error=None
        if ok and a.apply:
            try:
                apply_candidate(project,candidate,run,baseline,modes,writable,creates,receipt['files'],
                                input_names=input_names,exclude_media=exclude_media,include_build=include_build)
                applied=True
            except (ValueError,OSError,KeyboardInterrupt) as failure:
                apply_error=str(failure)
        attempts, telemetry = worker_observations(run/'stderr.log', error)
        result={'ok':ok and apply_error is None,'version':VERSION,'submitted':ok,'applied':applied,
                'candidate':str(candidate) if ok else None,'artifacts':str(run),
                'seconds':time.monotonic()-started,'error':apply_error or error,'model':config['model'],
                'model_provider':'chatgpt_plan' if chatgpt else 'gateway',
                'check_backend':'macos-seatbelt' if native else 'oci','telemetry_file':'events.jsonl',
                'source_changed_without_apply':False,'run_id':run.name,'worker_telemetry':telemetry,
                'usage':worker_usage(response,run/'stderr.log',attempts=attempts)}
        if ok:
            changed=sum(receipt['files'].get(name)!=baseline.get(name) for name in writable)
            result.update(candidate_revision=receipt['revision'], candidate_receipt_sha256=receipt_sha,
                          changed_file_count=changed,
                          checks=[{'id': check['id'], 'passed': check['passed']} for check in verification['checks']])
        if checks_exceeded:
            result['timed_out_checks'] = checks_exceeded
        if status is not None:
            result['status'] = status
        if error_code is not None:
            result['error_code'] = error_code
        if error_code == 'CHECK_BACKEND_FAILED':
            result['next_step'] = 'Run sky doctor and inspect check_start/check_done in the run events.'
        if task_file is not None:
            result.setdefault('status', 'DONE' if result['ok'] else 'FAILED')
            result['task_input_sha256'] = baseline[task_file]
        save(run/'RESULT.json',result)
        run_event(trace, 'run_done', status=status or ('DONE' if result['ok'] else 'FAILED'),
                  submitted=ok, applied=applied, ok=result['ok'], usage=result['usage'],
                  elapsed_ms=round(result['seconds'] * 1_000))
        if bridge:bridge.emit({'type':'result','result':result})
        else:print(json.dumps(result))
        if interruption is not None:
            return 2
        return 0 if result['ok'] else 1
def watch(a):
    from general_project import canonical

    root = canonical(BASE / 'runs')
    run_id = re.compile(r'run-[0-9a-f]{32}')
    if a.run_id is not None:
        if not run_id.fullmatch(a.run_id):
            raise ValueError('Use the run_id from your Sky result.')
        directory = root / a.run_id
    else:
        candidates = [folder for folder in root.iterdir() if run_id.fullmatch(folder.name)
                      and not folder.is_symlink() and folder.is_dir()
                      and (folder / 'events.jsonl').is_file()]
        directory = max(candidates, key=lambda folder: folder.stat().st_mtime_ns, default=None)
        if directory is None:
            raise ValueError('No runs with recorded events yet.')
    trace = canonical(directory / 'events.jsonl')
    metadata = trace.stat()
    if not stat.S_ISREG(metadata.st_mode) or metadata.st_nlink != 1:
        raise ValueError('Expected a regular Sky events file.')
    try:
        with trace.open('r', encoding='utf-8') as log:
            while True:
                offset = log.tell()
                line = log.readline(8193)
                if len(line) > 8192:
                    raise ValueError('Sky event exceeds the log line limit.')
                if line.endswith('\n'):
                    row = json.loads(line)
                    print(json.dumps(row, ensure_ascii=True, separators=(',', ':')), flush=True)
                    if row.get('event') == 'run_done':
                        return 0
                    continue
                if not a.follow or (directory / 'RESULT.json').is_file():
                    return 0
                log.seek(offset)
                time.sleep(0.25)
    except KeyboardInterrupt:
        return 130


def uninstall(a):
    if not a.yes:raise ValueError('Use uninstall --yes [--purge] after saving any run artifacts')
    if os.name=='nt' and Path(sys.executable).resolve().is_relative_to(BASE):
        raise ValueError('Run uninstall with the Python interpreter from the extracted Windows archive, '
                         'because Windows keeps the installed Python locked while it runs.')
    manifest=verify();install=read(BASE/'INSTALL.json')
    if install['prefix']!=str(BASE) or BASE==Path.home() or len(BASE.parts)<3:raise ValueError('Invalid installation ownership marker')
    allowed=set(manifest['files'])|{'MANIFEST.json','INSTALL.json','config.json','runtime/profile.json','runtime/python.path','runtime/engine.json','runtime/docker.path','.setup-guard','auth/chatgpt.json','auth/host-id','auth/session.lock'}
    unexpected=[p.relative_to(BASE).as_posix() for p in BASE.rglob('*') if (p.is_file() or p.is_symlink()) and p.relative_to(BASE).as_posix() not in allowed and p.relative_to(BASE).parts[0] != 'runs']
    if unexpected:raise ValueError('Unrecognized files prevent uninstall: '+repr(unexpected[:5]))
    runs=BASE/'runs'
    if runs.exists() and any(runs.iterdir()) and not a.purge:raise ValueError('Run artifacts exist. Archive them, then use uninstall --yes --purge.')
    if (BASE/'auth/chatgpt.json').exists():
        from chatgpt_auth import Session
        if not Session(BASE).sign_out():
            print('Remote session revocation not confirmed. Disconnect Sky in ChatGPT Settings.', file=sys.stderr)
    shutil.rmtree(BASE);print(json.dumps({'ok':True,'removed':str(BASE),'global_settings_changed':False}))
def main():
    import agent, benchmark, onboarding
    p=argparse.ArgumentParser(description='Sky closed beta — bounded repository work. Installer includes Python and can set up a local container engine.');p.add_argument('--version',action='version',version=VERSION)
    sub=p.add_subparsers(dest='command',required=True)
    s=sub.add_parser('setup');s.add_argument('--base-url',default='http://127.0.0.1:20128/v1');s.add_argument('--model');s.add_argument('--chatgpt',action='store_true',help='Use your ChatGPT plan without an external model gateway');s.add_argument('--provider',choices=['custom','opencode-go'],help='Use a custom HTTPS OpenAI-compatible provider or built-in preset (e.g. opencode-go)');s.add_argument('--key-env',default='SKY_API_KEY');s.add_argument('--pull-image',action='store_true');s.add_argument('--image',default=IMAGE,help='Trusted toolchain image: exact sha256 ID or registry@sha256 digest')
    s.add_argument('--native-sandbox', action='store_true', help='Use native macOS checks without a container engine')
    s.add_argument('--reasoning-effort',choices=REASONING_EFFORTS,default='high',help='Fixed model reasoning effort for this fresh installation; default: high. Must be supported by the selected provider/model.')
    s.add_argument('--model-turn-seconds',type=int,metavar='30..900',help='ChatGPT stream budget per turn (default: 300 seconds), subject to the overall run limit.')
    d=sub.add_parser('doctor')
    d.add_argument('--check-model',action='store_true',
                   help='also send one bounded streaming completion to the configured local gateway (may use quota)')
    w = sub.add_parser('work', help='Run TASK.md with files from Inputs and save a Markdown report')
    w.add_argument('--workspace', help='Folder containing TASK.md and Inputs (default: ~/Sky)')
    w.add_argument('--prepare', action='store_true', help='Create the workspace and Inputs folder without running a task')
    events = sub.add_parser('watch', help='Read structured events for a Sky run')
    events.add_argument('run_id', nargs='?', help='Run ID from the result (default: the latest recorded run)')
    events.add_argument('--follow', action='store_true', help='Continue showing new events until the run finishes')
    login = sub.add_parser('chatgpt-login', help='Open official browser sign-in for this installation')
    login.add_argument('--new-account', action='store_true', help='Register a different account after signing out')
    sub.add_parser('chatgpt-logout', help='Clear this installation’s ChatGPT session')
    r=sub.add_parser('run');r.add_argument('--project',required=True);r.add_argument('--write',action='append',default=[]);r.add_argument('--create',action='append',default=[]);r.add_argument('--check',action='append',required=True);r.add_argument('--check-timeout',type=int,choices=range(1,121),default=120,metavar='1..120');r.add_argument('--apply',action='store_true');r.add_argument('--stdio',action='store_true',help='Use framed SSH stdio relay; gateway key stays on the parent')
    task=r.add_mutually_exclusive_group(required=True)
    task.add_argument('--task',help='Short inline task')
    task.add_argument('--task-stdin',action='store_true',help='Read a short UTF-8 task from standard input')
    task.add_argument('--task-file',help='Selected read-only UTF-8 task file relative to --project (up to 16000 bytes)')
    r.add_argument('--cancel-file',help=argparse.SUPPRESS)
    agent.snapshot_options(r)
    r.add_argument('--read', action='append', default=[], help='Additional exact input path (requires --scoped)')
    r.add_argument('--include-build-file', action='append', default=[], help='Include an exact read-only file under build/')
    r.add_argument('--scoped-input-manifest', help=argparse.SUPPRESS)
    r.add_argument('--mcp-input-policy', help=argparse.SUPPRESS)
    r.add_argument('--mcp-input-policy-sha256', help=argparse.SUPPRESS)
    r.add_argument('--pinned-check-inputs',default='{}',help=argparse.SUPPRESS)
    r.add_argument('--parent-feedback-control',help=argparse.SUPPRESS)
    u=sub.add_parser('uninstall');u.add_argument('--yes',action='store_true');u.add_argument('--purge',action='store_true')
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
        if a.command in ('agent-config','agent-init','agent-doctor','agent-remove','serve'):
            handler={'agent-config':agent.registration,'agent-init':agent.init,'agent-doctor':agent.doctor,
                     'agent-remove':agent.remove,'serve':agent.serve}[a.command]
            value=handler(sys.modules[__name__],a)
            if value is not None:print(json.dumps(value,ensure_ascii=True))
            return 0
        return {'setup':setup,'doctor':doctor,'work':work,'run':run,'watch':watch,'uninstall':uninstall}[a.command](a) or 0
    except (ValueError,OSError,RuntimeError,subprocess.SubprocessError) as e:
        next_step = ('Resolve the reported failure and rerun the same installer or setup step.'
                     if a.command in ('setup', 'doctor')
                     else 'Run doctor; include run RESULT.json/stderr.log in a private bug report. Never attach keys.')
        print(json.dumps({'ok':False,'error':str(e),'next_step':next_step}),file=sys.stderr)
        return 2
if __name__=='__main__':sys.exit(main())
