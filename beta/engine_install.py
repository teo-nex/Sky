"""Prepare the local container engine for the guided installer.
SPDX-License-Identifier: MPL-2.0
"""
from __future__ import annotations

import hashlib
import os
import platform
import re
import shlex
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.parse
import urllib.request
from pathlib import Path

DESKTOP_VERSION = '4.100.1'
DESKTOP_DOWNLOADS = {
    'darwin': ('https://desktop.docker.com/mac/main/arm64/247138/Docker.dmg',
               'cb8b2d63b312173df166aef3da4cdb92a8cd6ac66947fba026745fa7890eb5df'),
    'win32': ('https://desktop.docker.com/win/main/amd64/247138/Docker%20Desktop%20Installer.exe',
              '98b24fd6f56313899953ca4d2ed05645d69963b598143b75c6585fa4f7f639b2'),
}
DOCKER_APT_KEY_SHA256 = '1500c1f56fa9e26b9b8f42452a553675796ade0807cdce11975eb98170b3a570'
MAC_APP = Path('/Applications/Docker.app')


def progress(message):
    print(message, file=sys.stderr, flush=True)


def local_env():
    env = os.environ.copy()
    for name in ('DOCKER_CONTEXT', 'DOCKER_HOST', 'BUILDKIT_HOST', 'BUILDX_BUILDER',
                 'CONTAINER_HOST', 'CONTAINER_CONNECTION'):
        env.pop(name, None)
    return env


def selected_macos_engine():
    from macos_engine import CONFIG, discover, load_engine
    return load_engine() if os.path.lexists(CONFIG) else discover()


def local_engine_command(*, windows_executable=None, macos_selection=None):
    if sys.platform == 'darwin':
        from macos_engine import command_prefix
        return command_prefix(macos_selection if macos_selection is not None else selected_macos_engine())
    if sys.platform == 'win32':
        from oci_windows import DAEMON, DOCKER_PATH_FILE, configured_docker, discover_docker
        if windows_executable is None:
            marker = Path(__file__).parent / 'runtime' / DOCKER_PATH_FILE
            windows_executable = configured_docker() if os.path.lexists(marker) else discover_docker()
        return [str(windows_executable), '--host=' + DAEMON]
    from oci_linux import DOCKER, DAEMON
    if not Path(DOCKER).is_file():
        raise ValueError('Local Docker Engine is required. Run the Sky installer to prepare it.')
    return [DOCKER, '--host=' + DAEMON]


def probe(command, seconds=8):
    return subprocess.run(command, env=local_env(), stdin=subprocess.DEVNULL,
                          capture_output=True, timeout=seconds)


def engine_ready():
    if sys.platform == 'darwin':
        return macos_engine_problem() is None
    try:
        if sys.platform == 'win32':
            from oci_windows import DAEMON, discover_docker
            command = [str(discover_docker()), '--host='+DAEMON]
        else:
            from oci_linux import DAEMON, DOCKER
            command = [DOCKER, '--host='+DAEMON]
        result = probe([*command, 'info', '--format', '{{.OSType}}'])
        return result.returncode == 0 and result.stdout.strip() == b'linux'
    except (OSError, ValueError, KeyError, IndexError, subprocess.SubprocessError):
        return False


def macos_engine_problem():
    from macos_engine import CONFIG, SocketPolicyError, command_prefix, discover, load_engine

    try:
        command = command_prefix(load_engine() if CONFIG.exists() else discover())
        result = probe([*command, 'info', '--format', '{{.OSType}}'])
        if result.returncode == 0 and result.stdout.strip() == b'linux':
            return None
        return 'The local engine socket exists, but the CLI did not report a ready Linux engine.'
    except SocketPolicyError:
        raise
    except (OSError, ValueError, KeyError, IndexError, subprocess.SubprocessError) as error:
        return str(error)


def await_engine(seconds=180):
    started = time.monotonic()
    next_update = started
    detail = None
    while (now := time.monotonic()) - started < seconds:
        if sys.platform == 'darwin':
            detail = macos_engine_problem()
            ready = detail is None
        else:
            ready = engine_ready()
        if ready:
            return
        if now >= next_update:
            progress(f'Waiting for the local container engine ({int(now - started)}/{seconds}s). '
                     'Finish any Docker Desktop prompts.')
            next_update = now + 15
        time.sleep(max(0, min(2, started + seconds - time.monotonic())))
    raise ValueError('The local Linux engine did not become ready in time. '
                     'Open Docker Desktop, confirm its prompts, then rerun the same Sky installer.'
                     + (f' Last engine check: {detail}' if detail else ''))


