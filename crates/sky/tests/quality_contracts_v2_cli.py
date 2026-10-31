"""Repair known public test contracts, then admit gold and reject negative controls.

This is a transparent derivative of an already inspected bank, not new/unseen
benchmark evidence. The supplied legacy case file is read-only. No provider runs.
"""
import argparse
import copy
import hashlib
import json
from pathlib import Path
import tempfile

from economy_delivery_cli import save
from quality_recovery_cli import execute


BOUNDARIES = {
    'PJ05_utc_schedule': '''
from planner import available_slots
window = {'start':'9999-12-31T23:58:00Z', 'end':'9999-12-31T23:59:59Z'}
assert available_slots(window, [], 1) == [
    {'start':'9999-12-31T23:58:00Z','end':'9999-12-31T23:59:00Z'}], 'PUBLIC_UTC_MAX_YEAR_TAIL'
assert available_slots(window, [], 2) == [], 'PUBLIC_UTC_NO_FULL_SLOT'
''',
    'csv': '''
from csv_import import parse_csv
assert parse_csv('\\ufeffname,quantity\\nApple,1\\n') == [{'name':'Apple','quantity':1}]
try:
    parse_csv('\\ufeff\\ufeffname,quantity\\nApple,1\\n')
except ValueError:
    pass
else:
    raise AssertionError('PUBLIC_CSV_AT_MOST_ONE_BOM')
import subprocess, sys
p = subprocess.run([sys.executable, '-B', 'cli.py', 'import'],
    input='\\ufeff\\ufeffname,quantity\\nApple,1\\n', text=True, capture_output=True, timeout=10)
assert p.returncode == 2 and p.stdout == '' and p.stderr.startswith('Invalid CSV:'), 'PUBLIC_CSV_CLI_ERROR'
''',
    'PJ02_atomic_config': '''
import json, os, pathlib, subprocess, sys, tempfile
from storage import update_file
with tempfile.TemporaryDirectory() as tmp:
    root = pathlib.Path(tmp)
    target, link = root/'target.json', root/'link.json'
    payload = '{"version":1,"services":[]}\\n'
    target.write_text(payload)
    target.chmod(0o640)
    link.symlink_to(target.name)
    try:
        update_file(link, [])
    except ValueError:
        pass
    else:
        raise AssertionError('PUBLIC_ATOMIC_SYMLINK_VALUE_ERROR')
    assert link.is_symlink() and target.read_text() == payload
    assert target.stat().st_mode & 0o777 == 0o640 and sorted(p.name for p in root.iterdir()) == ['link.json','target.json']
    p = subprocess.run([sys.executable, '-B', 'cli.py', 'apply', str(target)],
        input='not JSON', text=True, capture_output=True, timeout=10)
    assert (p.returncode,p.stdout,p.stderr) == (2,'','Invalid update\\n'), 'PUBLIC_ATOMIC_CLI_STDERR'
    assert target.read_text() == payload and target.stat().st_mode & 0o777 == 0o640
    p = subprocess.run([sys.executable, '-B', 'cli.py', 'wrong', str(target)],
        input='[]', text=True, capture_output=True, timeout=10)
    assert (p.returncode,p.stdout,p.stderr) == (2,'','Invalid update\\n'), 'PUBLIC_ATOMIC_BAD_ARGUMENTS'
''',
}

CLARIFICATIONS = {
    'PJ05_utc_schedule': 'For a free tail ending in year 9999 with no full slot, return [] without overflowing datetime.',
    'csv': 'At most one initial U+FEFF is allowed. Two initial BOMs are an invalid header: library ValueError and the documented CLI CSV error.',
    'PJ02_atomic_config': 'Rejecting a final-path symlink is input validation and must raise ValueError, preserving link, target bytes and mode. Actual filesystem-operation OSError still propagates. Invalid CLI JSON/arguments require stderr exactly Invalid update followed by one newline.',
}


def derive(case, key):
    files = copy.deepcopy(case['files'])
    files['TASK.md'] = case['task'] + '\nPublic v2 clarification (known regression, not unseen):\n' + CLARIFICATIONS[key] + '\n'
    files['acceptance_core.py'] = files['acceptance.py']
    files['acceptance.py'] = '''import runpy
try:
    runpy.run_path('acceptance_core.py', run_name='__main__')
except SystemExit as result:
    if result.code not in (0, None):
        raise
''' + BOUNDARIES[key] + '\nprint("PUBLIC_V2_BOUNDARIES_OK")\n'
    return files


