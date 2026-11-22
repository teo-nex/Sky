#!/usr/bin/env python3
"""Sky closed beta: explicit project scope, native core, networkless repository checks.
SPDX-License-Identifier: MPL-2.0
"""
from __future__ import annotations
import argparse, hashlib, json, os, re, shlex, shutil, subprocess, sys, time, uuid
from pathlib import Path

VERSION='0.1.0-beta.3-rc.2+study.2'
REASONING_EFFORTS=('none','minimal','low','medium','high','xhigh','max')
sys.dont_write_bytecode=True
BASE=Path(__file__).resolve().parent
sys.path.insert(0,str(BASE/'runtime'))
sys.path.insert(0,str(BASE))
IMAGE=('python@sha256:281d39ff02e3b389401586134ff9e6572954687822a58055ec07a60ded4e0b7f' if sys.platform=='darwin' else
       'python@sha256:47f36929d95852c8aa959380eeeea761ba7411ebe793d090da4cd518ac3af237')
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
    if sys.platform=='darwin':
        from macos_engine import invoke
        return invoke(args)
    executable=shutil.which('docker')
    if not executable and os.name=='nt':executable=r'C:\Program Files\Docker\Docker\resources\bin\docker.exe'
    if not executable or not Path(executable).is_file():raise ValueError('Docker is required. Install/start Docker separately, then run setup again.')
    return subprocess.run([executable,*args],capture_output=True,text=True,timeout=90)
def model_config(a):
    effort=getattr(a,'reasoning_effort','high')
    if effort not in REASONING_EFFORTS:raise ValueError('Invalid reasoning effort')
    return {'base_url':a.base_url,'model':a.model,'api_key_env':a.key_env,'max_output_tokens':12000,'reasoning_effort':effort,
            'economy':{'selective_inputs':True,'prefill_sources':False,'prefill_references':False}}
def setup(a):
    verify()
    if (BASE/'config.json').exists():raise ValueError('Already configured; use a fresh installation to change the beta configuration.')
    config=model_config(a)
    if not re.fullmatch(r'http://127\.0\.0\.1:[1-9][0-9]{0,4}/v1',a.base_url) or not 1<=int(a.base_url.split(':')[-1].split('/')[0])<=65535:raise ValueError('Use a local OpenAI-compatible HTTP gateway: http://127.0.0.1:PORT/v1')
    if not re.fullmatch(r'[A-Z][A-Z0-9_]{0,63}',a.key_env):raise ValueError('Invalid API-key environment variable name')
    if not re.fullmatch(r'(?:sha256:[0-9a-f]{64}|[a-z0-9./:_-]+@sha256:[0-9a-f]{64})',a.image):raise ValueError('--image requires an exact image digest; mutable tags are forbidden')
    r=docker('image','inspect',a.image)
    if r.returncode and a.pull_image:
        from platform import machine
        target='linux/arm64' if sys.platform=='darwin' and machine().lower() in ('arm64','aarch64') else 'linux/amd64'
        r=docker('pull','--platform',target,a.image)
        if r.returncode:raise ValueError('Pinned image pull failed; check Docker/registry access.')
        r=docker('image','inspect',a.image)
    if r.returncode:raise ValueError('Pinned toolchain image is missing. Re-run setup with --pull-image to download it.')
    image=json.loads(r.stdout)[0]
    from platform import machine
    architecture='arm64' if sys.platform=='darwin' and machine().lower() in ('arm64','aarch64') else 'amd64'
    if image['Architecture']!=architecture or image['Os']!='linux' or image['Config'].get('Volumes'):raise ValueError('Expected volume-free linux/'+architecture+' toolchain image')
    (BASE/'runs').mkdir(mode=0o700)
    if sys.platform=='darwin':
        from image_profile_macos import make_profile
        from macos_engine import discover
        save(BASE/'runtime/engine.json',discover())
    else:
        from image_profile import make_profile
    profile=make_profile(image,BASE/'runs')
    save(BASE/'runtime/profile.json',profile)
    (BASE/'runtime/python.path').write_text(str(Path(sys.executable).resolve())+'\n',encoding='utf-8')
    if os.name!='nt':(BASE/'runtime/python.path').chmod(0o600)
    save(BASE/'config.json',config)
    print(json.dumps({'ok':True,'version':VERSION,'configured':True,'image':profile['image_id'],'credentials_saved':False}))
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
    from general_project import relative,excluded,canonical,MAX_FILES,MAX_FILE,MAX_TOTAL
    canonical(project);files={};total=0;folded=set()
    for root,dirs,names in os.walk(project,topdown=True,followlinks=False):
        for name in list(dirs):
            p=Path(root)/name
            if excluded(name):dirs.remove(name);continue
            canonical(p)
        dirs.sort()
        for name in sorted(names):
            if excluded(name):continue
            p=Path(root)/name;canonical(p);n=relative(p.relative_to(project).as_posix())
            if not p.is_file() or p.stat().st_nlink!=1:raise ValueError('Only ordinary single-link project files are supported')
            if n.casefold() in folded:raise ValueError('Case-colliding project paths')
            folded.add(n.casefold());total+=p.stat().st_size;files[n]=p
            if len(files)>MAX_FILES or total>MAX_TOTAL or p.stat().st_size>MAX_FILE:raise ValueError('Repository limit: 2048 files, 4 MiB/file, 32 MiB total')
    if not files:raise ValueError('No selected project files')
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