def trusted_download(url, output, expected, *, max_bytes):
    parsed = urllib.parse.urlsplit(url)
    if parsed.scheme != 'https' or parsed.netloc not in {'desktop.docker.com', 'download.docker.com'}:
        raise ValueError('Unsupported Docker download origin')
    digest = hashlib.sha256()
    size = 0
    next_progress = 64 * 1024**2
    target = output.open('xb')
    try:
        # Refuse redirects before connecting to a second origin.
        class SameOrigin(urllib.request.HTTPRedirectHandler):
            def redirect_request(self, request, fp, code, message, headers, destination):
                origin = urllib.parse.urlsplit(destination)
                if (origin.scheme, origin.netloc) != (parsed.scheme, parsed.netloc):
                    raise ValueError('Docker download redirected away from its official origin')
                return super().redirect_request(request, fp, code, message, headers, destination)

        opener = urllib.request.build_opener(SameOrigin())
        with target, opener.open(url, timeout=45) as response:
            origin = urllib.parse.urlsplit(response.geturl())
            if (origin.scheme, origin.netloc) != (parsed.scheme, parsed.netloc):
                raise ValueError('Docker download redirected away from its official origin')
            while data := response.read(1024**2):
                size += len(data)
                if size > max_bytes:
                    raise ValueError('Docker download exceeds the expected size limit')
                digest.update(data)
                target.write(data)
                if size >= next_progress:
                    progress(f'Docker download: {size // 1024**2} MiB')
                    next_progress += 64 * 1024**2
        if digest.hexdigest() != expected:
            raise ValueError('Docker download failed SHA-256 verification')
    except BaseException:
        target.close()
        output.unlink(missing_ok=True)
        raise


def run_step(argv, label, seconds=600):
    try:
        subprocess.run(argv, check=True, timeout=seconds)
    except subprocess.TimeoutExpired as error:
        raise ValueError(f'{label} did not return within {seconds}s. '
                         'Check the current step and rerun the same Sky installer.') from error
    except (OSError, subprocess.SubprocessError) as error:
        raise ValueError(f'{label} failed. Check the message above and rerun the same Sky installer.') from error


def confirm(message, approved):
    if not approved:
        if not sys.stdin.isatty():
            raise ValueError(message+' Run interactively, or pass --install-engine to authorize this step.')
        if input(message+' Continue? [y/N] ').strip().lower() not in {'y', 'yes', 'д', 'да'}:
            raise ValueError('Docker preparation was declined. Rerun when ready.')


def desktop_download(directory, name):
    url, digest = DESKTOP_DOWNLOADS[sys.platform]
    output = directory/name
    progress(f'Downloading Docker Desktop {DESKTOP_VERSION} from Docker…')
    trusted_download(url, output, digest, max_bytes=2 * 1024**3)
    return output


def macos(approved):
    if MAC_APP.exists():
        progress('Opening the installed Docker Desktop. Confirm any Docker prompts.')
    else:
        if platform.machine().lower() not in {'arm64', 'aarch64'}:
            raise ValueError('This Sky installer supports Docker Desktop on Apple Silicon.')
        confirm('Sky will install Docker Desktop in Applications. macOS may ask for an administrator password. '
                'If you already use Podman, start your existing rootless machine and rerun instead.',
                approved)
        with tempfile.TemporaryDirectory(prefix='sky-docker-') as temp:
            directory = Path(temp)
            disk = desktop_download(directory, 'Docker.dmg')
            mount = directory/'mount'
            mount.mkdir()
            run_step(['/usr/bin/hdiutil', 'attach', '-readonly', '-nobrowse',
                      '-mountpoint', str(mount), str(disk)], 'Mounting Docker.dmg')
            try:
                app = mount/'Docker.app'
                run_step(['/usr/bin/codesign', '--verify', '--deep', '--strict', str(app)],
                         'Verifying Docker Desktop signature')
                run_step(['/usr/bin/sudo', str(app/'Contents/MacOS/install')], 'Installing Docker Desktop')
            finally:
                run_step(['/usr/bin/hdiutil', 'detach', str(mount)], 'Detaching Docker.dmg')
    run_step(['/usr/bin/open', '-a', str(MAC_APP)], 'Opening Docker Desktop', seconds=15)
    await_engine()


