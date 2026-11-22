"""v359 public-project boundary. No private artifacts or symlink traversal."""
from __future__ import annotations
import base64, hashlib, os, re, stat
from pathlib import Path, PurePosixPath
MAX_FILE=4*1024**2
MAX_TOTAL=32*1024**2
MAX_FILES=2048
FORBIDDEN={'private','reference','.git','.hg','.svn','__pycache__','.env','credentials','secrets','.ssh','.aws','.azure','.gnupg','.npmrc','.pypirc','.netrc','.git-credentials'}
PUBLIC_DOT={'.github','.cargo','.gitignore','.gitattributes','.editorconfig','.clippy.toml','.eslintrc.json','.eslintrc','.prettierrc','.prettierrc.json','.npmignore'}
IGNORED=FORBIDDEN|{'node_modules','target','vendor','.venv','venv','.next','.cache','dist','build','.tox','.pytest_cache'}
def excluded(component):
    n=component.casefold()
    return (component.startswith('.') and component not in PUBLIC_DOT) or n in IGNORED or n.startswith('.env.') or n.endswith(('.pem','.key','.p12','.pfx'))

def sha(data):return hashlib.sha256(data).hexdigest()

def relative(name):
    if not isinstance(name,str) or not name or len(name)>240 or '\\' in name or ':' in name or any(ord(c)<32 for c in name):
        raise ValueError('Invalid portable relative path')
    p=PurePosixPath(name)
    if p.is_absolute() or p.as_posix()!=name or any(c in ('','..','.') or c.rstrip(' .')!=c or (c.startswith('.') and c not in PUBLIC_DOT) or c.lower() in FORBIDDEN or c.lower().startswith('.env.') or c.lower().endswith(('.pem','.key','.p12','.pfx')) or re.fullmatch(r'(?:con|prn|aux|nul|com[1-9]|lpt[1-9])(?:\..*)?',c,re.I) for c in p.parts):
        raise ValueError('Unsafe/private/nonportable project path')
    return name

def canonical(path, *, existing=True):
    p=Path(path)
    if not p.is_absolute() or p.resolve(strict=existing)!=p:raise ValueError('Canonical absolute path required')
    for c in (p,*p.parents):
        try:m=c.lstat()
        except FileNotFoundError:continue
        if stat.S_ISLNK(m.st_mode) or getattr(m,'st_file_attributes',0)&0x400 or getattr(m,'st_reparse_tag',0):raise ValueError('Symlink/reparse path forbidden')
    return p

def snapshot(project, *, public_only=False):
    root=canonical(project);files={};total=0;folded=set();directories=set()
    for path in sorted(root.rglob('*')):
        canonical(path);m=path.lstat();name=relative(path.relative_to(root).as_posix())
        if stat.S_ISDIR(m.st_mode):directories.add(name);continue
        if not stat.S_ISREG(m.st_mode) or m.st_nlink!=1:raise ValueError('Single-link regular files required')
        if name.casefold() in folded:raise ValueError('Case-colliding project paths')
        folded.add(name.casefold());data=path.read_bytes();total+=len(data)
        if len(files)>=MAX_FILES or len(data)>MAX_FILE or total>MAX_TOTAL:raise ValueError('Project snapshot limits')
        mode=stat.S_IMODE(m.st_mode)
        if mode & ~0o777:raise ValueError('Special file modes forbidden')
        files[name]={'body':base64.b64encode(data).decode(),'sha256':sha(data),'mode':mode}
    expected_dirs={p.as_posix() for n in files for p in PurePosixPath(n).parents if p.as_posix()!='.'}
    if directories!=expected_dirs:raise ValueError('Directory set outside manifest parents')
    if public_only and (not {'TASK.md','acceptance.py'}<=files.keys() or len(files)<3):raise ValueError('Public task, acceptance and sources required')
    return files

def inventory(project):
    return {n:{k:r[k] for k in ('sha256','mode')} for n,r in snapshot(project).items()}

def wire_inventory(project):
    rows=inventory(project)
    if os.name=='nt':return {n:{'sha256':r['sha256'],'mode_family':'windows_writable' if r['mode']&0o222 else 'windows_readonly'} for n,r in rows.items()}
    return rows

def writable_paths(paths,manifest):
    if not isinstance(paths,(list,tuple)) or not paths or len(set(paths))!=len(paths):raise ValueError('Explicit nonempty writable list required')
    out=sorted(relative(n) for n in paths)
    if any(n not in manifest or n in {'TASK.md','acceptance.py'} for n in out):raise ValueError('Writable files must be existing public sources')
    return out

def scoped(before,after,writable,*,readonly=False):
    return (set(before)==set(after) and all(after[n]['mode']==((row['mode']&~0o222)|0o444 if readonly else row['mode']) and (not readonly and n in writable or after[n]['sha256']==row['sha256']) for n,row in before.items()))

def deliver(env,result):
    files=result['files'];env.invalid_paths=result['invalid_paths']
    # Once invalid, a later command cannot erase the violation.
    expected_dirs={p.as_posix() for n in env.before for p in PurePosixPath(n).parents if p.as_posix()!='.'}
    env.scope_valid=bool(env.scope_valid and set(result['directories'])==expected_dirs and not env.invalid_paths and scoped(env.before,files,env.writable,readonly=env.readonly))
    if env.readonly:
        env.scope_valid &= snapshot(env.project)==env.before
        return
    if not env.scope_valid:return
    for name in env.writable:
        row=files[name];data=base64.b64decode(row['body'],validate=True)
        if sha(data)!=row['sha256'] or len(data)>MAX_FILE:raise ValueError('Delivery digest/size mismatch')
        p=canonical(env.project/name)
        if not p.is_file() or p.stat().st_nlink!=1:raise ValueError('Unsafe delivery destination')
        p.write_bytes(data);p.chmod(row['mode'])
