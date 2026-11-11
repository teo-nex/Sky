"""Explicit local macOS engine socket. Never starts/configures a VM or daemon."""
import grp,json,os,shutil,stat,subprocess
from pathlib import Path

CONFIG=Path(__file__).with_name('engine.json')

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
    sock=Path(e['uri'][7:]);m=sock.stat()
    if not stat.S_ISSOCK(m.st_mode) or m.st_uid!=os.geteuid() or m.st_mode&0o007:
        raise ValueError('Engine socket must be private to this user/group')
    return e

def discover():
    p=shutil.which('podman')
    if p:
        rows=json.loads(subprocess.check_output([p,'machine','list','--format','json'],timeout=15))
        running=[r for r in rows if r.get('Running') is True]
        if len(running)!=1:raise ValueError('Start exactly one existing Podman machine before setup; Sky never changes machines')
        r=json.loads(subprocess.check_output([p,'machine','inspect',running[0]['Name']],timeout=15))[0]
        return validate({'schema':1,'kind':'podman','binary':str(Path(p).absolute()),'uri':'unix://'+r['ConnectionInfo']['PodmanSocket']['Path']})
    p=shutil.which('docker')
    if not p:raise ValueError('An installed, running Podman machine or Docker Desktop is required')
    r=json.loads(subprocess.check_output([p,'context','inspect'],timeout=15))[0]
    return validate({'schema':1,'kind':'docker','binary':str(Path(p).absolute()),'uri':r['Endpoints']['docker']['Host']})

def load_engine():
    m=CONFIG.lstat()
    if not stat.S_ISREG(m.st_mode) or m.st_nlink!=1 or m.st_uid!=os.geteuid() or m.st_mode&0o022:
        raise ValueError('Engine configuration must be an operator-owned regular file')
    return validate(json.loads(CONFIG.read_text()))

def command_prefix(e):
    validate(e)
    return [e['binary'],'--url',e['uri']] if e['kind']=='podman' else [e['binary'],'--host',e['uri']]

def invoke(args):
    e=load_engine() if CONFIG.exists() else discover()
    r=subprocess.run([*command_prefix(e),*args],stdin=subprocess.DEVNULL,capture_output=True,text=True,timeout=90)
    if r.returncode==0 and list(args[:2])==['image','inspect']:
        images=json.loads(r.stdout)
        for image in images:
            if len(image.get('Id',''))==64:image['Id']='sha256:'+image['Id']
        r.stdout=json.dumps(images)
    return r
