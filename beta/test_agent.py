"""No-inference integration safeguards; real child processes, no provider credentials."""
import argparse,hashlib,importlib.util,io,json,os,subprocess,sys,tempfile,time,unittest
from pathlib import Path
from unittest.mock import patch
HERE=Path(__file__).resolve().parent
sys.path.insert(0,str(HERE));sys.path.insert(0,str(HERE/'runtime'))
import agent,sky
class Tests(unittest.TestCase):
 def setUp(self):
  self.tmp=tempfile.TemporaryDirectory();self.root=Path(self.tmp.name).resolve();self.base=self.root/'install';self.base.mkdir();(self.base/'runtime').mkdir();(self.base/'runs').mkdir()
  for n,v in [('MANIFEST.json',{}),('config.json',{'api_key_env':'SKY_FIXTURE_KEY'}),('runtime/profile.json',{})]:(self.base/n).write_text(json.dumps(v))
  (self.base/'sky.py').write_text(r"""import hashlib,json,time,sys
from pathlib import Path
cancel=Path(sys.argv[sys.argv.index('--cancel-file')+1])
assert '--task-stdin' in sys.argv
task=sys.stdin.buffer.read().decode('utf-8')
(cancel.parent/'worker-task.sha256').write_text(hashlib.sha256(task.encode()).hexdigest())
policy = Path(sys.argv[sys.argv.index('--mcp-input-policy') + 1]).read_bytes()
assert hashlib.sha256(policy).hexdigest() == sys.argv[sys.argv.index('--mcp-input-policy-sha256') + 1]
if task == 'media':
 assert json.loads(policy)['exclude_media']
if task == 'wait':
 while not cancel.exists():time.sleep(.02)
 print(json.dumps({'ok':False,'error':'CANCELLED'}));sys.exit(1)
run=Path(__file__).parent/'runs'/'run-fixture'
candidate=run/'state/prepared/workspace'
candidate.mkdir(parents=True,exist_ok=True)
data=b'print(7)\n'
(candidate/'code.py').write_bytes(data)
receipt=json.dumps({'revision':'fixture-revision','directories':[],
                    'files':{'code.py':hashlib.sha256(data).hexdigest()}}).encode()
(run/'state/VERIFIED-CANDIDATE.json').write_bytes(receipt)
print(json.dumps({'ok':True,'applied':False,'candidate':str(candidate),'artifacts':str(run),
                  'candidate_revision':'fixture-revision','candidate_receipt_sha256':hashlib.sha256(receipt).hexdigest()}))
""")
  self.project=self.root/'project';self.project.mkdir();(self.project/'code.py').write_text('print(1)\n')
  self.stub=argparse.Namespace(BASE=self.base,VERSION='fixture',verify=lambda:None,selected=sky.selected,read=sky.read,require_run_space=sky.require_run_space,
                                require_parent_feedback=lambda:None,candidate_receipt=sky.candidate_receipt,
                                scoped_inputs=sky.scoped_inputs,
                                validate_contract=lambda *args:None)
  self.args=argparse.Namespace(project=str(self.project),write=['code.py'],create=[],check=['python3 code.py'],check_timeout=10,max_jobs=2,max_parallel=1,codex=True)
  self.manager=None
 def tearDown(self):
  if self.manager:self.manager.close()
  self.tmp.cleanup()
 def install(self):
  r=agent.init(self.stub,self.args);self.policy=self.project/'.sky-agent/policy.json';return r
 def manager_open(self):
  self.manager=agent.Manager(self.stub,self.policy,agent.sha(self.policy));return self.manager

 def test_single_registration_preserves_existing_codex_settings(self):
  home=self.root/'codex-home'
  home.mkdir()
  config=home/'config.toml'
  original=b'model = "example"\n\n[features]\nmulti_agent_v2 = true\n'
  config.write_bytes(original)
  with patch.dict(os.environ,{'CODEX_HOME':str(home)}):
   args=argparse.Namespace(codex=True)
   result=agent.registration(self.stub,args)
   updated=config.read_bytes()
   self.assertTrue(updated.startswith(original))
   parsed=agent.tomllib.loads(updated.decode())
   self.assertTrue(parsed['features']['multi_agent_v2'])
   self.assertEqual(parsed['mcp_servers']['sky'],result['mcp'])
   self.assertEqual(result['mcp']['args'][-1],'--session-projects')
   self.assertEqual(agent.registration(self.stub,args),result)
   self.assertEqual(config.read_bytes(),updated)
   config.write_bytes(original+b'\n[mcp_servers.sky]\ncommand = "existing"\n')
   existing=config.read_bytes()
   with self.assertRaisesRegex(ValueError,'already has a Sky server'):
    agent.registration(self.stub,args)
   self.assertEqual(config.read_bytes(),existing)

 def test_session_delegation_accepts_two_unregistered_projects_and_rejects_scope_drift(self):
  self.manager=agent.Manager(self.stub)
  other=self.root/'other'
  other.mkdir()
  (other/'code.py').write_bytes(b'print(2)\n')
  for project in (self.project,other):
   (project/'acceptance.py').write_bytes(b'assert True\n')
  with patch.object(self.manager,'execute') as execute:
   for project in (self.project,other):
    request={'project':str(project),'request_id':project.name,'task':'Use the active project.',
             'write':['code.py'],'checks':['python3 acceptance.py'],'check_inputs':['acceptance.py']}
    state=self.manager.submit(request)
    self.manager.threads[-1].join(timeout=10)
    job=self.manager.jobs[project.name]
    job['final']={'state':'FAILED'}
    self.assertEqual(state['state'],'RUNNING')
    self.assertEqual(job['policy']['project'],str(project))
    self.assertEqual(job['policy']['scoped_inputs'],['acceptance.py','code.py'])
    self.assertEqual(job['policy']['check_inputs']['acceptance.py'],agent.sha(project/'acceptance.py'))
    self.assertEqual(self.manager.submit(request)['state'],'FAILED')
    with self.assertRaisesRegex(ValueError,'identity reused'):
     self.manager.submit(request | {'project':str(self.root)})
    self.assertEqual(sorted(path.name for path in project.iterdir()),['acceptance.py','code.py'])
   self.assertEqual(execute.call_count,2)
  with self.assertRaisesRegex(ValueError,'absolute path'):
   self.manager.submit(request | {'project':'relative','request_id':'invalid'})
  with self.assertRaisesRegex(ValueError,'agent instructions'):
   self.manager.submit(request | {'write':['AGENTS.md'],'request_id':'invalid'})
  self.assertNotIn('invalid',self.manager.jobs)

 def test_scoped_job_uses_pinned_inputs_before_spending_a_slot(self):
  (self.project/'acceptance.py').write_text('assert True\n')
  self.args.scoped=True
  self.args.check_input=['acceptance.py']
  self.args.max_jobs=1
  self.install()
  unrelated=self.project/'unrelated.bin'
  with unrelated.open('wb') as stream:stream.truncate(5*1024**2)
  manager=self.manager_open()
  self.assertEqual(manager.policy['scoped_inputs'],['acceptance.py','code.py'])
  with patch.object(self.stub,'validate_contract',side_effect=ValueError('Rejected by core')):
   with self.assertRaisesRegex(ValueError,'Rejected by core'):
    manager.submit({'request_id':'scoped','task':'Edit the selected file'})
  self.assertEqual(manager.jobs,{})
  manager.submit({'request_id':'scoped','task':'Edit the selected file'})
  manager.threads[0].join(timeout=10)
  self.assertFalse(manager.threads[0].is_alive())
  folder=manager.jobs['scoped']['folder']
  self.assertEqual(sky.read(manager.path)['scoped_inputs'],['acceptance.py','code.py'])
  self.assertEqual(manager.result({'request_id':'scoped'})['state'],'SUCCEEDED')
 def test_full_project_admission_rejects_before_reserving_job_and_returns_compact_result(self):
  self.args.max_jobs=1
  self.install()
  manager=self.manager_open()
  request={'request_id':'first','task':'Change the code.'}
  with patch.object(self.stub,'validate_contract',side_effect=ValueError('Rejected by core')):
   with self.assertRaisesRegex(ValueError,'Rejected by core'):
    manager.submit(request)
  self.assertEqual(manager.jobs,{})
  manager.submit(request)
  manager.threads[-1].join(timeout=10)
  self.assertEqual(manager.result({'request_id':'first'})['final']['state'],'SUCCEEDED')
  compact=manager.result({'request_id':'first','summary_only':True})
  self.assertEqual(compact['state'],'SUCCEEDED')
  self.assertNotIn('final',compact)
  self.assertGreater(compact['summary_json_bytes'],0)

 def test_media_exclusion_preserves_policy_between_preflight_and_worker(self):
  image=self.project/'large.PNG'
  with image.open('wb') as stream:stream.truncate(5*1024**2)
  with self.assertRaisesRegex(ValueError,'per-file limit'):
   self.install()
  self.args.exclude_media=True
  self.install()
  manager=self.manager_open()
  self.assertTrue(manager.policy['exclude_media'])
  manager.submit({'request_id':'media','task':'media'})
  manager.threads[0].join(timeout=10)
  self.assertEqual(manager.result({'request_id':'media'})['state'],'SUCCEEDED')
 def test_roundtrip_exact_existing_files(self):
  (self.project/'AGENTS.md').write_bytes(b'Original\r\n');(self.project/'.codex').mkdir();(self.project/'.codex/config.toml').write_bytes(b'model = "example"\n')
  self.install();agent.doctor(self.stub,self.args);agent.remove(self.stub,self.args)
  self.assertEqual((self.project/'AGENTS.md').read_bytes(),b'Original\r\n');self.assertEqual((self.project/'.codex/config.toml').read_bytes(),b'model = "example"\n')
 def test_remove_resumes_after_restoring_only_instructions(self):
  original=b'instructions';config=b'model="old"'
  (self.project/'AGENTS.md').write_bytes(original)
  (self.project/'.codex').mkdir()
  target=self.project/'.codex/config.toml';target.write_bytes(config)
  self.install()
  replace=os.replace
  def fail_second(stage,target_path):
   if target_path==target:raise OSError('injected')
   return replace(stage,target_path)
  with patch.object(agent.os,'replace',side_effect=fail_second),self.assertRaisesRegex(OSError,'injected'):
   agent.remove(self.stub,self.args)
  self.assertEqual((self.project/'AGENTS.md').read_bytes(),original)
  agent.remove(self.stub,self.args)
  self.assertEqual(target.read_bytes(),config)
 def test_new_files_removed(self):
  self.install();agent.remove(self.stub,self.args);self.assertFalse((self.project/'AGENTS.md').exists());self.assertFalse((self.project/'.codex').exists())
 def test_init_rolls_back_after_receipt_failure_and_retries(self):
  instructions=self.project/'AGENTS.md';instructions.write_bytes(b'Original\r\n')
  real_write=agent.write
  def fail_receipt(path,data):
   if path.name=='INSTALL.json':raise OSError('injected receipt failure')
   real_write(path,data)
  with patch.object(agent,'write',side_effect=fail_receipt), self.assertRaisesRegex(OSError,'injected'):
   self.install()
  self.assertEqual(instructions.read_bytes(),b'Original\r\n')
  self.assertFalse((self.project/'.sky-agent').exists())
  self.assertFalse((self.project/'.codex').exists())
  self.install()
  self.assertTrue(agent.doctor(self.stub,self.args)['ok'])
 def test_existing_agent_settings_unchanged(self):
  (self.project/'.codex').mkdir();p=self.project/'.codex/config.toml';p.write_text('[agents]\nmax_threads=4\n');b=p.read_bytes()
  self.install()
  config=agent.tomllib.loads(p.read_text())
  self.assertEqual(config['agents'],{'max_threads':4})
  agent.remove(self.stub,self.args)
  self.assertEqual(p.read_bytes(),b);self.assertFalse((self.project/'.sky-agent').exists())
 def test_existing_feature_settings_unchanged(self):
  (self.project/'.codex').mkdir();p=self.project/'.codex/config.toml';p.write_text('[features]\nmulti_agent_v2=true\n');b=p.read_bytes()
  with self.assertRaises(ValueError):self.install()
  self.assertEqual(p.read_bytes(),b);self.assertFalse((self.project/'.sky-agent').exists())
 def test_both_native_backends_explicitly_disabled(self):
  self.install();config=agent.tomllib.loads((self.project/'.codex/config.toml').read_text())
  self.assertEqual(config['features'],{'multi_agent':False,'multi_agent_v2':False});self.assertNotIn('agents',config)
  self.assertEqual(config['mcp_servers']['sky']['tool_timeout_sec'],720)
  instruction=(self.project/'AGENTS.md').read_text()
  self.assertIn('// @exec: {"yield_time_ms": 720000}',instruction)
 def test_policy_drift_refuses_submit(self):
  self.install();m=self.manager_open();self.policy.write_text('{}')
  with self.assertRaises(ValueError):m.submit({'request_id':'a','task':'task'})
 def test_backup_drift_refuses_restore(self):
  (self.project/'AGENTS.md').write_text('original');self.install();(self.project/'.sky-agent/AGENTS.original').write_text('tampered')
  with self.assertRaises(ValueError):agent.remove(self.stub,self.args)
  self.assertIn(agent.MARKER,(self.project/'AGENTS.md').read_text())
 def test_unknown_integration_file_preserved(self):
  self.install();(self.project/'.sky-agent/user.txt').write_text('keep')
  with self.assertRaises(ValueError):agent.remove(self.stub,self.args)
 def test_no_worker_policy_edits(self):
  self.args.write=['AGENTS.md'];(self.project/'AGENTS.md').write_text('x')
  with self.assertRaises(ValueError):self.install()
 def test_duplicate_is_idempotent_and_terminal(self):
  self.install();m=self.manager_open();a={'request_id':'a','task':'task'};m.submit(a)
  for t in m.threads:t.join(10)
  self.assertEqual(m.submit(a)['state'],'SUCCEEDED');self.assertEqual(len(list(m.root.glob('job-*'))),1)
  with self.assertRaises(ValueError):m.submit(a|{'task':'different'})
 def test_scope_override_rejected(self):
  self.install();m=self.manager_open()
  for k in ['write','apply','model','max_jobs','checks']:
   with self.assertRaises(ValueError):m.submit({'request_id':'a','task':'task',k:True})
  self.assertEqual(len(m.jobs),0)
 def test_invalid_task_does_not_spend_last_job(self):
  self.args.max_jobs=1;self.install();m=self.manager_open()
  for task in ('x'*1001,' ','x\x00','\ud800'):
   with self.assertRaisesRegex(ValueError,'Unicode characters'):
    m.submit({'request_id':'invalid','task':task})
  self.assertEqual(list(m.root.glob('job-*')),[])
  m.submit({'request_id':'valid','task':'🚀'*1000})
  m.threads[0].join(10)
  self.assertEqual(m.status({'request_id':'valid'})['state'],'SUCCEEDED')
 def test_sky_run_reports_snapshot_limit_before_registering_job(self):
  self.install()
  with (self.project/'large.zip').open('wb') as stream:
   stream.truncate(4*1024**2+1)
  requests=[
   {'jsonrpc':'2.0','id':1,'method':'initialize'},
   {'jsonrpc':'2.0','id':2,'method':'tools/call','params':{
    'name':'sky_run','arguments':{'request_id':'oversize','task':'Update code.py'}}}
  ]
  incoming=io.BytesIO(b''.join(json.dumps(request).encode()+b'\n' for request in requests))
  outgoing=io.StringIO()
  args=argparse.Namespace(policy=self.policy,policy_sha256=agent.sha(self.policy))
  with patch('sys.stdin',argparse.Namespace(buffer=incoming)), patch('sys.stdout',outgoing):
   agent.serve(self.stub,args)
  reply=json.loads(outgoing.getvalue().splitlines()[1])
  self.assertEqual(reply['id'],2)
  self.assertTrue(reply['result']['isError'])
  self.assertIn('per-file limit exceeded: "large.zip" is 4,194,305 bytes',reply['result']['content'][0]['text'])
  self.assertEqual(list((self.base/'runs').glob('agent-*/job-*')),[])
 def test_excess_scope_fails_before_install(self):
  for i in range(64):
   path=f'f{i}.py';(self.project/path).write_text('pass');self.args.write.append(path)
  with self.assertRaisesRegex(ValueError,'64 distinct'):
   self.install()
  self.args.write.pop()
  self.args.check*=17
  with self.assertRaisesRegex(ValueError,'16 acceptance'):
   self.install()
  self.assertFalse((self.project/'.sky-agent').exists())
 def test_insufficient_disk_does_not_register_a_job(self):
  self.args.max_jobs=1;self.install();m=self.manager_open()
  usage=argparse.Namespace(free=sky.MIN_RUN_DISK_BYTES-1)
  with patch.object(sky.shutil,'disk_usage',return_value=usage),self.assertRaisesRegex(ValueError,'5 GiB free'):
   m.submit({'request_id':'low-disk','task':'valid'})
  self.assertEqual(list(m.root.glob('job-*')),[])
  usage.free+=1
  with patch.object(sky.shutil,'disk_usage',return_value=usage):
   m.submit({'request_id':'ready','task':'valid'})
   m.threads[0].join(10)
  self.assertEqual(m.status({'request_id':'ready'})['state'],'SUCCEEDED')
 def test_cli_stderr_reason_reaches_terminal_mcp_and_redacts_key(self):
  (self.base/'sky.py').write_text(
   "import json,os,sys\nprint(json.dumps({'ok':False,'error':'Contract seal failed: '+os.environ['SKY_FIXTURE_KEY'],"
   "'next_step':'Check the selected input path'}),file=sys.stderr);sys.exit(2)\n")
  self.install();m=self.manager_open();results=[]
  with patch.dict(os.environ,{'SKY_FIXTURE_KEY':'example-secret'}):
   m.submit_and_notify({'request_id':'bad','task':'valid'},results.append)
   m.threads[0].join(10)
  self.assertEqual(results[0]['state'],'FAILED')
  self.assertEqual(results[0]['error'],'Contract seal failed: [redacted]')
  self.assertEqual(results[0]['next_step'],'Check the selected input path')
 def test_parallel_limit_and_real_cancel(self):
  self.install();m=self.manager_open();m.submit({'request_id':'a','task':'wait'})
  with self.assertRaises(ValueError):m.submit({'request_id':'b','task':'task'})
  m.cancel({'request_id':'a'});m.threads[0].join(10);self.assertEqual(m.status({'request_id':'a'})['state'],'CANCELLED')
 def test_cli_timeout_is_failed_even_with_late_cancel_flag(self):
  (self.base/'sky.py').write_text(
   "import json,sys\nfrom pathlib import Path\n"
   "Path(sys.argv[sys.argv.index('--cancel-file')+1]).touch()\n"
   "print(json.dumps({'ok':False,'status':'TIMEOUT','error':'CHECK_TIMEOUT','timed_out_checks':['acceptance']}));sys.exit(1)\n")
  self.install();m=self.manager_open();results=[]
  m.submit_and_notify({'request_id':'a','task':'wait'},results.append)
  m.threads[0].join(10)
  status=m.status({'request_id':'a'})
  self.assertTrue(status['cancel_requested'])
  for result in (status, results[0]):
   self.assertEqual((result['state'],result['status'],result['error']),('FAILED','TIMEOUT','CHECK_TIMEOUT'))
   self.assertEqual(result['timed_out_checks'],['acceptance'])
 def test_run_defers_result_and_allows_cancellation(self):
  self.install();m=self.manager_open();results=[]
  args={'request_id':'a','task':'wait'}
  m.submit_and_notify(args,results.append)
  self.assertEqual(results,[])
  with self.assertRaisesRegex(ValueError,'already awaits'):
   m.submit_and_notify(args,results.append)
  m.cancel({'request_id':'a'})
  m.threads[0].join(10)
  self.assertEqual([r['state'] for r in results],['CANCELLED'])
  self.assertTrue((Path(results[0]['evidence_directory'])/'FINAL.json').is_file())
  m.submit_and_notify(args,results.append)
  self.assertEqual(results[0],results[1])
  self.assertEqual(len(m.jobs),1)
 def test_run_requires_no_parent_feedback(self):
  self.args.parent_feedback=True;self.install();m=self.manager_open()
  with self.assertRaisesRegex(ValueError,'asynchronous'):
   m.submit_and_notify({'request_id':'a','task':'task'},lambda result:None)
  self.assertEqual(m.jobs,{})
 def test_close_drains_real_child(self):
  self.install();m=self.manager_open();m.submit({'request_id':'a','task':'wait'});m.close();self.assertEqual(m.status({'request_id':'a'})['state'],'CANCELLED');self.assertTrue(all(not t.is_alive() for t in m.threads))
 def test_lifetime_budget_survives_restart(self):
  self.args.max_jobs=1;self.install();m=self.manager_open();m.submit({'request_id':'a','task':'task'});m.threads[0].join(10);m.close();m=self.manager_open()
  with self.assertRaises(ValueError):m.submit({'request_id':'b','task':'task'})
 def test_no_second_server_or_unfinished_replay(self):
  self.install();m=self.manager_open()
  with self.assertRaises(FileExistsError):agent.Manager(self.stub,self.policy,agent.sha(self.policy))
  m.close()
  job=m.root/'job-unfinished';job.mkdir()
  (job/'REQUEST.json').write_text('{"request_id":"x","task":"x"}')
  (m.root/'SERVER.lock').write_text('{"pid":3}')
  abandoned = """from pathlib import Path
import os, sys
sys.path[:0] = [sys.argv[1], sys.argv[1]+'/runtime']
from file_updates import exclusive_lock
guard = exclusive_lock(Path(sys.argv[2]))
os._exit(41)
"""
  rc=subprocess.run([sys.executable,'-B','-c',abandoned,str(HERE),str(m.lock_path)],timeout=10)
  self.assertEqual(rc.returncode,41)
  m=self.manager_open();results=[]
  m.submit_and_notify({'request_id':'x','task':'x'},results.append)
  self.assertEqual(results[0]['state'],'INTERRUPTED')
  self.assertEqual(results[0]['usage'],{'state':'unknown'})
  self.assertTrue((job/'CANCEL').is_file())
  self.assertTrue((job/'FINAL.json').is_file())
  self.assertFalse(m.threads)
  m.submit({'request_id':'y','task':'valid'})
  m.threads[0].join(10)
  self.assertEqual(m.status({'request_id':'y'})['state'],'SUCCEEDED')

 def test_delivery_rejects_changed_and_missing_candidate(self):
  self.install();m=self.manager_open();args={'request_id':'verified','task':'valid'}
  m.submit(args);m.threads[0].join(10)
  results=[];m.submit_and_notify(args,results.append)
  self.assertEqual(results[-1]['state'],'SUCCEEDED')
  self.assertRegex(results[-1]['candidate_receipt_sha256'],r'^[0-9a-f]{64}$')
  candidate=Path(results[-1]['candidate'])
  (candidate/'code.py').write_bytes(b'print(8)\n')
  m.submit_and_notify(args,results.append)
  self.assertEqual(results[-1]['state'],'FAILED')
  self.assertNotIn('candidate',results[-1])
  self.assertIn('CANDIDATE_INVALIDATED',results[-1]['error'])
  candidate.rename(candidate.with_name('moved'))
  latest=m.result({'request_id':'verified'})
  self.assertEqual(latest['state'],'FAILED')
  self.assertEqual(latest['final']['state'],'FAILED')
  self.assertEqual(len(m.threads),1)

 def test_changed_pinned_acceptance_input_does_not_spend_job(self):
  check=self.project/'acceptance.py'
  check.write_bytes(b'assert True')
  self.args.check=['python3 acceptance.py'];self.args.check_input=['acceptance.py']
  self.install();m=self.manager_open()
  check.write_bytes(b'assert False')
  with self.assertRaisesRegex(ValueError,'Pinned acceptance inputs have changed'):
   m.submit({'request_id':'changed','task':'valid'})
  self.assertFalse(m.jobs)

 def test_feedback_capability_is_checked_before_onboarding(self):
  self.args.parent_feedback=True
  with patch.object(self.stub,'require_parent_feedback',side_effect=ValueError('No native support')), self.assertRaisesRegex(ValueError,'No native support'):
   self.install()
  self.assertFalse((self.project/'.sky-agent').exists())
 def pending_fixture(self):
  self.args.parent_feedback=True;self.install();m=self.manager_open()
  folder=m.root/'job-fixture';folder.mkdir();run=self.base/'runs/run-fixture';state=run/'state';state.mkdir(parents=True)
  (folder/'PARENT-CHANNEL.json').write_text(json.dumps({'run':str(run),'state':str(state),'schema':1}))
  request={'round':1,'worker_pid':123,'state':'AWAITING_REVIEW','candidate':str(state/'prepared/workspace'),'files':{},'tool_results':[]}
  path=state/'parent-review-0001.request.json';path.write_text(json.dumps(request))
  m.jobs['x']={'folder':folder,'request':{'request_id':'x','task':'fixture'}}
  return m,state
 def test_feedback_binds_one_round_and_rejects_replay(self):
  m,state=self.pending_fixture();r=m.review({'request_id':'x'})
  self.assertEqual(m.status({'request_id':'x'})['state'],'AWAITING_REVIEW')
  args={'request_id':'x','round':1,'request_sha256':r['request_sha256'],'decision':'revise','feedback':'Fix Unicode aggregation'}
  with self.assertRaises(ValueError):m.feedback(args|{'request_sha256':'wrong'})
  with self.assertRaises(ValueError):m.feedback(args|{'round':True})
  self.assertFalse((state/'parent-review-0001.reply.json').exists())
  self.assertEqual(m.feedback(args)['state'],'RUNNING')
  self.assertEqual(json.loads((state/'parent-review-0001.reply.json').read_text())['feedback'],args['feedback'])
  with self.assertRaises(ValueError):m.feedback(args)
  self.assertEqual(len(m.jobs),1)
  m.jobs['x']['final']={'state':'FAILED'}
 def test_feedback_cannot_rebind_candidate(self):
  m,state=self.pending_fixture();path=state/'parent-review-0001.request.json';v=json.loads(path.read_text());v['candidate']=str(self.project);path.write_text(json.dumps(v))
  with self.assertRaises(ValueError):m.review({'request_id':'x'})
  m.jobs['x']['final']={'state':'FAILED'}
 def test_tools_feedback_is_explicit_opt_in(self):
  wait='// @exec: {"yield_time_ms": 720000}'
  for feedback,expected in [(False,{'sky_run','sky_run_plan'}),(True,set())]:
   descriptions={t['name']:t['description'] for t in agent.tools(feedback)}
   self.assertEqual({name for name,text in descriptions.items() if wait in text},expected)
   self.assertEqual({'sky_run','sky_run_plan'}.intersection(descriptions),expected)
   for name in expected:
    self.assertIn('check isError',descriptions[name])
    self.assertIn('require state SUCCEEDED',descriptions[name])
   self.assertEqual(len(descriptions),7)
 def test_tools_expose_no_authority_overrides(self):
  tools={t['name']:t['inputSchema'] for t in agent.tools()};self.assertEqual(len(tools),7)
  for name in ('sky_submit','sky_run'):
   expected={'request_id','task'} | ({'summary_only'} if name=='sky_run' else set())
   self.assertEqual(set(tools[name]['properties']),expected);self.assertFalse(tools[name]['additionalProperties'])
   self.assertEqual(tools[name]['properties']['task']['maxLength'],1000)
  self.assertEqual(set(tools['sky_run_plan']['properties']), {'request_id', 'steps', 'summary_only'})
  self.assertFalse(tools['sky_run_plan']['additionalProperties'])
  for name, payload in [('sky_run',{'task':'prepare'}),('sky_run_plan',{'steps':['prepare']})]:
   args={'request_id':'same',**payload}
   for value in (True,False):
    self.assertEqual(agent.terminal_submission(name,args|{'summary_only':value}),agent.terminal_submission(name,args))
   with self.assertRaisesRegex(ValueError,'boolean'):
    agent.terminal_submission(name,args|{'summary_only':1})
 def test_utf8_task_survives_real_worker_process(self):
  self.install();m=self.manager_open()
  task='Исправь "разбор" 🛠\nОставь буквальный \\u0410 и \\n. '
  m.submit({'request_id':'utf8','task':task})
  m.threads[0].join(10)
  self.assertEqual(m.status({'request_id':'utf8'})['state'],'SUCCEEDED')
  digest=m.jobs['utf8']['folder']/'worker-task.sha256'
  self.assertEqual(digest.read_text(),hashlib.sha256(task.encode()).hexdigest())
 def test_utf8_task_reader_validates_bytes_and_character_count(self):
  task='🛠'*1000
  self.assertEqual(agent.read_task(io.BytesIO(task.encode())),task)
  for raw in ('🛠'.encode()*1001,'я'.encode()*1001,b'a\x00',b'\xff',b'\n'):
   with self.assertRaises(ValueError):
    agent.read_task(io.BytesIO(raw))
 def test_run_rejects_malformed_stdin_before_installation_checks(self):
  cmd=[sys.executable,'-I','-B',str(HERE/'sky.py'),'run','--project',str(self.project),
       '--check','python3 code.py','--task-stdin']
  result=subprocess.run(cmd,input=b'\xff',capture_output=True,timeout=10)
  self.assertEqual(result.returncode,2,result.stderr)
  self.assertIn('valid UTF-8',json.loads(result.stderr)['error'])
 def test_handoff_profile_is_local_and_narrows_mcp_tools(self):
  self.args.codex_handoff_only=True
  entry=self.install()['mcp']
  import tomllib
  config=tomllib.loads((self.project/'.codex/config.toml').read_text())
  self.assertEqual(config['sandbox_mode'],'read-only')
  self.assertEqual(config['web_search'],'disabled')
  self.assertFalse(config['agents']['enabled'])
  self.assertNotIn('multi_agent',config['features'])
  self.assertFalse(config['features']['shell_tool'])
  self.assertFalse(config['features']['unified_exec'])
  self.assertEqual(config['mcp_servers']['sky']['enabled_tools'],entry['enabled_tools'])
  self.assertEqual({t['name'] for t in agent.tools(handoff_only=True)},agent.HANDOFF_TOOLS)
  self.assertTrue(self.manager_open().policy['handoff_only'])
 def test_plan_uses_one_job_and_rejects_invalid_steps_without_spending_budget(self):
  self.args.max_jobs=1;self.install();m=self.manager_open()
  args={'request_id':'plan','steps':['Fix option parsing','Preserve current environment behavior']}
  for bad in (args|{'steps':[]}, args|{'steps':['a'*500]*2}, args|{'steps':['valid',42]}, args|{'write':['x.py']}):
   with self.assertRaises(ValueError):
    agent.plan_submission(bad)
  self.assertEqual(len(m.jobs),0)
  submission=agent.plan_submission(args)
  self.assertEqual(submission['task'],'1. Fix option parsing\n2. Preserve current environment behavior')
  result=m.submit(submission)
  self.assertEqual(m.submit(submission)['request_id'],result['request_id'])
  self.assertEqual(len(m.jobs),1)
  with self.assertRaises(ValueError):
   m.submit(agent.plan_submission(args|{'steps':['Different instructions']}))
if __name__=='__main__':unittest.main()
