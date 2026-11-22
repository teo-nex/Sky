"""Run an archived issue's behavioral and preservation tests against a local package snapshot with Docker."""
from pathlib import Path
import argparse, gzip, hashlib, json, subprocess

def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('issue')
    parser.add_argument('candidate', type=Path, help='Directory containing the historical Python package, e.g. boltons/')
    parser.add_argument('--image',default='sha256:c7ea9065843cd8081ac483d8ce0cd7f2dfed7dd77180c8c535cbfc9ee9a85a9c',help='Trusted local Python image ID (recorded Linux evaluator by default)')
    args=parser.parse_args()
    here=Path(__file__).resolve().parent
    corpus=json.loads(gzip.decompress((here/'corpus.json.gz').read_bytes()))
    entry=corpus[args.issue]
    case=entry['case']
    groups=[case,*entry['preservation']]
    if not args.candidate.is_dir():
        parser.error('Candidate directory does not exist')
    grader=here/'guard_guest.py'
    expected=json.loads((here/'REGISTRATION.json').read_bytes())['pins']['guard_guest.py']
    if hashlib.sha256(grader.read_bytes()).hexdigest()!=expected:
        parser.error('Grader hash differs from registration')
    mounts=['--mount',f'type=bind,src={args.candidate.resolve()},dst=/work,readonly','--mount',f'type=bind,src={grader},dst=/eval.py,readonly']
    process=subprocess.run(['docker','run','--rm','--pull','never','-i','--network','none','--read-only','--cap-drop','ALL','--user','65534:65534','--security-opt','no-new-privileges','--workdir','/work','--pids-limit','64','--memory','300m','--cpus','1',*mounts,'--entrypoint','python3',args.image,'-I','-B','-S','/eval.py'],
        input=json.dumps([{k:g[k] for k in ('setup','expr')} for g in groups]),text=True,capture_output=True,timeout=65)
    process.check_returncode()
    observed=json.loads(process.stdout)
    target=observed[0]==case['expected']
    preservation=len(observed)==len(groups) and all(x==g['expected'] for x,g in zip(observed[1:],groups[1:]))
    print(json.dumps(dict(issue=args.issue,behavior=target,preservation=preservation,checks=sum(len(g['expr']) for g in groups))))
    raise SystemExit(0 if target and preservation else 1)

if __name__=='__main__':
    main()
