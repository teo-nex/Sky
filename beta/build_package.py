#!/usr/bin/env python3
"""Package an already built native binary. Never downloads dependencies or keys."""
import argparse,gzip,hashlib,io,json,os,shutil,struct,subprocess,tarfile,tempfile,tomllib,zipfile
from pathlib import Path
FEATURES='study-source-prefill,study-identity-home-stability,study-fused-verify,study-post-write-receipt,study-stream-budget,study-batch-complete,study-denied-read-recovery,study-json-recovery,study-parent-feedback,study-atomic-edits'
PROFILES={'beta':FEATURES,'research':FEATURES+',study-public-inputs'}
ROOT=Path(__file__).resolve().parent.parent
NATIVE_VERSION=tomllib.loads((ROOT/'crates/sky/Cargo.toml').read_text())['package']['version']
VERSION='0.1.0-beta.4.7'
INSTALLERS={
    'windows-x86_64':'Install Sky.cmd',
    'macos-arm64':'Install Sky.command',
    'macos-x86_64':'Install Sky.command',
    'linux-x86_64':'install-sky.sh',
}
# Astral CPython 3.12.16, release 20261110, install_only_stripped assets.
PYTHON_ARCHIVE_SHA256={
    'macos-arm64':'2f11b8aa3726bdbd87dd9eb76568412faddf4f47e26913fa45d6a2e424972acd',
    'windows-x86_64':'355ee61b8207b91574491b1c6dc9b0ebb4408fc56bfafe498f3ef439314b52dc',
    'linux-x86_64':'6a9e62dad033790aef722dbd370e0ce76ce17b73627ba3ae679f537049350b39',
}
# The installed interpreter runs Sky only. Project tooling lives in the worker image.
WINDOWS_UNUSED_PYTHON = {
    'tcl', 'include', 'libs', 'Scripts', 'pythonw.exe',
    'Lib/idlelib', 'Lib/tkinter', 'Lib/turtledemo', 'Lib/ensurepip',
    'Lib/site-packages/pip',
    'DLLs/_tkinter.pyd', 'DLLs/tcl86t.dll', 'DLLs/tk86t.dll',
}

def portable_runtime_entry(name, windows):
    if name.startswith('python/share/terminfo/'):
        return False
    if not windows:
        return True
    relative = name.removeprefix('python/')
    if any(relative == path or relative.startswith(path + '/') for path in WINDOWS_UNUSED_PYTHON):
        return False
    parts = relative.split('/')
    return not (parts[:2] == ['Lib', 'site-packages'] and len(parts) >= 3
                and parts[2].startswith('pip-') and parts[2].endswith('.dist-info'))

def sha(p):return hashlib.sha256(p.read_bytes()).hexdigest()

def posix_launcher(macos):
    script = ('#!/bin/sh\nset -eu\n'
              'here=$(CDPATH= cd -- "$(dirname "$0")" && pwd -P)\n')
    if macos:
        script += (
            'python="$here/python/bin/python3"\n'
            'printf "%s\\n" "Checking bundled Python: $python" >&2\n'
            'if "$python" -I -B --version >/dev/null; then :; else\n'
            '    status=$?\n'
            '    printf "%s\\n" "Bundled Python could not start (exit $status): $python" >&2\n'
            '    printf "%s\\n" "Check System Settings > Privacy & Security for a macOS block before retrying this verified package." >&2\n'
            '    exit "$status"\n'
            'fi\n'
        )
    return script + 'exec "$here/python/bin/python3" -I -B "$here/install.py" --onboard "$@"\n'


