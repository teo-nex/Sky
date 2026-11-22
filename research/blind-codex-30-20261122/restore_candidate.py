"""Reconstruct the exact public-package files for a scored delivery from a local upstream Git checkout."""
import argparse, base64, gzip, hashlib, json, subprocess, tempfile
from pathlib import Path

def sha(blob):
    return hashlib.sha256(blob).hexdigest()

def apply(original, delta):
    lines=original.splitlines(keepends=True)
    parts=[];position=0
    for start,end,data in delta['edits']:
        if not position<=start<=end<=len(lines):
            raise ValueError('Invalid replacement range')
        parts.extend(lines[position:start])
        parts.append(base64.b64decode(data,validate=True))
        position=end
    parts.extend(lines[position:])
    result=b''.join(parts)
    if sha(result)!=delta['sha256']:
        raise ValueError('Reconstructed candidate hash differs from the captured file')
    return result

def export(record,repo,task,arm,dest):
    if dest.exists():
        raise ValueError('Choose a new output directory')
    if not dest.parent.is_dir():
        raise ValueError('Parent directory does not exist')
    case=record[task]
    files={}
    for name,s in case['sources'].items():
        if name.startswith('/') or '..' in Path(name).parts:
            raise ValueError('Unsafe relative path')
        if 'git' in s:
            raw=subprocess.check_output(['git','-C',str(repo),'cat-file','blob',case['parent']+':'+s['git']])
        else:
            raw=base64.b64decode(s['generated'],validate=True)
        if sha(raw)!=s['sha256']:
            raise ValueError('Unexpected upstream or generated source: '+name)
        files[name]=raw
    for name,delta in case['arms'][arm].items():
        files[name]=apply(files[name],delta)
    with tempfile.TemporaryDirectory(dir=dest.parent) as scratch:
        stage=Path(scratch)/'candidate';stage.mkdir()
        for name,raw in files.items():
            path=stage/name;path.parent.mkdir(parents=True,exist_ok=True);path.write_bytes(raw)
        if dest.exists():raise FileExistsError(dest)
        stage.rename(dest)
    return sha(b''.join(files[name] for name in sorted(files)))

def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('issue');parser.add_argument('arm',choices=['codex','stock','range']);parser.add_argument('repo',type=Path)
    parser.add_argument('destination',type=Path,help='New directory; its parent must already exist')
    o=parser.parse_args()
    record=json.loads(gzip.decompress((Path(__file__).resolve().parent/'replay-data.json.gz').read_bytes()))
    print(export(record,o.repo,o.issue,o.arm,o.destination))

if __name__=='__main__':main()