def run(a):
    verify();config=read(BASE/'config.json');project=Path(a.project).resolve(strict=True)
    if project==BASE or project.is_relative_to(BASE) or BASE.is_relative_to(project):raise ValueError('Project and installation must be disjoint')
    if shutil.disk_usage(BASE).free<5*1024**3:raise ValueError('At least 5 GiB free disk space is required')
    files=selected(project);writable=sorted(set(a.write+a.create));creates=set(a.create)
    from general_project import relative
    if not writable or len(writable)>256 or any(relative(n) not in files for n in a.write):raise ValueError('--write must name existing selected files (maximum 256 writable paths)')
    if any(relative(n) in files or (project/n).exists() or not (project/n).parent.is_dir() for n in creates):raise ValueError('--create must name absent files under existing project directories')
    if len(files)+len(creates)>2048:raise ValueError('New files exceed the repository file limit')
    task_file=getattr(a,'task_file',None)
    baseline={n:digest(p) for n,p in files.items()}
    if task_file is not None:
        goal=task_file_goal(task_file,project,baseline,writable)
        requirement=goal
    else:
        requirement=a.task
        goal = a.task + '\nRead selected files yourself. Only change: ' + ', '.join(writable) + '. ' + VERIFY_CANDIDATE
    from check_runner import parse_command,wrapper
    commands=[parse_command(text) for text in a.check]
    checks=[{'id':'acceptance' if len(commands)==1 else 'check'+str(i+1),'argv':wrapper(command),'cwd':'.','timeout':a.check_timeout} for i,command in enumerate(commands)]
    check_ids=[c['id'] for c in checks]
    run=BASE/'runs'/('run-'+uuid.uuid4().hex);run.mkdir(mode=0o700);public=run/'project';public.mkdir()
    for n,p in files.items():
        d=public/n;d.parent.mkdir(parents=True,exist_ok=True);shutil.copyfile(p,d)
        if os.name!='nt':d.chmod(0o644)
    budget={'model_calls':32,'tool_calls':96,'seconds':600,'context_chars':192000}
    if task_file is not None:
        if digest(public/task_file)!=baseline[task_file]:
            raise ValueError('Task file changed during snapshot')
        save(run/'TASK-INPUT.json',{'path':task_file,'sha256':baseline[task_file]})
    draft={'schema_version':2,'task_id':'beta-project','goal':goal,'inputs':sorted(files),'scope':{'write':writable},'commands':['run_'+c for c in check_ids],
           'checks':check_ids,'context':{'summary':'Read selected project files; do not preload source.'},'budgets':budget,
           'requirements':[{'text':requirement,'source':'user','checks':check_ids}]}
    operator={'read':sorted(files),'write':writable,'checks':checks,'commands':[c|{'id':'run_'+c['id']} for c in checks],'budgets':budget}
    save(run/'SELECTION.json',{'source':str(project),'selected_files':baseline,'checks':commands,'dependency_source':'operator-pinned image; offline at runtime','build_workspace':'disposable /scratch/check-project','preload_sources':False})
    save(run/'draft.json',draft);save(run/'operator.json',operator)
    seal=subprocess.run([str(core()),'contract','seal','--project',str(public),'--contract',str(run/'draft.json'),'--operator',str(run/'operator.json')],capture_output=True,encoding='utf-8',timeout=30)
    (run/'seal.stdout').write_text(seal.stdout);(run/'seal.stderr').write_text(seal.stderr)
    value=json.loads(seal.stdout)
    if seal.returncode or not value.get('ok'):raise ValueError('Contract seal failed; see '+str(run/'seal.stdout'))
    save(run/'task.contract',value['contract'])
    request={'messages':[{'role':'user','content':goal}],'limits':{'max_turns':32,'max_tool_calls':96,'max_context_bytes':192000},'timeout_ms':600000,'cancelled':False}
    if getattr(a,'parent_feedback_control',None):
        control=Path(a.parent_feedback_control).resolve(strict=True)
        if not control.is_relative_to(BASE/'runs') or control.is_symlink() or not control.is_dir():raise ValueError('Invalid parent feedback control directory')
        request['parent_feedback']=True
        save(control/'PARENT-CHANNEL.json',{'state':str(run/'state'),'run':str(run),'schema':1})
    save(run/'request.json',request)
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
            try:
                while proc.poll() is None:
                    if getattr(a,'cancel_file',None) and Path(a.cancel_file).exists():
                        raise KeyboardInterrupt
                    if time.monotonic()-started>630:raise subprocess.TimeoutExpired(cmd,630)
                    time.sleep(0.05)
                rc=proc.returncode
            except (KeyboardInterrupt,subprocess.TimeoutExpired):
                until=time.monotonic()+25
                while proc.poll() is None and time.monotonic()<until:
                    cancel=run/'state/cancel'
                    if cancel.is_file() and not cancel.is_symlink() and cancel.stat().st_nlink==1:cancel.write_bytes(b'1')
                    time.sleep(0.05)
                if proc.poll() is None:proc.terminate();proc.wait(timeout=20)
                raise ValueError('Run cancelled/timed out; partial artifacts retained at '+str(run))
        response=read(run/'stdout.json');candidate=run/'state/prepared/workspace';ok=rc==0 and verified(response,check_ids)
        if ok:
            if set(selected(candidate))!=set(files)|creates:raise ValueError('Candidate file set changed')
            if any(digest(candidate/n)!=sha for n,sha in baseline.items() if n not in writable):raise ValueError('Candidate changed read-only inputs')
        applied=False
        if ok and a.apply:
            current=selected(project)
            if set(current)!=set(files) or any(digest(p)!=baseline[n] for n,p in current.items()):raise ValueError('Source project changed during run; refusing apply')
            if any((project/n).exists() for n in creates):raise ValueError('New-file destination appeared during run; refusing apply')
            backup=run/'originals';backup.mkdir()
            save(backup/'CREATED.json',sorted(creates))
            for n in writable:
                if n in creates:continue
                dest=backup/n;dest.parent.mkdir(parents=True,exist_ok=True);shutil.copyfile(project/n,dest)
            for n in writable:
                dest=project/n;stage=dest.with_name(dest.name+'.sky-'+uuid.uuid4().hex)
                try:
                    with stage.open('xb') as f:f.write((candidate/n).read_bytes())
                    if n not in creates:shutil.copymode(dest,stage)
                    else:stage.chmod(0o644)
                    os.replace(stage,dest)
                finally:
                    if stage.exists():stage.unlink()
            applied=True
        result={'ok':ok,'version':VERSION,'submitted':ok,'applied':applied,'candidate':str(candidate),'artifacts':str(run),'seconds':time.monotonic()-started,
                'error':response.get('error'),'model':config['model'],'source_changed_without_apply':False}
        if task_file is not None:
            result.update(status='DONE' if ok else 'FAILED', task_input_sha256=baseline[task_file])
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
    allowed=set(manifest['files'])|{'MANIFEST.json','INSTALL.json','config.json','runtime/profile.json','runtime/python.path','runtime/engine.json'}
    unexpected=[p.relative_to(BASE).as_posix() for p in BASE.rglob('*') if p.is_file() and p.relative_to(BASE).as_posix() not in allowed and 'runs' not in p.relative_to(BASE).parts]
    if unexpected:raise ValueError('Unrecognized files prevent uninstall: '+repr(unexpected[:5]))
    runs=BASE/'runs'
    if runs.exists() and any(runs.iterdir()) and not a.purge:raise ValueError('Run artifacts exist. Archive them, then use uninstall --yes --purge.')
    shutil.rmtree(BASE);print(json.dumps({'ok':True,'removed':str(BASE),'global_settings_changed':False}))