def add_installer(package, platform, python_runtime):
    windows = platform.startswith('windows')
    interpreter = 'python.exe' if windows else 'bin/python3'
    if platform not in PYTHON_ARCHIVE_SHA256 or sha(python_runtime) != PYTHON_ARCHIVE_SHA256[platform]:
        raise ValueError('Standalone Python archive does not match the pinned platform asset')
    with tempfile.TemporaryDirectory(dir=package.parent) as directory:
        with tarfile.open(python_runtime) as archive:
            # Standalone Linux also ships terminal definitions with case-sensitive
            # aliases. Sky has no curses UI and the package may be built on macOS.
            entries = [member for member in archive.getmembers()
                       if portable_runtime_entry(member.name, windows)]
            archive.extractall(directory, members=entries, filter='data')
        runtime = Path(directory)/'python'
        if not (runtime/interpreter).is_file():
            raise ValueError('Standalone Python archive does not contain the interpreter')
        for path in runtime.rglob('*'):
            if path.is_symlink() and (not path.resolve(strict=True).is_relative_to(runtime) or path.is_dir()):
                raise ValueError('Standalone Python has a link outside the portable file layout')
        bundled = package/'python'
        shutil.copytree(runtime, bundled, ignore=shutil.ignore_patterns('__pycache__'))
        if platform == 'linux-x86_64':
            # copytree follows the upstream aliases. Keep Sky's interpreter and the
            # versioned shared library as regular files in the verified package.
            aliases = {'bin/python': 'bin/python3', 'bin/python3.12': 'bin/python3',
                       'lib/libpython3.12.so': 'lib/libpython3.12.so.1.0'}
            for alias, retained in aliases.items():
                duplicate = bundled/alias
                if duplicate.is_file() and sha(duplicate) == sha(bundled/retained):
                    duplicate.unlink()
    launcher = package/INSTALLERS[platform]
    if windows:
        launcher.write_bytes(
            b'@echo off\r\nsetlocal\r\n'
            b'"%~dp0python\x5cpython.exe" -I -B "%~dp0install.py" --onboard %*\r\n'
            b'set "SKY_RESULT=%errorlevel%"\r\n'
            b'if "%~1"=="" pause\r\nexit /b %SKY_RESULT%\r\n'
        )
    else:
        launcher.write_text(posix_launcher(platform.startswith('macos')), encoding='utf-8')
        launcher.chmod(0o755)

