#!/usr/bin/env python3
"""Install a verified beta package into a new owned directory; no elevation/PATH edits."""
import argparse,hashlib,json,os,platform,shutil,subprocess,sys,uuid
from pathlib import Path
def install(source,prefix):
    source=source.resolve();prefix=prefix.absolute()
    if sys.version_info<(3,11):raise ValueError('Python 3.11+ required')
    if prefix.exists() or prefix.is_symlink():raise ValueError('Choose a NEW installation directory')
    if prefix.parent.resolve()!=prefix.parent:raise ValueError('Installation parent must not be a symlink')
    manifest=json.loads((source/'MANIFEST.json').read_text())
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
            if os.name!='nt':dest.chmod(0o700 if n.startswith('bin/') else 0o600)
        if os.name=='nt':
            subprocess.run(['icacls',str(stage/'runtime'),'/inheritance:r','/grant:r',user+':(OI)(CI)F'],check=True,capture_output=True)
        (stage/'INSTALL.json').write_text(json.dumps({'prefix':str(prefix),'version':manifest['version'],'owned':True})+'\n')
        stage.rename(prefix)
    except BaseException:
        shutil.rmtree(stage,ignore_errors=True);raise
    print(json.dumps({'ok':True,'installed':str(prefix),'version':manifest['version'],'global_changes':False,'next':str(prefix/'sky.py')+' setup --model YOUR_MODEL'}))
if __name__=='__main__':
    p=argparse.ArgumentParser();p.add_argument('--prefix',required=True);a=p.parse_args()
    try:install(Path(__file__).resolve().parent,Path(a.prefix))
    except (ValueError,OSError,subprocess.SubprocessError) as e:print(str(e),file=sys.stderr);sys.exit(2)
