"""Scripted native regression: recreating an original must preserve its mode.

No provider calls. Baseline failure and treatment acceptance are both retained.
"""
import argparse
import hashlib
import json
from pathlib import Path
import time
from fused_verify_cli import execute


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('--binary', type=Path, required=True)
    cli.add_argument('--profile', type=Path, required=True)
    cli.add_argument('--output-root', type=Path, required=True)
    cli.add_argument('--baseline', action='store_true')
    a = cli.parse_args()
    root = a.output_root.resolve() / str(time.time_ns())
    root.mkdir(parents=True, exist_ok=False)
    files = {'TASK.md': 'Set value.py value to 7; preserve its original permissions.\n',
             'value.py': 'value = 0\n',
             'acceptance.py': 'from value import value\nassert value == 7\nprint("PUBLIC_OK")\n'}
    read = ('read', dict(path='value.py'))
    delete = ('edit', dict(path='value.py', action='delete', new=''))
    verify = ('code_verify', dict(complete=True))
    profile = json.loads(a.profile.read_text())
    rows = []
    for mode in [0o644, 0o755, 0o600]:
        for recreate in ['edit', 'write']:
            for failed_check in [False, True]:
                create = (recreate, dict(path='value.py', action='create', new='value = 7\n')) if recreate == 'edit' else (
                    'write', dict(path='value.py', content='value = 7\n'))
                steps = [[read], [delete]] + ([[verify]] if failed_check else []) + [[create], [verify]]
                expected = not a.baseline or mode == 0o600
                case = f'{mode:o}-{recreate}-failedcheck{int(failed_check)}'
                run = execute(a.binary.resolve(strict=True), profile, root/case, files, ['value.py'], steps,
                    expected_model_ok=expected, file_modes={'value.py': mode})
                result = run['result']
                assert bool(result['ok']) == expected, (case,result)
                assert ((result.get('delivery') or {}).get('status') == 'applied') == expected, (case,result)
                final = (root/case/'state/prepared/workspace/value.py')
                staged_mode = final.stat().st_mode & 0o777
                assert staged_mode == (mode if expected else 0o600), (case,oct(staged_mode))
                assert final.read_text() == 'value = 7\n'
                assert run['source'].joinpath('value.py').read_text() == ('value = 7\n' if expected else files['value.py'])
                assert run['source'].joinpath('value.py').stat().st_mode & 0o777 == mode
                codes = [r.get('code') for t in result['turns'] for r in t['tool_results']]
                assert ('INTEGRITY_ERROR' in codes) is (not expected), (case,codes)
                assert run['native_executions'] == int(expected) + int(failed_check), (case,run['native_executions'])
                rows.append(dict(case=case, passed=True, delivered=expected, staged_mode=oct(staged_mode),
                    original_mode=oct(mode), native_executions=run['native_executions']))
                print(json.dumps(rows[-1]), flush=True)
    report = dict(passed=True, baseline=a.baseline, checks=rows, external_model_requests=0,
        binary_sha256=hashlib.sha256(a.binary.read_bytes()).hexdigest(), evidence_root=str(root))
    (root/'RESULT.json').write_text(json.dumps(report, indent=2)+'\n')
    print(json.dumps({'passed':True, 'report':str(root/'RESULT.json')}), flush=True)


if __name__ == '__main__':
    main()