def build(binary,platform,out,profile='beta',python_runtime=None):
    data = binary.read_bytes()
    found = [name for name in PROFILES if f'sky::public-input-profile::{name}::v1'.encode() in data]
    if found != [profile]:
        raise ValueError(f'Native binary profile mismatch; build with --features {PROFILES[profile]}')
    if b'sky::parent-feedback::v1' not in data:
        raise ValueError('Native binary is missing the parent feedback feature')
    runtime = ROOT / 'beta/runtime'
    runtime_pins = json.loads((runtime / 'PINS.json').read_text())
    for name, expected in runtime_pins.items():
        if sha(runtime / name) != expected or expected.encode('ascii') not in data:
            raise ValueError(f'Runtime pin mismatch for {name}. Build the native binary from this source tree.')
    out.mkdir(exist_ok=False,parents=False)
    suffix='-research' if profile=='research' else ''
    p=out/('sky-'+VERSION+suffix+'-'+platform);p.mkdir();(p/'bin').mkdir()
    if platform.startswith('windows') and data[:2]!=b'MZ':raise ValueError('Expected native PE executable')
    if platform.startswith('linux') and data[:4]!=b'\x7fELF':raise ValueError('Expected native ELF executable')
    if platform.startswith('macos'):
        expected=0x0100000c if platform=='macos-arm64' else 0x01000007
        if len(data)<32 or data[:4]!=b'\xcf\xfa\xed\xfe' or struct.unpack_from('<I',data,4)[0]!=expected:
            raise ValueError('Expected native Mach-O executable for '+platform)
    for n in ['sky.py','agent.py','onboarding.py','benchmark.py','file_updates.py','install.py','engine_install.py','prepare_image.py','chatgpt_auth.py','chatgpt_provider.py','custom_provider.py','provider_error.py',
              'README.en.md','README.ru.md','AGENT-FIRST.en.md','AGENT-FIRST.ru.md','CHATGPT-INSTALL.md']:
        shutil.copyfile(ROOT/'beta'/n,p/n)
    for n in ['runtime','example','images']:shutil.copytree(ROOT/'beta'/n,p/n,ignore=shutil.ignore_patterns('__pycache__'))
    shutil.copyfile(ROOT/'LICENSE',p/'LICENSE')
    core=p/'bin'/('sky-core.exe' if platform.startswith('windows') else 'sky-core');core.write_bytes(data);core.chmod(0o755)
    if python_runtime is not None:
        add_installer(p,platform,python_runtime)
    source={f.relative_to(ROOT).as_posix():sha(f) for f in sorted((ROOT/'crates/sky/src').glob('*.rs'))}
    source.update({n:sha(ROOT/n) for n in ['crates/sky/Cargo.toml','crates/sky/Cargo.lock','crates/sky/src/study_public_inputs.tsv']})
    exported=None
    if (ROOT/'.git').exists():
        revision=subprocess.check_output(['git','rev-parse','HEAD'],cwd=ROOT,text=True).strip()
        dirty=bool(subprocess.check_output(['git','status','--porcelain','--untracked-files=all','--','beta','crates/sky'],cwd=ROOT,text=True).strip())
    else:
        # Owned remote builds consume a SHA-pinned git archive, not a mutable clone.
        exported=json.loads((ROOT/'SOURCE-REVISION.json').read_text())
        revision=exported['source_commit']
        if len(revision)!=40 or any(c not in '0123456789abcdef' for c in revision):raise ValueError('Invalid exported commit')
        required={p.relative_to(ROOT).as_posix() for p in (ROOT/'beta').rglob('*') if p.is_file()}
        required.update(source)
        required.add('LICENSE')
        if not required.issubset(exported['files']):raise ValueError('Incomplete exported source pins')
        for name,expected in exported['files'].items():
            relative=Path(name)
            if relative.is_absolute() or '..' in relative.parts or sha(ROOT/relative)!=expected:raise ValueError('Exported source changed')
        dirty=None  # No Git index in an export; do not invent a clean Git result.
    (p/'SOURCE.json').write_text(json.dumps({'repository':'https://github.com/teo-nex/Sky','base_release_tag':'v0.1.0-beta.3-rc.2+study.2','historical_source_commit':'1580be60fe531f78505fc2e1447b803be4fffb66','worker_fix_source_commit':'31b5fffa089996d6652b9885508d55f0b0fae2ea','build_profile':profile,'package_version_tag':'v'+VERSION,'source_commit':revision,'source_dirty':dirty,'source_export_verified':exported is not None,'source_export_archive_sha256':None if exported is None else exported['archive_sha256'],'adapter_version':VERSION,'features':PROFILES[profile],'native_version':NATIVE_VERSION,'native_binary_sha256':sha(core),'native_sources':source,'runtime_pins':runtime_pins},indent=2)+'\n')
    files={f.relative_to(p).as_posix():sha(f) for f in sorted(p.rglob('*')) if f.is_file()}
    executables=[f.relative_to(p).as_posix() for f in sorted(p.rglob('*'))
                 if f.is_file() and f.stat().st_mode & 0o111]
    (p/'MANIFEST.json').write_text(json.dumps({'version':VERSION,'profile':profile,'platform':platform,
                                            'files':files,'executables':executables},indent=2)+'\n')
    def mode(f):
        return 0o755 if f.stat().st_mode & 0o111 else 0o644
    if platform.startswith('windows'):
        archive=out/(p.name+'.zip')
        with zipfile.ZipFile(archive,'x',compression=zipfile.ZIP_DEFLATED) as z:
            for f in sorted(p.rglob('*')):
                if f.is_file():
                    info=zipfile.ZipInfo(p.name+'/'+f.relative_to(p).as_posix(),date_time=(2026,11,2,0,0,0));info.compress_type=zipfile.ZIP_DEFLATED;info.external_attr=(0o100000 | mode(f))<<16;z.writestr(info,f.read_bytes())
    else:
        archive=out/(p.name+'.tar.gz')
        with archive.open('xb') as raw,gzip.GzipFile(fileobj=raw,mode='wb',mtime=0,filename='') as gz,tarfile.open(fileobj=gz,mode='w') as t:
            for f in sorted(p.rglob('*')):
                if f.is_file():
                    info=tarfile.TarInfo(p.name+'/'+f.relative_to(p).as_posix());b=f.read_bytes();info.size=len(b);info.mode=mode(f);info.mtime=0;t.addfile(info,io.BytesIO(b))
    return {'archive':str(archive),'sha256':sha(archive),'files':len(files),'binary_sha256':sha(core)}
if __name__=='__main__':
    a=argparse.ArgumentParser()
    a.add_argument('--profile',choices=PROFILES,default='beta')
    a.add_argument('--print-features',action='store_true')
    a.add_argument('--binary',type=Path)
    a.add_argument('--platform',choices=['windows-x86_64','linux-x86_64','macos-arm64','macos-x86_64'])
    a.add_argument('--output',type=Path)
    a.add_argument('--python-runtime',type=Path,help='Pinned standalone Python .tar.gz for a self-contained installer')
    v=a.parse_args()
    if v.print_features:
        print(PROFILES[v.profile])
    elif not (v.binary and v.platform and v.output):
        a.error('--binary, --platform and --output are required when packaging')
    else:
        print(json.dumps(build(v.binary,v.platform,v.output,v.profile,v.python_runtime)))
