#!/usr/bin/env python3
"""Sky closed beta: explicit project scope, native core, networkless Python checks.
SPDX-License-Identifier: MPL-2.0
"""
from __future__ import annotations
import argparse, hashlib, json, os, re, shlex, shutil, subprocess, sys, time, uuid
from pathlib import Path

VERSION='0.1.0-beta.1'
sys.dont_write_bytecode=True
BASE=Path(__file__).resolve().parent
sys.path.insert(0,str(BASE/'runtime'))
IMAGE='python@sha256:47f36929d95852c8aa959380eeeea761ba7411ebe793d090da4cd518ac3af237'
def save(path,value):
    path=Path(path)
    with path.open('x',encoding='utf-8') as f:json.dump(value,f,ensure_ascii=False,indent=2);f.write('\n')
    if os.name!='nt':path.chmod(0o600)
def read(path):return json.loads(Path(path).read_text(encoding='utf-8'))
def digest(path):return hashlib.sha256(Path(path).read_bytes()).hexdigest()
def core():return BASE/'bin'/('sky-core.exe' if os.name=='nt' else 'sky-core')
def verify():
    manifest=read(BASE/'MANIFEST.json')
    for name,sha in manifest['files'].items():
        p=BASE/name
        if Path(name).is_absolute() or '..' in Path(name).parts or not p.resolve().is_relative_to(BASE) or p.is_symlink() or not p.is_file() or p.stat().st_nlink!=1 or digest(p)!=sha:raise ValueError('Package integrity failed: '+name)
    return manifest
def docker(*args):
    executable=shutil.which('docker')
    if not executable and os.name=='nt':executable=r'C:\Program Files\Docker\Docker\resources\bin\docker.exe'
    if not executable or not Path(executable).is_file():raise ValueError('Docker is required. Install/start Docker separately, then run setup again.')
    return subprocess.run([executable,*args],capture_output=True,text=True,timeout=90)
def setup(a):
    verify()
    if (BASE/'config.json').exists():raise ValueError('Already configured; use a fresh installation to change the beta configuration.')
    if not re.fullmatch(r'http://127\.0\.0\.1:[1-9][0-9]{0,4}/v1',a.base_url) or not 1<=int(a.base_url.split(':')[-1].split('/')[0])<=65535:raise ValueError('Use a local OpenAI-compatible HTTP gateway: http://127.0.0.1:PORT/v1')
    if not re.fullmatch(r'[A-Z][A-Z0-9_]{0,63}',a.key_env):raise ValueError('Invalid API-key environment variable name')
    r=docker('image','inspect',IMAGE)
    if r.returncode and a.pull_image:
        r=docker('pull','--platform','linux/amd64',IMAGE)
        if r.returncode:raise ValueError('Pinned image pull failed; check Docker/registry access.')
        r=docker('image','inspect',IMAGE)
    if r.returncode:raise ValueError('Pinned Python image is missing. Re-run setup with --pull-image to download it.')
    image=json.loads(r.stdout)[0]
    if image['Architecture']!='amd64' or image['Os']!='linux' or image['Config'].get('Volumes'):raise ValueError('Expected volume-free linux/amd64 Python image')
    (BASE/'runs').mkdir(mode=0o700)
    profile={'schema':1,'experiment':'sky-closed-beta','image':('docker.io/library/'+IMAGE if os.name=='nt' else IMAGE),'image_id':image['Id'],
             'architecture':'amd64','os':'linux','image_env':image['Config']['Env'],'uid':1000,'gid':1000,'allowed_workspace_root':str(BASE/'runs')}
    if os.name!='nt':
        candidates=[n for n in image.get('RepoDigests',[]) if n.endswith(IMAGE.split('@')[1])]
        if not candidates:raise ValueError('Pinned repository digest is absent from local image metadata')
        profile['image']=candidates[0]
    save(BASE/'runtime/profile.json',profile)
    (BASE/'runtime/python.path').write_text(str(Path(sys.executable).resolve())+'\n',encoding='utf-8')
    if os.name!='nt':(BASE/'runtime/python.path').chmod(0o600)
    save(BASE/'config.json',{'base_url':a.base_url,'model':a.model,'api_key_env':a.key_env,'max_output_tokens':12000,'reasoning_effort':'high',
         'economy':{'selective_inputs':True,'prefill_sources':False,'prefill_references':False}})
    print(json.dumps({'ok':True,'version':VERSION,'configured':True,'image':IMAGE,'credentials_saved':False}))
