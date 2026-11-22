"""Stage complete files next to their destination before publishing them."""
import os
import tempfile
from pathlib import Path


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
