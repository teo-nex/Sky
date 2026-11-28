#!/usr/bin/env python3
"""Install a verified beta package into a new owned directory and optionally prepare the local engine."""
import argparse,hashlib,json,os,platform,shlex,shutil,subprocess,sys,time,uuid
from pathlib import Path

def interpreter(prefix):
    return prefix/('python/python.exe' if os.name=='nt' else 'python/bin/python3')

def default_prefix(version):
    if sys.platform=='win32':
        root=Path(os.environ['LOCALAPPDATA'])/'Sky'
    elif sys.platform=='darwin':
        root=Path.home()/'Library/Application Support/Sky'
    else:
        root=Path(os.environ.get('XDG_DATA_HOME') or Path.home()/'.local/share')/'sky'
    return root/version

def require_windows_acl_volume(path):
    import ctypes
    from ctypes import wintypes

    if len(path.drive) != 2 or path.drive[1] != ':':
        raise ValueError('Windows Sky requires a local drive path for its installation')
    kernel = ctypes.WinDLL('kernel32', use_last_error=True)
    get_volume = kernel.GetVolumePathNameW
    get_volume.argtypes = (wintypes.LPCWSTR, wintypes.LPWSTR, wintypes.DWORD)
    get_volume.restype = wintypes.BOOL
    volume = ctypes.create_unicode_buffer(32768)
    if not get_volume(str(path), volume, len(volume)):
        raise ctypes.WinError(ctypes.get_last_error())
    get_info = kernel.GetVolumeInformationW
    get_info.argtypes = (wintypes.LPCWSTR, wintypes.LPWSTR, wintypes.DWORD,
                         wintypes.LPDWORD, wintypes.LPDWORD, wintypes.LPDWORD,
                         wintypes.LPWSTR, wintypes.DWORD)
    get_info.restype = wintypes.BOOL
    flags = wintypes.DWORD()
    if not get_info(volume.value, None, 0, None, None, ctypes.byref(flags), None, 0):
        raise ctypes.WinError(ctypes.get_last_error())
    file_persistent_acls = 0x00000008
    if not flags.value & file_persistent_acls:
        raise ValueError('Windows Sky requires a local drive with persistent ACLs, such as NTFS: '+volume.value)

def install(source,prefix):
    source=source.resolve();prefix=prefix.absolute()
    if sys.version_info<(3,11):raise ValueError('Python 3.11+ required')
    if prefix.exists() or prefix.is_symlink():raise ValueError('Choose a NEW installation directory')
    if prefix.parent.resolve()!=prefix.parent:raise ValueError('Installation parent must not be a symlink')
    if os.name=='nt':require_windows_acl_volume(prefix.parent)
    manifest=json.loads((source/'MANIFEST.json').read_text())
    executables=set(manifest.get('executables', ()))
    for n,sha in manifest['files'].items():
        p=source/n
        if Path(n).is_absolute() or '..' in Path(n).parts or not p.resolve().is_relative_to(source) or p.is_symlink() or not p.is_file() or hashlib.sha256(p.read_bytes()).hexdigest()!=sha:raise ValueError('Package integrity failed: '+n)
    machine=platform.machine().lower()
    if sys.platform=='darwin':
        expected={'arm64':'macos-arm64','aarch64':'macos-arm64','x86_64':'macos-x86_64'}.get(machine)
        if expected is None:raise ValueError('Unsupported macOS architecture')
    else:
        if machine not in {'amd64','x86_64'}:raise ValueError('This package requires x86_64')
        expected='windows-x86_64' if os.name=='nt' else 'linux-x86_64'
    if manifest['platform']!=expected:raise ValueError('Wrong platform package')
    stage=prefix.with_name(prefix.name+'.install-'+uuid.uuid4().hex);stage.mkdir(mode=0o700,parents=False)
    try:
        if os.name=='nt':
            user=subprocess.check_output(['whoami'],text=True).strip()
            subprocess.run(['icacls',str(stage),'/inheritance:r','/grant:r',user+':(OI)(CI)F'],check=True,capture_output=True)
        for n in [*manifest['files'],'MANIFEST.json']:
            dest=stage/n;dest.parent.mkdir(parents=True,exist_ok=True);shutil.copyfile(source/n,dest)
            if os.name!='nt':dest.chmod(0o700 if n in executables or n.startswith('bin/') else 0o600)
        if os.name=='nt':
            subprocess.run(['icacls',str(stage/'runtime'),'/inheritance:r','/grant:r',user+':(OI)(CI)F'],check=True,capture_output=True)
        (stage/'INSTALL.json').write_text(json.dumps({'prefix':str(prefix),'version':manifest['version'],'owned':True})+'\n')
        stage.rename(prefix)
    except BaseException:
        shutil.rmtree(stage,ignore_errors=True);raise
    return {'ok':True,'installed':str(prefix),'version':manifest['version'],'global_changes':False}

