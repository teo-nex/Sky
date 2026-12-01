"""Explicit local macOS engine socket. Never starts/configures a VM or daemon."""
import grp,json,os,shutil,stat,subprocess
from pathlib import Path

CONFIG=Path(__file__).with_name('engine.json')


class SocketPolicyError(ValueError):
    pass


def validate(e):
    if not isinstance(e,dict) or set(e)!={'schema','kind','binary','uri'} or e['schema']!=1 or e['kind'] not in ('podman','docker'):
        raise ValueError('Exact macOS engine configuration required')
    p=Path(e['binary'])
    if not p.is_absolute() or p.name not in ('podman','docker') or not p.is_file():raise ValueError('Absolute existing engine CLI required')
    for q in [p.resolve(),*p.resolve().parents]:
        m=q.stat()
        admin_group=m.st_gid in os.getgroups() and grp.getgrgid(m.st_gid).gr_name in ('admin','wheel')
        if m.st_uid not in (0,os.geteuid()) or m.st_mode&0o002 or (m.st_mode&0o020 and not admin_group):
            raise ValueError('Engine CLI path is not operator/admin trusted')
    if not e['uri'].startswith('unix:///'):raise ValueError('Only an existing local Unix engine socket is supported')
    sock=Path(e['uri'][7:])
    try:
        m=sock.stat()
    except FileNotFoundError as error:
        raise ValueError(f'{e["kind"]} socket is missing or the engine is still starting: {sock}') from error
    if not stat.S_ISSOCK(m.st_mode) or m.st_uid!=os.geteuid() or m.st_mode&0o007:
        raise SocketPolicyError(
            f'{e["kind"]} endpoint {sock} (mode {stat.S_IMODE(m.st_mode):04o}) must be a Unix socket '
            'owned by the current user with no access for others. Configure the engine to provide '
            'a private socket, or start a compatible rootless Podman machine.'
        )
    return e

def discover():
    failures = []
    socket_failures = []
    podman = shutil.which('podman')
    if podman:
        try:
            rows = json.loads(subprocess.check_output([podman, 'machine', 'list', '--format', 'json'],
                                                      stderr=subprocess.DEVNULL, timeout=8))
            running = [row for row in rows if row.get('Running') is True]
            if len(running) == 1:
                rows = json.loads(subprocess.check_output([podman, 'machine', 'inspect', running[0]['Name']],
                                                          stderr=subprocess.DEVNULL, timeout=8))
                return validate({'schema': 1, 'kind': 'podman', 'binary': str(Path(podman).absolute()),
                                 'uri': 'unix://'+rows[0]['ConnectionInfo']['PodmanSocket']['Path']})
            failures.append('Select one running local Podman machine.')
        except SocketPolicyError as error:
            socket_failures.append(error)
        except (OSError, ValueError, KeyError, IndexError, subprocess.SubprocessError) as error:
            failures.append(str(error))
    cli = Path('/Applications/Docker.app/Contents/Resources/bin/docker')
    docker = str(cli) if cli.is_file() else shutil.which('docker')
    if docker:
        env = os.environ.copy()
        env.pop('DOCKER_HOST', None)
        env.pop('DOCKER_CONTEXT', None)
        for context in ([], ['desktop-linux']):
            try:
                rows = json.loads(subprocess.check_output([docker, 'context', 'inspect', *context],
                                                          env=env, stderr=subprocess.DEVNULL, timeout=8))
                return validate({'schema': 1, 'kind': 'docker', 'binary': str(Path(docker).absolute()),
                                 'uri': rows[0]['Endpoints']['docker']['Host']})
            except SocketPolicyError as error:
                socket_failures.append(error)
            except (OSError, ValueError, KeyError, IndexError, subprocess.SubprocessError) as error:
                failures.append(str(error))
    if socket_failures:
        raise socket_failures[-1]
    detail = ' '+failures[-1] if failures else ''
    raise ValueError('A local Podman machine or Docker Desktop with a private engine socket is required.'+detail)


def load_engine():
    m=CONFIG.lstat()
    if not stat.S_ISREG(m.st_mode) or m.st_nlink!=1 or m.st_uid!=os.geteuid() or m.st_mode&0o022:
        raise ValueError('Engine configuration must be an operator-owned regular file')
    return validate(json.loads(CONFIG.read_text()))

def selected_engine():
    return load_engine() if os.path.lexists(CONFIG) else discover()

def command_prefix(e):
    validate(e)
    return [e['binary'],'--url',e['uri']] if e['kind']=='podman' else [e['binary'],'--host',e['uri']]

def invoke(args, engine=None):
    e=selected_engine() if engine is None else engine
    env = os.environ.copy()
    env.pop('DOCKER_HOST', None)
    env.pop('DOCKER_CONTEXT', None)
    timeout = 600 if args and args[0] == 'pull' else 90
    r=subprocess.run([*command_prefix(e),*args],env=env,stdin=subprocess.DEVNULL,
                     capture_output=True,text=True,timeout=timeout)
    if r.returncode==0 and list(args[:2])==['image','inspect']:
        images=json.loads(r.stdout)
        for image in images:
            if len(image.get('Id',''))==64:image['Id']='sha256:'+image['Id']
        r.stdout=json.dumps(images)
    return r