def main():
    p=argparse.ArgumentParser(description='Sky closed beta — bounded repository work. Existing Linux OCI engine + Python 3.11+ required.');p.add_argument('--version',action='version',version=VERSION)
    sub=p.add_subparsers(dest='command',required=True)
    s=sub.add_parser('setup');s.add_argument('--base-url',default='http://127.0.0.1:20128/v1');s.add_argument('--model',required=True);s.add_argument('--key-env',default='SKY_API_KEY');s.add_argument('--pull-image',action='store_true');s.add_argument('--image',default=IMAGE,help='Trusted toolchain image: exact sha256 ID or registry@sha256 digest')
    s.add_argument('--reasoning-effort',choices=REASONING_EFFORTS,default='high',help='Fixed model reasoning effort for this fresh installation; default: high. Must be supported by the selected provider/model.')
    sub.add_parser('doctor')
    r=sub.add_parser('run');r.add_argument('--project',required=True);r.add_argument('--write',action='append',default=[]);r.add_argument('--create',action='append',default=[]);r.add_argument('--check',action='append',required=True);r.add_argument('--check-timeout',type=int,choices=range(1,121),default=120,metavar='1..120');r.add_argument('--apply',action='store_true');r.add_argument('--stdio',action='store_true',help='Use framed SSH stdio relay; gateway key stays on the parent')
    task=r.add_mutually_exclusive_group(required=True)
    task.add_argument('--task',help='Short inline task')
    task.add_argument('--task-file',help='Selected read-only UTF-8 task file relative to --project (up to 16000 bytes)')
    r.add_argument('--cancel-file',help=argparse.SUPPRESS)
    r.add_argument('--parent-feedback-control',help=argparse.SUPPRESS)
    u=sub.add_parser('uninstall');u.add_argument('--yes',action='store_true');u.add_argument('--purge',action='store_true')
    import agent
    agent.parsers(sub)
    a=p.parse_args()
    try:
        if a.command in ('agent-init','agent-doctor','agent-remove','serve'):
            handler={'agent-init':agent.init,'agent-doctor':agent.doctor,'agent-remove':agent.remove,'serve':agent.serve}[a.command]
            value=handler(sys.modules[__name__],a)
            if value is not None:print(json.dumps(value,ensure_ascii=True))
            return 0
        return {'setup':setup,'doctor':doctor,'run':run,'uninstall':uninstall}[a.command](a) or 0
    except (ValueError,OSError,RuntimeError,subprocess.SubprocessError) as e:
        print(json.dumps({'ok':False,'error':str(e),'next_step':'Run doctor; include run RESULT.json/stderr.log in a private bug report. Never attach keys.'}),file=sys.stderr);return 2
if __name__=='__main__':sys.exit(main())