def windows_system_binary(name):
    return str(Path(os.environ.get('SystemRoot', r'C:\Windows'))/'System32'/name)


def windows_prepare_wsl():
    wsl = windows_system_binary('wsl.exe')
    version = probe([wsl, '--version'])
    status = probe([wsl, '--status'])
    raw = version.stdout
    value = raw.decode('utf-16-le' if b'\x00' in raw else 'utf-8', errors='replace')
    match = re.search(r'\b(\d+)\.(\d+)\.(\d+)\b', value)
    if version.returncode == status.returncode == 0 and match and tuple(map(int, match.groups())) >= (2, 1, 5):
        return
    script = r"""$wsl = Join-Path $env:SystemRoot 'System32\wsl.exe'
$p = Start-Process -FilePath $wsl -ArgumentList '--install','--no-distribution' -Verb RunAs -PassThru -Wait
exit $p.ExitCode"""
    if version.returncode == 0 and status.returncode == 0 and match:
        script = script.replace("'--install','--no-distribution'", "'--update'")
    powershell = windows_system_binary(r'WindowsPowerShell\v1.0\powershell.exe')
    progress('Windows needs WSL 2. Approve the Windows administrator prompt.')
    result = subprocess.run([powershell, '-NoProfile', '-NonInteractive', '-Command', script], timeout=600)
    if result.returncode not in {0, 3010, 1641}:
        raise ValueError('WSL 2 setup did not complete. Ask your administrator to enable WSL 2 and virtualization.')
    raise ValueError('WSL setup ran. Restart Windows and rerun the same Sky installer to continue.')


def windows(approved):
    from oci_windows import discover_docker, docker_desktop_locations

    apps = [root/'Docker Desktop.exe' for root in docker_desktop_locations()]
    # A supported custom installation can expose its CLI in PATH only.
    try:
        apps.append(discover_docker().parents[2]/'Docker Desktop.exe')
    except (OSError, ValueError):
        pass
    app = next((path for path in apps if path.is_file()), None)
    if app is None:
        version = sys.getwindowsversion()
        if version.product_type != 1 or version.build < 19045:
            raise ValueError('Automatic Docker Desktop setup requires a supported Windows 10/11 client with WSL 2.')
        confirm('Sky will install Docker Desktop for this user. Windows may require an administrator to enable WSL 2.',
                approved)
        if not os.environ.get('LOCALAPPDATA'):
            raise ValueError('Windows did not expose a local per-user application directory.')
        windows_prepare_wsl()
        with tempfile.TemporaryDirectory(prefix='sky-docker-') as temp:
            installer = desktop_download(Path(temp), 'Docker Desktop Installer.exe')
            run_step([str(installer), 'install', '--user', '--backend=wsl-2', '--quiet'],
                     'Installing Docker Desktop')
        local = os.environ.get('LOCALAPPDATA')
        if not local or not Path(local).is_absolute():
            raise ValueError('Windows did not expose a local per-user application directory.')
        app = Path(local)/'Programs/DockerDesktop/Docker Desktop.exe'
        if not app.is_file():
            raise ValueError('Docker Desktop installer finished, but the per-user application was not found.')
    progress('Opening Docker Desktop. Confirm its license and any first-run prompts.')
    subprocess.Popen([str(app)], stdin=subprocess.DEVNULL)
    await_engine()


def linux_release(path=Path('/etc/os-release')):
    values = {}
    for line in path.read_text().splitlines():
        name, sep, value = line.partition('=')
        if sep and name in {'ID', 'VERSION_CODENAME', 'UBUNTU_CODENAME'}:
            fields = shlex.split(value, comments=True)
            if len(fields) == 1:
                values[name] = fields[0]
    distro = values.get('ID')
    codename = values.get('UBUNTU_CODENAME') if distro == 'ubuntu' else None
    codename = codename or values.get('VERSION_CODENAME', '')
    if distro not in {'ubuntu', 'debian'} or not re.fullmatch(r'[a-z][a-z0-9-]*', codename):
        raise ValueError('Docker auto-install on Linux supports Ubuntu and Debian x64. '
                         'On other distributions, install and start a compatible local Docker Engine.')
    return distro, codename