def verify_launch(label, command):
    print(f'Checking installed {label}: {command[0]}', file=sys.stderr, flush=True)
    try:
        subprocess.run([*command, '--version'], check=True, timeout=30)
    except (OSError, subprocess.SubprocessError) as error:
        detail = f'Installed {label} launch failed: {error}'
        if sys.platform == 'darwin':
            detail += (' Check System Settings > Privacy & Security for a macOS block '
                       f'on {command[0]}.')
        raise ValueError(detail + ' Rerun the same Sky installer after resolving the failure.') from error


def onboard(source, args):
    started = time.monotonic()
    manifest=json.loads((source/'MANIFEST.json').read_text())
    prefix=(Path(args.prefix) if args.prefix else default_prefix(manifest['version'])).absolute()
    prefix.parent.mkdir(parents=True, exist_ok=True)
    prefix=prefix.parent.resolve(strict=True)/prefix.name
    if prefix.is_symlink():
        raise ValueError('Choose a Sky installation directory that is not a link')
    if prefix.exists():
        marker=json.loads((prefix/'INSTALL.json').read_text())
        installed_manifest=prefix/'MANIFEST.json'
        if (marker.get('prefix')!=str(prefix) or marker.get('owned') is not True
                or installed_manifest.read_bytes()!=(source/'MANIFEST.json').read_bytes()):
            raise ValueError('Choose the existing directory for this exact package, or a new installation directory')
        for name, digest in manifest['files'].items():
            path=prefix/name
            if (not path.resolve().is_relative_to(prefix) or path.is_symlink() or not path.is_file()
                    or path.stat().st_nlink!=1 or hashlib.sha256(path.read_bytes()).hexdigest()!=digest):
                raise ValueError('Installed file failed verification: '+name)
        receipt={'ok':True,'installed':str(prefix),'version':manifest['version'],'resumed':True}
    else:
        receipt=install(source,prefix)
    command=[str(interpreter(prefix)), '-I','-B',str(prefix/'sky.py')]
    if not interpreter(prefix).is_file():
        raise ValueError('Portable Python is missing from this package')
    receipt['sky_command']=command
    receipt['install_seconds']=round(time.monotonic()-started, 3)
    print(json.dumps(receipt), flush=True)
    verify_launch('Python and Sky CLI', command)
    verify_launch('Sky core', [str(prefix/'bin'/('sky-core.exe' if os.name=='nt' else 'sky-core'))])
    if args.install_only:
        return
    if args.login_only:
        print('Connecting your ChatGPT account…', file=sys.stderr, flush=True)
        subprocess.run([*command,'chatgpt-login'],check=True)
        return
    config_file = prefix / 'config.json'
    if config_file.exists():
        native = json.loads(config_file.read_text()).get('check_backend') == 'macos-seatbelt'
        if native and (args.container or args.install_engine):
            raise ValueError('Use a fresh prefix to configure the container backend')
    else:
        native = sys.platform == 'darwin' and not (args.container or args.install_engine)
    setup_started = time.monotonic()
    if native:
        engine = 'macos-seatbelt'
    else:
        sys.path.insert(0, str(prefix/'runtime'))
        sys.path.insert(0, str(prefix))
        from engine_install import ensure
        engine = ensure(args.install_engine)
    print(json.dumps({'stage': 'engine_ready', 'engine': engine,
                      'engine_seconds': round(time.monotonic()-setup_started, 3)}), flush=True)
    setup_started = time.monotonic()
    if not config_file.exists():
        print('Configuring ChatGPT and the local check backend…', file=sys.stderr, flush=True)
        setup=['setup','--chatgpt', '--native-sandbox' if native else '--pull-image']
        if args.model:
            setup.extend(['--model',args.model])
        subprocess.run([*command,*setup],check=True)
    else:
        config=json.loads((prefix/'config.json').read_text())
        if config.get('provider')!='chatgpt' or (args.model and args.model!=config.get('model')):
            raise ValueError('This installation already uses another provider or model. Choose a new --prefix.')
    doctor_started = time.monotonic()
    print('Checking worker isolation, available disk space and ChatGPT access…', file=sys.stderr, flush=True)
    subprocess.run([*command,'doctor'],check=True)
    doctor_finished = time.monotonic()
    if not (args.project or args.guided):
        registration = [*command, 'agent-config']
        if args.codex:
            subprocess.run([*registration, '--codex'], check=True)
        else:
            if os.name == 'nt':
                registration = '& ' + ' '.join("'" + token.replace("'", "''") + "'" for token in registration)
            else:
                registration = shlex.join(registration)
            print(f'Connect Sky once in your coding client. Open any project and ask the agent to use Sky.\n'
                  f'Codex: {registration} --codex\nOther MCP clients: {registration}', file=sys.stderr, flush=True)
    print(json.dumps({'stage':'worker_ready', 'version':manifest['version'],
                      'setup_seconds':round(doctor_started-setup_started, 3),
                      'doctor_seconds':round(doctor_finished-doctor_started, 3),
                      'launcher_to_ready_seconds':round(time.monotonic()-started, 3)}),flush=True)
    if args.project:
        agent=['agent-init','--project',args.project]
        if args.scoped:
            agent.append('--scoped')
        for value in args.read:
            agent.append('--read=' + value)
        for value in args.write:
            agent.extend(['--write',value])
        for value in args.check:
            agent.extend(['--check',value])
        if args.codex:
            agent.append('--codex')
        subprocess.run([*command,*agent],check=True)
    elif args.guided:
        subprocess.run([*command,'onboard'],check=True)

