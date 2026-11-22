"""Rebuild the scoreboard from captured wire, delivery and frozen corpus. No model calls."""
from pathlib import Path
import argparse, collections, datetime, gzip, hashlib, json, math, random, statistics, tarfile

ARMS = ('codex', 'stock', 'range')

def read(path):
    return json.loads(path.read_bytes())

def digest(blob):
    return hashlib.sha256(blob).hexdigest()

def save(path, data):
    path.write_text(json.dumps(data, ensure_ascii=False, indent=2) + '\n')

def extract_receipt(folder, intent, case, arm, observations):
    key = intent.name.split('.')[0]
    req = gzip.decompress((folder / (key + '.request.gz')).read_bytes())
    raw = gzip.decompress((folder / (key + '.sse.gz')).read_bytes())
    meta = read(intent)
    ref = read(folder / (key + '.usage.json'))
    assert digest(req) == meta['sha'] and digest(raw) == ref['sha']
    request = json.loads(req)
    assert request['model'] == 'codex/gpt-6.1-terra' and request['stream'] is True
    effort = request.get('reasoning_effort') or request['reasoning']['effort']
    assert effort == meta['effort'] == 'high'
    actor = 'parent' if meta['endpoint'] == '/v1/responses' else 'worker'
    assert (actor == 'parent' or meta['endpoint'] == '/v1/chat/completions') and (arm != 'codex' or actor == 'parent')
    payloads = [line[5:].strip() for line in raw.splitlines() if line.startswith(b'data:') and line[5:].strip()]
    events = [json.loads(x) for x in payloads if x != b'[DONE]']
    if actor == 'parent':
        completions = [e['response'] for e in events if e.get('type') == 'response.completed']
        usage = completions[-1].get('usage') if completions else None
        models = {e.get('response',{}).get('model') for e in events}
        done = bool(completions)
    else:
        usage = next((e['usage'] for e in reversed(events) if (e.get('usage') or {}).get('total_tokens') is not None), None)
        models = {e.get('model') for e in events}
        done = b'[DONE]' in payloads
        for message in request['messages']:
            for call in message.get('tool_calls', []):
                if call['id'].startswith('sky_search_read_'):
                    args = json.loads(call['function']['arguments'])
                    observations[call['id']] = 'window' if 'start' in args and 'end' in args else 'path'
    models = sorted(models - {None, 'keepalive'})
    assert (usage, models, done) == (ref['usage'], ref['models'], ref['done'])
    u = usage or {}
    inp = u.get('input_tokens',u.get('prompt_tokens'))
    out = u.get('output_tokens',u.get('completion_tokens'))
    total = u.get('total_tokens')
    if total is not None:
        assert inp + out == total
    cached = (u.get('input_tokens_details') or u.get('prompt_tokens_details') or {}).get('cached_tokens')
    reasoning = (u.get('output_tokens_details') or u.get('completion_tokens_details') or {}).get('reasoning_tokens')
    return dict(case=case,arm=arm,request=int(key),actor=actor,at=meta['at'],model=models,effort=effort,http=ref['http'],done=done,
                input=inp,output=out,total=total,cached=cached,reasoning=reasoning,request_sha256=meta['sha'],response_sha256=ref['sha'])

def agg(rows):
    solved=sum(x['strict'] for x in rows)
    tokens=sum(x['tokens'] for x in rows) if all(x['tokens'] is not None for x in rows) else None
    seconds=sorted(x['elapsed'] for x in rows)
    fields=['wire_requests','input','output','parent','worker','parent_calls','worker_calls','cached','missing_cache','unknown','bad_wire','windows','path_reads']
    return dict(roots=len(rows),solved=solved,tokens=tokens,tokens_per_fix=tokens/solved if solved and tokens is not None else None,
                median_seconds=statistics.median(seconds),p90_seconds=seconds[math.ceil(.90*len(seconds))-1],
                tasks_with_window=sum(bool(x['windows']) for x in rows),**{k:sum(x.get(k,0) for x in rows) for k in fields})

