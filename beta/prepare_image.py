#!/usr/bin/env python3
"""Explicit, networked dependency preparation, before any model execution.

Only use on trusted repositories. Docker builds are not a secret detector or an
untrusted-code sandbox. The resulting immutable image is selected in sky setup.
"""
import argparse,hashlib,json,re,shutil,subprocess,sys
from pathlib import Path
ROOT=Path(__file__).resolve().parent
sys.path.insert(0,str(ROOT));sys.path.insert(0,str(ROOT/'runtime'))
from engine_install import local_engine_command, local_env
from sky import selected

def main(a):
    if not re.fullmatch(r'sky-[a-z0-9][a-z0-9_.-]*:[a-z0-9][a-z0-9_.-]*',a.tag):raise ValueError('Use an owned sky-NAME:VERSION tag')
    cli = local_engine_command()
    env = local_env()
    base=json.loads(subprocess.check_output([*cli,'image','inspect',a.base], env=env))[0]
    if len(base['Id'])==64:base['Id']='sha256:'+base['Id']
    import platform
    arch='arm64' if sys.platform=='darwin' and platform.machine().lower() in ('arm64','aarch64') else 'amd64'
    if base['Os']!='linux' or base['Architecture']!=arch or base['Config'].get('Volumes'):raise ValueError('Expected volume-free Linux '+arch+' toolchain image')
    # Pin an existing registry digest or create a unique owned base tag for a
    # local image ID. Mutable user-supplied tags are never accepted as pins.
    if not re.fullmatch(r'(?:[^\s]+@)?sha256:[a-f0-9]{64}',a.base):raise ValueError('--base must be an immutable digest or local image ID')
    out=Path(a.output).absolute();project=Path(a.project).resolve(strict=True)
    if out==project or out.is_relative_to(project) or project.is_relative_to(out):raise ValueError('Build output and project must be disjoint')
    files=selected(project);out.mkdir(mode=0o700,exist_ok=False);src=out/'source';src.mkdir()
    inputs={}
    for n,p in files.items():
        d=src/n;d.parent.mkdir(parents=True,exist_ok=True);shutil.copyfile(p,d);d.chmod(0o644);inputs[n]=hashlib.sha256(d.read_bytes()).hexdigest()
    ref=a.base
    if a.base.startswith('sha256:'):
        ref='sky-base:'+hashlib.sha256(str(out).encode()).hexdigest()[:24]
        subprocess.run([*cli,'tag',base['Id'],ref],check=True,env=env)
    lines=['FROM '+ref,'USER root','COPY source /opt/sky/dependency-source','WORKDIR /opt/sky/dependency-source']
    rows=[]
    if 'package.json' in files:
        lock='package-lock.json' if 'package-lock.json' in files else 'package.json'
        if lock=='package.json' and not a.allow_unlocked:raise ValueError('npm requires package-lock.json, or explicit --allow-unlocked (generated lock remains in image)')
        manifests = {n: inputs[n] for n in files if n in (lock, 'package.json') or n.endswith('/package.json')}
        workspace = 'workspaces' in json.loads((src/'package.json').read_bytes())
        for name in manifests:
            target = out/'node-manifests'/name
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(src/name, target)
        rows=[{'lockfile':lock,'sha256':inputs[lock],'directory':'project','manifests':manifests,'workspaces':workspace}]
        lines+=['COPY node-manifests /opt/sky/node-deps/project','WORKDIR /opt/sky/node-deps/project']
        install='npm ci' if lock=='package-lock.json' else 'npm install --package-lock=true'
        if a.legacy_peer_deps:install+=' --legacy-peer-deps'
        lines+=['RUN '+install+' --ignore-scripts --no-audit --no-fund','COPY node-manifest.json /opt/sky/node-deps/MANIFEST.json','WORKDIR /opt/sky/dependency-source']
    if 'Cargo.toml' in files:
        if 'Cargo.lock' not in files and not a.allow_unlocked:raise ValueError('Cargo requires Cargo.lock or explicit --allow-unlocked')
        lines+=['RUN CARGO_HOME=/opt/sky/cargo cargo fetch'+(' --locked' if 'Cargo.lock' in files else '')]
    if 'go.mod' in files:lines+=['RUN GOMODCACHE=/opt/sky/go-mod go mod download']
    if not any(n in files for n in ['package.json','Cargo.toml','go.mod']):raise ValueError('No supported root dependency manifest found; supply a custom pinned image instead')
    lines+=['WORKDIR /'];(out/'node-manifest.json').write_text(json.dumps(rows));(out/'Dockerfile').write_text('\n'.join(lines)+'\n')
    (out/'INPUTS.json').write_text(json.dumps({'base_id':base['Id'],'project_files':inputs,'allow_unlocked':a.allow_unlocked,'legacy_peer_deps':a.legacy_peer_deps},indent=2))
    with (out/'build.log').open('xb') as log:r=subprocess.run([*cli,'build','--tag',a.tag,str(out)],stdin=subprocess.DEVNULL,stdout=log,stderr=subprocess.STDOUT,env=env)
    if r.returncode:raise ValueError('Dependency build failed; inspect '+str(out/'build.log'))
    observed=json.loads(subprocess.check_output([*cli,'image','inspect',ref], env=env))[0]
    if observed['Id'].removeprefix('sha256:') != base['Id'].removeprefix('sha256:'):
        raise ValueError('Base image changed during build')
    im=json.loads(subprocess.check_output([*cli,'image','inspect',a.tag], env=env))[0]
    if len(im['Id'])==64:im['Id']='sha256:'+im['Id']
    if im['Config'].get('Volumes'):raise ValueError('Result has unsupported volumes')
    (out/'IMAGE.json').write_text(json.dumps(im,indent=2))
    print(json.dumps({'ok':True,'image':im['Id'],'base':base['Id'],'network_during_preparation':True,'model_calls':0,'evidence':str(out),'next':'sky.py setup --image '+im['Id']+' --model YOUR_MODEL'}))
if __name__=='__main__':
    p=argparse.ArgumentParser(description=__doc__);p.add_argument('--project',required=True);p.add_argument('--base',required=True);p.add_argument('--tag',required=True);p.add_argument('--output',required=True);p.add_argument('--allow-unlocked',action='store_true');p.add_argument('--legacy-peer-deps',action='store_true')
    try:main(p.parse_args())
    except (ValueError,OSError,subprocess.SubprocessError) as e:print(str(e),file=sys.stderr);sys.exit(2)
