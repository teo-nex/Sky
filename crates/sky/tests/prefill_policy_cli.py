"""Real CLI regression for explicit bounded pre-read policy; loopback only."""
from pathlib import Path
from http.server import BaseHTTPRequestHandler,ThreadingHTTPServer
import argparse,copy,hashlib,json,os,subprocess,tempfile,threading

def save(p,d):p.write_text(json.dumps(d,ensure_ascii=False))

def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary',required=True,type=Path)
    parser.add_argument('--output',required=True,type=Path)
    args=parser.parse_args();assert not args.output.exists()
    binary=args.binary.resolve(strict=True)
    root=Path(tempfile.mkdtemp(prefix='sky-prefill-policy-')).resolve();root.chmod(0o700)
    rows=[]
    cases=[('absent',None,0),('empty',{},0),('false',dict(prefill_sources=False,prefill_references=False),0),
        ('true',dict(prefill_sources=True),2),('references',dict(prefill_references=True),3),
        ('many_false',dict(prefill_sources=False),0),('many_true',dict(prefill_sources=True),2),
        ('large_required',dict(prefill_sources=True),0),('large_total',dict(prefill_sources=True),1),
        ('non_utf8',dict(prefill_sources=True),1),('low_budget',dict(prefill_sources=True),0),
        ('legacy_opt_in',dict(prefill_sources=False),2),('cancelled',dict(prefill_sources=True),0)]
    for name,economy,expected in cases:
        work=root/name;work.mkdir(mode=0o700);source=work/'project';source.mkdir(mode=0o700)
        files={'TASK.md':b'Read rules/spec.md. Preserve every file.\n','main.py':b'VALUE = 1\n',
            'rules/spec.md':b'VALUE must remain one.\n','protected.py':b'UNREQUESTED_READONLY_SENTINEL = 99\n'}
        if name.startswith('many_'):
            for n in range(8):files[f'archive_{n}.md']=b'IRRELEVANT_ARCHIVE_SENTINEL\n'
        if name=='large_required':files['TASK.md']+=b'x'*4096
        if name=='large_total':files['main.py']+=b'#'+b'x'*4050+b'\n'
        if name=='non_utf8':files['main.py']+=b'#\xff\n'
        for path,data in files.items():
            target=source/path;target.parent.mkdir(parents=True,exist_ok=True);target.write_bytes(data)
        baseline={p:hashlib.sha256(data).hexdigest()for p,data in files.items()}
        budget=dict(model_calls=4,tool_calls=64,seconds=60,context_chars=128000)
        draft=dict(schema_version=2,task_id='prefill-policy-'+name,goal='Preserve every file.',inputs=list(files),scope=dict(write=['main.py']),commands=[],checks=['qa'],context=dict(summary='Offline explicit policy regression.'),requirements=[dict(source='TASK.md',text='Preserve all files.',checks=['qa'])],budgets=budget)
        policy=dict(read=list(files),write=['main.py'],commands=[],checks=[dict(id='qa',argv=['python3','-B','-c','pass'],cwd='.',timeout=30)],budgets=copy.deepcopy(budget))
        caller=[dict(role='user',content='Preserve every file. Return done.')]
        request=dict(messages=caller,limits=dict(max_turns=4,max_tool_calls=11 if name=='low_budget' else 64,max_context_bytes=128000),timeout_ms=60000,cancelled=name=='cancelled')
        for stem,value in [('draft',draft),('policy',policy),('request',request)]:save(work/(stem+'.json'),value)
        env=dict(PATH='/usr/bin:/bin',HOME=str(work),LANG='C',SKY_PREFILL_POLICY_KEY='synthetic-loopback-only')
        if name=='legacy_opt_in':env['SKY_STUDY_PREFILL_CORE']='1'
        q=subprocess.run([str(binary),'contract','seal','--contract',str(work/'draft.json'),'--project',str(source),'--operator',str(work/'policy.json')],env=env,capture_output=True,timeout=15)
        sealed=json.loads(q.stdout);assert q.returncode==0 and sealed['ok'],sealed;save(work/'task.contract',sealed['contract'])
        seen=[];errors=[]
        class Handler(BaseHTTPRequestHandler):
            def log_message(self,*a):pass
            def do_POST(self):
                try:
                    seen.append(json.loads(self.rfile.read(int(self.headers['Content-Length']))));assert len(seen)==1
                    event=dict(id='offline-explicit-policy',model='fixture',choices=[dict(index=0,delta=dict(role='assistant',content='Done.'),finish_reason='stop')],usage=dict(prompt_tokens=1,completion_tokens=1,total_tokens=2))
                    body=('data: '+json.dumps(event)+'\n\ndata: [DONE]\n\n').encode()
                    self.send_response(200);self.send_header('Content-Type','text/event-stream');self.send_header('Content-Length',str(len(body)));self.end_headers();self.wfile.write(body)
                except BaseException as error:errors.append(repr(error));raise
        server=ThreadingHTTPServer(('127.0.0.1',0),Handler);thread=threading.Thread(target=server.serve_forever,daemon=True);thread.start()
        config=dict(base_url=f'http://127.0.0.1:{server.server_port}/v1',model='fixture',api_key_env='SKY_PREFILL_POLICY_KEY',max_output_tokens=128)
        if economy is not None:config['economy']=economy
        save(work/'config.json',config)
        try:
            q=subprocess.run([str(binary),'model','--contract',str(work/'task.contract'),'--project',str(source),'--operator',str(work/'policy.json'),'--state',str(work/'state'),'--config',str(work/'config.json'),'--request',str(work/'request.json')],env=env,capture_output=True,timeout=30)
        finally:server.shutdown();server.server_close();thread.join(3)
        (work/'stdout.log').write_bytes(q.stdout);(work/'stderr.log').write_bytes(q.stderr);save(work/'requests.json',seen)
        result=json.loads(q.stdout)
        assert not errors and {p:hashlib.sha256((source/p).read_bytes()).hexdigest()for p in files}==baseline
        if name=='cancelled':assert not seen and result.get('error')=='CANCELLED' and result['tools_used']==0,result
        else:
            assert len(seen)==1 and result.get('error') is None and result['tools_used']==expected,result
            messages=seen[0]['messages'];assert messages[2:2+len(caller)]==caller
            preloaded=[m for m in messages if m.get('role')=='tool'];assert len(preloaded)==expected,(name,messages)
            assert ('Controller pre-read results follow'in messages[0]['content'])==bool(expected)
            calls=[call for m in messages if m.get('role')=='assistant' for call in m.get('tool_calls',[])]
            paths=[json.loads(call['function']['arguments'])['path']for call in calls]
            assert set(paths)==({'TASK.md','main.py','rules/spec.md'}if expected==3 else {'TASK.md','main.py'}if expected==2 else {'TASK.md'}if expected==1 else set()),(name,paths)
            wire=json.dumps(messages);assert 'UNREQUESTED_READONLY_SENTINEL'not in wire and 'IRRELEVANT_ARCHIVE_SENTINEL'not in wire and env['SKY_PREFILL_POLICY_KEY']not in wire
        rows.append(dict(case=name,passed=True,controller_reads=expected,scripted_requests=len(seen),tools_used=result['tools_used']))
        print(json.dumps(rows[-1]),flush=True)
    report=dict(passed=True,rows=rows,binary_sha256=hashlib.sha256(binary.read_bytes()).hexdigest(),fixtures=str(root),external_model_requests=0,synthetic_usage_is_not_quality_or_cost=True)
    save(args.output,report)

if __name__=='__main__':main()