def pct(values, frac):
    pos=(len(values)-1)*frac
    lo=int(pos)
    return values[lo]+(values[math.ceil(pos)]-values[lo])*(pos-lo)

def compare(by, a, b):
    paired=[(group[a],group[b]) for group in by.values()]
    rng=random.Random(20261122)
    vals=[]
    def reduction(pairs):
        st=[sum(y[i]['strict'] for y in pairs) for i in (0,1)]
        if not all(st) or any(x['tokens'] is None for row in pairs for x in row):
            return None
        tok=[sum(y[i]['tokens'] for y in pairs) for i in (0,1)]
        return 100*(1-(tok[0]/st[0])/(tok[1]/st[1]))
    for _ in range(20000):
        val=reduction(rng.choices(paired,k=len(paired)))
        if val is not None:vals.append(val)
    vals.sort()
    same=[row for row in paired if all(x['strict'] for x in row)]
    return dict(saving_pct=reduction(paired),ci95=[pct(vals,.025),pct(vals,.975)] if len(vals)==20000 else None,
                draws=len(vals),same_solve_count=len(same),same_solve_saving_pct=reduction(same),
                same_solve_cheaper=sum(x['tokens']<y['tokens'] for x,y in same if x['tokens'] is not None and y['tokens'] is not None),
                only_first=[x['case'] for x,y in paired if x['strict'] and not y['strict']],
                only_second=[y['case'] for x,y in paired if y['strict'] and not x['strict']])