if __name__=='__main__':
    p=argparse.ArgumentParser()
    p.add_argument('--prefix')
    p.add_argument('--onboard',action='store_true')
    mode=p.add_mutually_exclusive_group()
    mode.add_argument('--install-only',action='store_true',help='Install and verify binaries without account or engine access')
    mode.add_argument('--login-only',action='store_true',help='Install and connect ChatGPT before setting up the container engine')
    mode.add_argument('--guided',action='store_true',help='Open the onboarding menu, also with redirected input')
    p.add_argument('--container', action='store_true', help='Select container checks on macOS')
    p.add_argument('--install-engine', action='store_true',
                   help='Authorize official Docker installation and necessary OS setup if no engine is ready')
    p.add_argument('--model',help='Choose a model available on your ChatGPT plan')
    p.add_argument('--project',help='Optional project directory for MCP configuration')
    p.add_argument('--write',action='append',default=[])
    p.add_argument('--scoped', action='store_true', help='Snapshot only declared input files')
    p.add_argument('--read', action='append', default=[], help='Additional exact input path (requires --scoped)')
    p.add_argument('--check',action='append',default=[])
    p.add_argument('--codex',action='store_true',help='Register in the current Codex profile (only the given project with --project)')
    a=p.parse_args()
    if not a.onboard and not a.prefix:
        p.error('--prefix is required for manual installations')
    if a.install_engine and (not a.onboard or a.install_only or a.login_only):
        p.error('--install-engine requires full onboarding')
    if a.project and (not a.onboard or not a.check or a.install_only or a.login_only or a.guided):
        p.error('--project requires onboarding and at least one --check')
    if not a.project and (a.write or a.check or a.scoped or a.read):
        p.error('--write, --check, --scoped and --read require --project')
    if a.codex and (not a.onboard or a.install_only or a.login_only or a.guided):
        p.error('--codex requires full onboarding')
    if a.read and not a.scoped:
        p.error('--read requires --scoped')
    source=Path(__file__).resolve().parent
    try:
        if a.onboard:
            onboard(source,a)
        else:
            print(json.dumps(install(source,Path(a.prefix))))
    except subprocess.CalledProcessError as e:
        print('Sky stopped at the step reported above. You can rerun this installer.',file=sys.stderr)
        sys.exit(e.returncode or 2)
    except (ValueError,OSError,subprocess.SubprocessError) as e:print(str(e),file=sys.stderr);sys.exit(2)