def doctor(a):
    verify();config=read(BASE/'config.json')
    from oci_environment import OCIEnvironment
    run=BASE/'runs'/('doctor-'+uuid.uuid4().hex);run.mkdir(mode=0o700);project=run/'project';project.mkdir()
    (project/'probe.py').write_text("print('SKY_OCI_OK')\n")
    env=None
    try:
        env=OCIEnvironment(project,run/'oci',profile=BASE/'runtime/profile.json',readonly=True,root_seconds=60)
        result=env.execute_argv(['python3','-I','-B','-c',"print('SKY_OCI_OK')"],timeout=30)
        if result['returncode']!=0 or 'SKY_OCI_OK' not in result['output'] or not env.scope_valid:raise ValueError('OCI self-test failed')
    finally:
        if env:env.close()
    out={'ok':True,'version':VERSION,'native_core':subprocess.check_output([str(core()),'--version'],encoding='utf-8').strip(),
         'oci':'networkless Linux container','model':config['model'],'key_available':bool(os.environ.get(config['api_key_env'])),
         'model_calls':0,'container_cleanup_verified':True}
    save(run/'RESULT.json',out);print(json.dumps(out))
def selected(project):
    from general_project import relative
    files={}
    for p in sorted(project.rglob('*')):
        parts=p.relative_to(project).parts
        if any(n.startswith('.') or n in {'__pycache__','node_modules','target','private','secrets','credentials','reference'} for n in parts):continue
        if p.is_symlink() or getattr(p.lstat(),'st_file_attributes',0)&0x400:raise ValueError('Symlinks/reparse points are not supported: '+str(p))
        if p.is_dir():continue
        name=relative(p.relative_to(project).as_posix())
        if not p.is_file() or p.stat().st_nlink!=1:raise ValueError('Only ordinary single-link project files are supported')
        files[name]=p
    if not files or len(files)>128 or sum(p.stat().st_size for p in files.values())>4194304 or any(p.stat().st_size>2097152 for p in files.values()):raise ValueError('Beta limit: 1–128 files, 2 MiB/file, 4 MiB total')
    return files
def verified(response):
    turns=response.get('turns') or []
    if response.get('error') or not turns:return False
    last=turns[-1];calls=last.get('tool_calls') or [];results=last.get('tool_results') or []
    return (last.get('error') is None and bool(calls) and len(calls)==len(results)
            and all(r.get('ok') is True for r in results)
            and calls[-1].get('name')=='code_verify'
            and calls[-1].get('arguments',{}).get('complete') is True
            and results[-1].get('id')==calls[-1].get('id')
            and {r.get('id') for r in results[-1].get('checks',[])}=={'acceptance'}
            and all(r.get('passed') is True for r in results[-1]['checks']))