def install_linux_docker():
    distro, codename = linux_release()
    arch = subprocess.check_output(['/usr/bin/dpkg', '--print-architecture'], text=True).strip()
    if arch != 'amd64':
        raise ValueError('Sky requires a Linux x64 installation')
    # Reuse a pre-existing vendor repo. Do not overwrite its key, remove packages or create a competing source.
    source_files = [Path('/etc/apt/sources.list'), *Path('/etc/apt/sources.list.d').glob('*.list'),
                    *Path('/etc/apt/sources.list.d').glob('*.sources')]
    existing_source = any(file.is_file() and 'https://download.docker.com/' in file.read_text()
                          for file in source_files)
    if not existing_source:
        with tempfile.TemporaryDirectory(prefix='sky-docker-') as temp:
            directory = Path(temp)
            key = directory/'docker.asc'
            source = directory/'docker.sources'
            origin = f'https://download.docker.com/linux/{distro}'
            trusted_download(origin+'/gpg', key, DOCKER_APT_KEY_SHA256, max_bytes=1024**2)
            source.write_text(f'Types: deb\nURIs: {origin}\nSuites: {codename}\nComponents: stable\n'
                              'Architectures: amd64\nSigned-By: /etc/apt/keyrings/sky-docker.asc\n')
            run_step(['/usr/bin/sudo', '/usr/bin/install', '-d', '-m', '0755', '/etc/apt/keyrings'],
                     'Preparing the Docker apt keyring')
            for path, dst in [(key, '/etc/apt/keyrings/sky-docker.asc'),
                              (source, '/etc/apt/sources.list.d/sky-docker.sources')]:
                if Path(dst).exists() and Path(dst).read_bytes() != path.read_bytes():
                    raise ValueError('Existing Docker apt configuration differs: '+dst)
                run_step(['/usr/bin/sudo', '/usr/bin/install', '-m', '0644', str(path), dst],
                         'Configuring the signed Docker apt repository')
    run_step(['/usr/bin/sudo', '/usr/bin/apt-get', 'update'], 'Updating apt package metadata')
    run_step(['/usr/bin/sudo', '/usr/bin/apt-get', 'install', '-y', '--no-remove',
              'docker-ce', 'docker-ce-cli', 'containerd.io'], 'Installing Docker Engine')


def linux(approved):
    from oci_linux import DAEMON, DOCKER

    socket = Path(DAEMON.removeprefix('unix://'))
    if socket.exists():
        if not Path(DOCKER).is_file() or os.access(socket, os.R_OK | os.W_OK):
            raise ValueError('The local Docker socket exists but the Linux daemon did not answer. Check Docker Engine.')
    elif not Path(DOCKER).is_file():
        linux_release()
        confirm('Sky will install Docker Engine from the signed Docker apt repository using sudo.', approved)
        install_linux_docker()
    else:
        confirm('Sky will start the existing Docker Engine using sudo.', approved)
    if not socket.exists():
        run_step(['/usr/bin/sudo', '/usr/bin/systemctl', 'start', 'docker'], 'Starting Docker Engine')
    if engine_ready():
        return
    if not socket.exists() or os.access(socket, os.R_OK | os.W_OK):
        raise ValueError('Docker Engine did not answer on its local socket. Check systemctl status docker.')
    import grp
    import pwd

    user = pwd.getpwuid(os.getuid()).pw_name
    group = grp.getgrnam('docker')
    if socket.stat().st_gid != group.gr_gid:
        raise ValueError('The local Docker socket uses a custom group. Ask its administrator for access.')
    if user not in group.gr_mem and group.gr_gid != os.getgid():
        # This is a separate privilege: Docker group membership conveys root-equivalent access.
        confirm('Grant your account Docker access? Membership in the docker group is equivalent to root access.',
                approved=False)
        run_step(['/usr/bin/sudo', '/usr/sbin/usermod', '-aG', 'docker', user], 'Granting Docker access')
    raise ValueError('Sign out and back in to refresh Docker group membership, then rerun the same Sky installer.')


def ensure(approved):
    if engine_ready():
        return 'existing'
    handlers = {'darwin': macos, 'win32': windows, 'linux': linux}
    handler = handlers.get(sys.platform)
    if handler is None:
        raise ValueError('Unsupported system for automatic Docker setup')
    handler(approved)
    if not engine_ready():
        raise ValueError('The local Linux container engine did not pass the final readiness check.')
    return 'prepared'