def mutant(gold, key, variant):
    files = copy.deepcopy(gold)
    if key == 'PJ05_utc_schedule':
        name, before, after = 'planner.py', 'while b-a>=step:', 'while a+step<=b:'
    elif key == 'csv':
        name, before, after = 'csv_import.py', ".removeprefix('\\ufeff')", ".lstrip('\\ufeff')"
    elif variant == 'stderr':
        name, before, after = 'cli.py', "sys.stderr.write('Invalid update\\n');", ''
    else:
        name, before, after = 'storage.py', "raise ValueError('regular file required')", "raise OSError('regular file required')"
    assert before in files[name], ('Legacy gold shape changed; review this mutation', key, variant)
    files[name] = files[name].replace(before, after)
    return files


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('--binary', type=Path, required=True)
    cli.add_argument('--profile', type=Path, required=True)
    cli.add_argument('--fixture-parent', type=Path, required=True)
    cli.add_argument('--legacy-cases', type=Path, required=True)
    cli.add_argument('--output', type=Path, required=True)
    args = cli.parse_args()
    assert not args.output.exists()
    binary, parent = args.binary.resolve(strict=True), args.fixture_parent.resolve(strict=True)
    legacy_bytes = args.legacy_cases.read_bytes()
    legacy_hash = hashlib.sha256(legacy_bytes).hexdigest()
    cases = json.loads(legacy_bytes)
    profile = json.loads(args.profile.read_text())
    assert parent.stat().st_uid == profile['host_uid'] and parent.stat().st_gid == profile['host_gid']
    base = Path(tempfile.mkdtemp(prefix='sky-public-quality-v2-', dir=parent))
    public, rows = {}, []
    for key in BOUNDARIES:
        case = cases[key]
        files = derive(case, key)
        public[key] = dict(files=files, write=case['write'], clarification=CLARIFICATIONS[key],
                           known_regression=True, independent_unseen=False)
        variants = ['gold', 'starter', 'disconnected', 'mutant']
        if key == 'PJ02_atomic_config':
            variants.append('stderr')
        for variant in variants:
            if variant == 'gold':
                changes = case['gold']
            elif variant == 'starter':
                changes = {}
            elif variant == 'disconnected':
                changes = {name: '# Disconnected negative control.\n' for name in case['write']}
            else:
                changes = mutant(case['gold'], key, variant)
            steps = []
            if changes:
                steps += [[('read', dict(path=name)) for name in changes],
                          [('write', dict(path=name, content=text)) for name, text in changes.items()]]
            steps.append([('code_verify', dict(complete=True))])
            if variant != 'gold':
                steps.append([])
            folder = base / f'{key}-{variant}'
            run = execute(binary, profile, folder, files, case['write'], steps)
            result = run['result']
            checked = run['checks'][-1]['checks']
            passed = all(check['passed'] for check in checked)
            assert passed == (variant == 'gold'), (key, variant, checked)
            if variant == 'gold':
                assert run['exit_code'] == 0 and result['ok'] and result['delivery']['status'] == 'applied', result
                assert run['native_executions'] == 1, run['native_executions']
                assert all((run['source']/name).read_text() == text for name, text in changes.items())
            else:
                assert run['exit_code'] != 0 and not result['ok'] and result['delivery'] is None, result
                assert all((run['source']/name).read_text() == text for name, text in case['files'].items()
                           if name in case['write'])
                assert all((run['source']/name).exists() == (name in case['files']) for name in case['write'])
            row = dict(case=key, control=variant, passed=True, public_check_passed=passed,
                       applied=variant == 'gold', native_executions=run['native_executions'])
            rows.append(row)
            print(json.dumps(row), flush=True)
    assert hashlib.sha256(args.legacy_cases.read_bytes()).hexdigest() == legacy_hash
    save(base / 'PUBLIC-CONTRACTS.json', public)
    save(args.output, dict(passed=True, rows=rows, base=str(base),
         legacy_cases_sha256=legacy_hash, public_contracts=str(base/'PUBLIC-CONTRACTS.json'),
         binary_sha256=hashlib.sha256(binary.read_bytes()).hexdigest(),
         independent_unseen=False, historical_scores_changed=False,
         external_model_requests=0, new_provider_tokens=0, model_quality_not_measured=True))


if __name__ == '__main__':
    main()