def main(root,out):
    reg=read(root/'REGISTRATION.json')
    assert digest((root/'REGISTRATION.json').read_bytes()) == (root/'REGISTRATION.sha256').read_text().split()[0]
    for name,sha in reg['pins'].items():
        assert digest((root/name).read_bytes()) == sha, name
    rows=[];calls=[];cases=[];by={}
    for case,definition in sorted(reg['cases'].items()):
        base=root/'tasks'/case
        src=base/'case.json'
        assert digest(src.read_bytes())==definition['sha']
        d=read(src)
        for name,sha in d['manifest'].items():
            assert digest((base/'base'/name).read_bytes())==sha
        cases.append(dict(**{k:d[k] for k in ('id','repo','parent','fix','prompt','differences')},behavior_checks=len(d['expr']),
                          preservation_checks=definition['checks']-len(d['expr']),scope_files=definition['scope_files'],case_sha256=definition['sha']))
        group=by[case]={}
        for arm in ARMS:
            folder=root/'ledger'/'blind01'/f'{case}-{arm}'
            row=read(folder/'row.json')
            observed={}
            receipts=[extract_receipt(folder,f,case,arm,observed) for f in sorted(folder.glob('*.intent.json'))]
            assert [r['request'] for r in receipts]==list(range(1,len(receipts)+1))
            assert all(r['at']>reg['time'] for r in receipts)
            assert len(receipts)==row['requests']==row['wire_requests']
            assert len(list(folder.glob('*.usage.json')))==len(receipts)
            assert sum(r['total'] is None for r in receipts)==row['unknown']
            for key in ('input','output','parent','worker','cached','missing_cache','bad_wire'):
                if key in ('parent','worker'):
                    val=sum(r['total'] or 0 for r in receipts if r['actor']==key)
                elif key=='missing_cache':
                    val=sum(r['cached'] is None and r['total'] is not None for r in receipts)
                elif key=='bad_wire':
                    val=sum(not r['done'] or r['http']!=200 or r['model']!=['gpt-6.1-terra'] for r in receipts)
                else:val=sum(r[key] or 0 for r in receipts)
                assert val==row.get(key,0),(case,arm,key)
            total=sum(r['total'] for r in receipts) if all(r['total'] is not None for r in receipts) else None
            assert total==row['tokens']
            archive=folder/'delivery.tgz'
            with tarfile.open(archive) as z:
                native=json.load(z.extractfile('row.json')); grade=json.load(z.extractfile('grade.json'))
                assert all(v==row[k] for k,v in native.items())
                assert grade['expected_checks']==definition['checks'] and grade['ok']==row['hidden']
                assert row['strict']==all(row[k] for k in ('contract','valid','public','hidden'))
                assert set(row['changed'])=={x.name[10:] for x in z if x.name.startswith('candidate/')}
                for name in row['changed']:
                    assert digest(z.extractfile('candidate/'+name).read())!=d['manifest'][name]
            row.update(grade=grade, archive_sha256=digest(archive.read_bytes()),windows=list(observed.values()).count('window'),
                       path_reads=list(observed.values()).count('path'),repo=d['repo'],parent_calls=sum(r['actor']=='parent' for r in receipts),
                       worker_calls=sum(r['actor']=='worker' for r in receipts))
            rows.append(row);calls.extend(receipts);group[arm]=row
    for case,group in by.items():
        ordered=sorted(group.values(),key=lambda r:r['start'])
        assert [r['arm'] for r in ordered]==reg['arm_order'][case]
        assert all(a['end']<=b['start'] for a,b in zip(ordered,ordered[1:]))
    permutations=collections.Counter(tuple(order) for order in reg['arm_order'].values())
    assert len(permutations)==6 and len(set(permutations.values()))==1
    assert len(rows)==len(by)*len(ARMS)==len(list((root/'ledger/blind01').glob('*')))
    arms={a:agg([r for r in rows if r['arm']==a]) for a in ARMS}
    contrasts={a+'_vs_'+b:compare(by,a,b) for a,b in [('stock','codex'),('range','codex'),('range','stock')]}
    cr=contrasts['range_vs_stock']
    decision=all(arms[a]['solved']<=arms['range']['solved'] for a in ARMS) and all(r['unknown']==r['bad_wire']==0 for r in rows) and bool(arms['range']['tasks_with_window']) and all(contrasts[c]['saving_pct'] is not None and contrasts[c]['saving_pct']>0 for c in ('range_vs_stock','range_vs_codex')) and cr['ci95'] is not None and cr['ci95'][0]>0
    stats=dict(source=reg['source'],roots=len(rows),wire=len(calls),first_request=min(r['at'] for r in calls),last_delivery=max(r['end'] for r in rows),
               behavior_checks=sum(c['behavior_checks'] for c in cases),preservation_checks=sum(c['preservation_checks'] for c in cases),
               by_arm=arms,comparisons=contrasts,promote_range=None if reg['decision'].startswith('Exploratory') else bool(decision),
               by_repo={repo:{a:agg([r for r in rows if r['arm']==a and r['repo']==repo]) for a in ARMS} for repo in sorted({c['repo'] for c in cases})})
    stats['cache_bounds']={}
    for arm in ARMS:
        arm_calls=[c for c in calls if c['arm']==arm and c['input'] is not None]
        unknown=[c for c in arm_calls if c['cached'] is None]
        lower=sum(c['input']-c['cached'] for c in arm_calls if c['cached'] is not None)
        stats['cache_bounds'][arm]=dict(unknown_cache_requests=len(unknown),uncached_input_lower=lower,
                                         uncached_input_upper=lower+sum(c['input'] for c in unknown))
    out.mkdir(parents=True,exist_ok=True)
    save(out/'results.json',stats);save(out/'cases.json',cases);save(out/'trials.json',rows)
    (out/'receipts.jsonl').write_text(''.join(json.dumps(r,separators=(',',':'))+'\n' for r in calls))
    print(json.dumps({k:v for k,v in stats.items() if k!='by_repo'},indent=2))

if __name__=='__main__':
    ap=argparse.ArgumentParser()
    ap.add_argument('raw',type=Path);ap.add_argument('out',type=Path)
    opts=ap.parse_args();main(opts.raw,opts.out)