def run(a):
    verify();config=read(BASE/'config.json');project=Path(a.project).resolve(strict=True)
    if project==BASE or project.is_relative_to(BASE) or BASE.is_relative_to(project):raise ValueError('Project and installation must be disjoint')
    if shutil.disk_usage(BASE).free<5*1024**3:raise ValueError('At least 5 GiB free disk space is required')
    files=selected(project);writable=sorted(set(a.write))
    from general_project import relative
    if not writable or any(relative(n) not in files for n in writable):raise ValueError('--write must name existing selected files')
    command=shlex.split(a.check)
    if not command or command[0] not in ('python','python3'):raise ValueError('This beta supports Python checks only (python3 …)')
    command[0]='python3'
    check_code='import subprocess; subprocess.run('+repr(command)+',check=True)'
    if len(check_code)>3900:raise ValueError('Check command too long')
    run=BASE/'runs'/('run-'+uuid.uuid4().hex);run.mkdir(mode=0o700);public=run/'project';public.mkdir()
    baseline={n:digest(p) for n,p in files.items()}
    for n,p in files.items():
        d=public/n;d.parent.mkdir(parents=True,exist_ok=True);shutil.copyfile(p,d)
        if os.name!='nt':d.chmod(0o644)
    budget={'model_calls':32,'tool_calls':96,'seconds':600,'context_chars':192000}
    check={'id':'acceptance','argv':['python3','-I','-B','-c',check_code],'cwd':'.','timeout':60}
    goal=a.task+'\nRead selected files yourself. Only change: '+', '.join(writable)+'. Run the acceptance check and finish with code_verify complete=true.'
    draft={'schema_version':2,'task_id':'beta-project','goal':goal,'inputs':sorted(files),'scope':{'write':writable},'commands':['run_acceptance'],
           'checks':['acceptance'],'context':{'summary':'Read selected project files; do not preload source.'},'budgets':budget,
           'requirements':[{'text':a.task,'source':'user','checks':['acceptance']}]}
    operator={'read':sorted(files),'write':writable,'checks':[check],'commands':[check|{'id':'run_acceptance'}],'budgets':budget}
    save(run/'draft.json',draft);save(run/'operator.json',operator)
    seal=subprocess.run([str(core()),'contract','seal','--project',str(public),'--contract',str(run/'draft.json'),'--operator',str(run/'operator.json')],capture_output=True,encoding='utf-8',timeout=30)
    (run/'seal.stdout').write_text(seal.stdout);(run/'seal.stderr').write_text(seal.stderr)
    value=json.loads(seal.stdout)
    if seal.returncode or not value.get('ok'):raise ValueError('Contract seal failed; see '+str(run/'seal.stdout'))
    save(run/'task.contract',value['contract'])
    save(run/'request.json',{'messages':[{'role':'user','content':goal}],'limits':{'max_turns':32,'max_tool_calls':96,'max_context_bytes':192000},'timeout_ms':600000,'cancelled':False})
    bridge=None
    if a.stdio:
        from stdio_bridge import Bridge
        bridge=Bridge({'model':config['model']},sys.stdin.buffer,sys.stdout.buffer,run/'relay').start()
        config['base_url']=bridge.endpoint.removesuffix('/chat/completions');config['api_key_env']='SKY_EPHEMERAL_KEY';os.environ['SKY_EPHEMERAL_KEY']=bridge.token
    elif not os.environ.get(config['api_key_env']):raise ValueError('Missing '+config['api_key_env']+' in environment; credentials are never saved by Sky')
    save(run/'config.json',config)
    cmd=[str(core()),'model','--contract',str(run/'task.contract'),'--project',str(public),'--operator',str(run/'operator.json'),'--state',str(run/'state'),'--config',str(run/'config.json'),'--request',str(run/'request.json')]
    started=time.monotonic();proc=None
    try:
        with (run/'stdout.json').open('xb') as out,(run/'stderr.log').open('xb') as err:
            proc=subprocess.Popen(cmd,stdout=out,stderr=err)
            try:rc=proc.wait(timeout=630)
            except (KeyboardInterrupt,subprocess.TimeoutExpired):
                cancel=run/'state/cancel'
                if cancel.is_file():cancel.write_bytes(b'1')
                try:proc.wait(timeout=25)
                except subprocess.TimeoutExpired:proc.terminate();proc.wait(timeout=20)
                raise ValueError('Run cancelled/timed out; partial artifacts retained at '+str(run))
        response=read(run/'stdout.json');candidate=run/'state/prepared/workspace';ok=rc==0 and verified(response)
        if ok:
            if set(selected(candidate))!=set(files):raise ValueError('Candidate file set changed')
            if any(digest(candidate/n)!=sha for n,sha in baseline.items() if n not in writable):raise ValueError('Candidate changed read-only inputs')
        applied=False
        if ok and a.apply:
            current=selected(project)
            if set(current)!=set(files) or any(digest(p)!=baseline[n] for n,p in current.items()):raise ValueError('Source project changed during run; refusing apply')
            backup=run/'originals';backup.mkdir()
            for n in writable:
                dest=backup/n;dest.parent.mkdir(parents=True,exist_ok=True);shutil.copyfile(project/n,dest)
            for n in writable:
                dest=project/n;stage=dest.with_name(dest.name+'.sky-'+uuid.uuid4().hex)
                try:
                    with stage.open('xb') as f:f.write((candidate/n).read_bytes())
                    shutil.copymode(dest,stage);os.replace(stage,dest)
                finally:
                    if stage.exists():stage.unlink()
            applied=True
        result={'ok':ok,'version':VERSION,'submitted':ok,'applied':applied,'candidate':str(candidate),'artifacts':str(run),'seconds':time.monotonic()-started,
                'error':response.get('error'),'model':config['model'],'source_changed_without_apply':False}
        save(run/'RESULT.json',result)
        if bridge:bridge.emit({'type':'result','result':result})
        else:print(json.dumps(result))
        return 0 if ok else 1
    finally:
        if bridge:bridge.close();os.environ.pop('SKY_EPHEMERAL_KEY',None)
