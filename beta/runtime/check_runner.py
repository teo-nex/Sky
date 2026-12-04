"""Seal operator argv; execute build tools only in a disposable container copy."""
import json,re,shlex

def parse_command(text):
    # POSIX syntax describes commands inside Linux OCI, including on Windows.
    argv=shlex.split(text)
    if not argv or len(argv)>48 or sum(len(x) for x in argv)>2000 or any('\0' in x for x in argv):raise ValueError('Check must be a bounded argv command')
    if '/' in argv[0] or '\\' in argv[0] or not re.fullmatch(r'[a-zA-Z0-9_.+-]+',argv[0]):raise ValueError('Use a tool basename in the pinned image PATH')
    if argv[0]=='python':argv[0]='python3'
    return argv

def wrapper(argv, *, native=False):
    if native:
        code="""import os,pathlib,shutil,subprocess,tempfile
p=pathlib.Path(tempfile.mkdtemp(prefix='check-project-',dir=os.environ['TMPDIR']))
shutil.copytree(os.getcwd(),p,dirs_exist_ok=True)
r=subprocess.run(ARGV,cwd=p,stdin=subprocess.DEVNULL,shell=False)
raise SystemExit(r.returncode)
""".replace('ARGV',repr(argv))
        if len(code)>3900:raise ValueError('Check wrapper exceeds sealed command size')
        return ['python3','-I','-B','-c',code]
    # This string is sealed before the model runs. No shell and no host process.
    code="""import os,pathlib,shutil,subprocess,json
p=pathlib.Path('/scratch/check-project');shutil.copytree('/work',p)
for x in p.rglob('*'):x.chmod(0o755 if x.is_dir() or x.stat().st_mode&0o111 else 0o644)
p.chmod(0o755)
pathlib.Path('/scratch/home').mkdir(exist_ok=True)
pathlib.Path('/scratch/tmp').mkdir(exist_ok=True);os.environ['TMPDIR']='/scratch/tmp'
c=pathlib.Path('/scratch/cargo');c.mkdir(exist_ok=True)
if pathlib.Path('/opt/sky/cargo/registry').is_dir():shutil.copytree('/opt/sky/cargo/registry',c/'registry')
# Provisioned dependencies are image content; never host mounts or gateway keys.
manifest=pathlib.Path('/opt/sky/node-deps/MANIFEST.json')
if manifest.is_file():
 import hashlib
 for row in json.loads(manifest.read_text()):
  f=p/row['lockfile']
  if f.is_file() and hashlib.sha256(f.read_bytes()).hexdigest()==row['sha256']:
   deps=manifest.parent/row['directory']
   if not all((p/n).is_file() and hashlib.sha256((p/n).read_bytes()).hexdigest()==v for n,v in row.get('manifests',{}).items()):continue
   if row.get('workspaces'):
    for base,dirs,_ in os.walk(deps):
     if 'node_modules' in dirs:
      dest=p/pathlib.Path(base).relative_to(deps)
      if dest.is_dir():shutil.copytree(pathlib.Path(base)/'node_modules',dest/'node_modules',symlinks=True)
      dirs.remove('node_modules')
   else:(p/'node_modules').symlink_to(deps/'node_modules',target_is_directory=True)
   break
r=subprocess.run(ARGV,cwd=p,stdin=subprocess.DEVNULL,shell=False)
raise SystemExit(r.returncode)
""".replace('ARGV',repr(argv))
    if len(code)>3900:raise ValueError('Check wrapper exceeds sealed command size')
    return ['python3','-I','-B','-c',code]
