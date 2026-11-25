"""Stage complete files next to their destination before publishing them."""
import os
import subprocess
import tempfile
from pathlib import Path


def mkdir_private(path):
    path.mkdir(mode=0o700)
    if os.name != 'nt':
        return
    try:
        identity = subprocess.check_output(
            ['whoami.exe', '/user', '/fo', 'csv', '/nh'], timeout=10
        )
        sid = identity.strip().rsplit(b',', 1)[-1].strip(b'"').decode('ascii')
        if not sid.startswith('S-1-') or not sid[4:].replace('-', '').isdigit():
            raise ValueError('Cannot resolve the Windows account SID')
        # An elevated process can create a directory owned by Administrators.
        # Explicitly grant its user SID so the same account can use Sky unelevated.
        subprocess.run(['icacls.exe', str(path), '/inheritance:r', '/grant:r',
                        '*'+sid+':(OI)(CI)F', '/Q'], check=True, capture_output=True, timeout=10)
    except BaseException:
        path.rmdir()
        raise


def stage(target, data, mode=0o600):
    fd, name = tempfile.mkstemp(prefix='.sky-stage-', dir=target.parent)
    temporary = Path(name)
    try:
        with os.fdopen(fd, 'wb') as stream:
            stream.write(data)
        if os.name != 'nt':
            temporary.chmod(mode)
        return temporary
    except BaseException:
        temporary.unlink()
        raise


def publish_new(temporary, target):
    """Publish without overwriting an existing path, including a dangling link."""
    if os.name == 'nt':
        os.rename(temporary, target)
    else:
        os.link(temporary, target)


def write_new(target, data, mode=0o600):
    temporary = stage(target, data, mode)
    try:
        publish_new(temporary, target)
    finally:
        temporary.unlink(missing_ok=True)


def exclusive_lock(path):
    """One owner per stable path, with release on process exit."""
    from general_project import canonical

    canonical(path, existing=False)
    flags = os.O_RDWR | os.O_CREAT | getattr(os, 'O_NOFOLLOW', 0) | getattr(os, 'O_BINARY', 0)
    fd = os.open(path, flags, 0o600)
    try:
        if os.name == 'nt':
            import msvcrt

            msvcrt.locking(fd, msvcrt.LK_NBLCK, 1)
        else:
            import fcntl

            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        return os.fdopen(fd, 'r+b')
    except BaseException:
        os.close(fd)
        raise