def uninstall(a):
    if not a.yes:raise ValueError('Use uninstall --yes [--purge] after saving any run artifacts')
    manifest=verify();install=read(BASE/'INSTALL.json')
    if install['prefix']!=str(BASE) or BASE==Path.home() or len(BASE.parts)<3:raise ValueError('Invalid installation ownership marker')
    allowed=set(manifest['files'])|{'MANIFEST.json','INSTALL.json','config.json','runtime/profile.json','runtime/python.path'}
    unexpected=[p.relative_to(BASE).as_posix() for p in BASE.rglob('*') if p.is_file() and p.relative_to(BASE).as_posix() not in allowed and 'runs' not in p.relative_to(BASE).parts]
    if unexpected:raise ValueError('Unrecognized files prevent uninstall: '+repr(unexpected[:5]))
    runs=BASE/'runs'
    if runs.exists() and any(runs.iterdir()) and not a.purge:raise ValueError('Run artifacts exist. Archive them, then use uninstall --yes --purge.')
    shutil.rmtree(BASE);print(json.dumps({'ok':True,'removed':str(BASE),'global_settings_changed':False}))
def main():
    p=argparse.ArgumentParser(description='Sky closed beta — bounded Python project work. Docker + Python 3.11+ required.');p.add_argument('--version',action='version',version=VERSION)
    sub=p.add_subparsers(dest='command',required=True)
    s=sub.add_parser('setup');s.add_argument('--base-url',default='http://127.0.0.1:20128/v1');s.add_argument('--model',required=True);s.add_argument('--key-env',default='SKY_API_KEY');s.add_argument('--pull-image',action='store_true')
    sub.add_parser('doctor')
    r=sub.add_parser('run');r.add_argument('--project',required=True);r.add_argument('--task',required=True);r.add_argument('--write',action='append',required=True);r.add_argument('--check',required=True);r.add_argument('--apply',action='store_true');r.add_argument('--stdio',action='store_true',help='Use framed SSH stdio relay; gateway key stays on the parent')
    u=sub.add_parser('uninstall');u.add_argument('--yes',action='store_true');u.add_argument('--purge',action='store_true')
    a=p.parse_args()
    try:return {'setup':setup,'doctor':doctor,'run':run,'uninstall':uninstall}[a.command](a) or 0
    except (ValueError,OSError,RuntimeError,subprocess.SubprocessError) as e:
        print(json.dumps({'ok':False,'error':str(e),'next_step':'Run doctor; include run RESULT.json/stderr.log in a private bug report. Never attach keys.'}),file=sys.stderr);return 2
if __name__=='__main__':sys.exit(main())
