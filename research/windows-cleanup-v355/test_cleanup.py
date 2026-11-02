"""Regression of daemon-create/CLI-cancel race; no Docker/model/network calls."""
import importlib.util,json,subprocess,sys,threading,time,unittest
from pathlib import Path
from unittest.mock import patch
HERE=Path(__file__).resolve().parent

def module(path,name):
 s=importlib.util.spec_from_file_location(name,path);m=importlib.util.module_from_spec(s);s.loader.exec_module(m);return m
m=module(HERE/'oci_environment.py','candidate')
old=module(HERE.parents[1]/'windows_runtime/oci_environment.py','original')
class Daemon:
 def __init__(self,delay=.08,fail=False):self.delay=delay;self.fail=fail;self.container=False;self.started=threading.Event();self.finished=threading.Event();self.killed=False
 def popen(self,args,**kw):return Proc(self,args[2:])
class Proc:
 def __init__(self,d,args):
  self.d,self.args,self.returncode=d,args,None;self.done=threading.Event();self.dead=threading.Event();self.output=(b'',b'')
  if args[0]=='create':
   d.started.set()
   def finish():
    time.sleep(d.delay);d.container=not d.fail;d.finished.set()
    if not self.dead.is_set():self.returncode=1 if d.fail else 0;self.output=(b'' if d.fail else b'a'*64,b'failure' if d.fail else b'');self.done.set()
   threading.Thread(target=finish,daemon=True).start()
  else:
   if args[0]=='rm':d.container=False;self.output=(b'owned',b'')
   elif args[0]=='inspect':self.output=(json.dumps([{'Id':'a'*64}] if d.container else []).encode(),b'' if d.container else b'error: no such object: owned');self.returncode=0 if d.container else 1
   if self.returncode is None:self.returncode=0
   self.done.set()
 def communicate(self,stdin=None):self.done.wait();return self.output
 def poll(self):return self.returncode
 def wait(self,timeout=None):
  if not self.done.wait(timeout):raise subprocess.TimeoutExpired(self.args,timeout)
  return self.returncode
 def kill(self):self.d.killed=True;self.dead.set();self.returncode=-9;self.done.set()

def env(mod):
 x=mod.OCIEnvironment.__new__(mod.OCIEnvironment);x.cleaning=False;x.cancel_path=None;x.cli_env={};x.cli_stop_failed=False;x.create_settlement='not_dispatched';x.closed=False;x.created=False;x.creation_attempted=True;x.cleanup_verified=False;x.name='owned';x.saved={};x._save=lambda n,v:x.saved.__setitem__(n,v);return x
class Tests(unittest.TestCase):
 def run_case(self,mod,*,cancel=True,timeout=1,delay=.08):
  d=Daemon(delay);x=env(mod)
  with patch.object(mod,'NATIVE_WINDOWS',True),patch.object(mod,'marker_present',lambda _:cancel and d.started.is_set()),patch.object(mod.subprocess,'Popen',d.popen):
   try:x._docker(['create'],timeout)
   except (mod.CancellationRequested,subprocess.TimeoutExpired):pass
   x.close();d.finished.wait(1)
  return x,d
 def test_original_reproduces_false_success(self):
  x,d=self.run_case(old);self.assertTrue(x.saved['CLEANUP.json']['removed']);self.assertTrue(d.container)
 def test_candidate_waits_late_create_then_removes(self):
  x,d=self.run_case(m);self.assertFalse(d.container);self.assertFalse(d.killed);self.assertTrue(x.cleanup_verified);self.assertEqual(x.create_settlement,'confirmed')
 def test_timeout_settles_then_removes(self):
  x,d=self.run_case(m,cancel=False,timeout=.01);self.assertFalse(d.container);self.assertTrue(x.cleanup_verified)
 def test_normal_create_and_close(self):
  x,d=self.run_case(m,cancel=False);self.assertFalse(d.container);self.assertTrue(x.cleanup_verified)
 def test_uncertain_create_never_acknowledges_absence(self):
  x=env(m);x.create_settlement='uncertain';x._docker=lambda argv,timeout:subprocess.CompletedProcess(argv,1,b'[]',b'error: no such object: owned')
  with self.assertRaises(RuntimeError):x.close()
  self.assertFalse(x.saved['CLEANUP.json']['removed'])
  with self.assertRaises(RuntimeError):x.close()
 def test_present_after_rm_fails(self):
  x=env(m);x.create_settlement='confirmed';x._docker=lambda argv,timeout:subprocess.CompletedProcess(argv,0,b'[{"Id":"abc"}]',b'')
  with self.assertRaises(RuntimeError):x.close()
 def test_pre_dispatch_cancel_is_not_dispatched(self):
  x=env(m)
  with patch.object(m,'NATIVE_WINDOWS',True),patch.object(m,'marker_present',lambda _:True),patch.object(m.subprocess,'Popen') as pop:
   with self.assertRaises(m.CancellationRequested):x._docker(['create'],1)
   pop.assert_not_called();self.assertEqual(x.create_settlement,'not_dispatched')
 def test_noncreate_cancel_still_terminates_promptly(self):
  x=env(m);d=Daemon()
  with patch.object(m,'NATIVE_WINDOWS',True),patch.object(m,'marker_present',lambda _:d.started.is_set()),patch.object(m.subprocess,'Popen',d.popen):
   # Dispatch represented by the fake create process, but invocation is non-create.
   original=d.popen
   with patch.object(m.subprocess,'Popen',lambda args,**kw:original([*args[:2],'create'],**kw)):
    started=time.monotonic()
    with self.assertRaises(m.CancellationRequested):x._docker(['exec'],1)
    self.assertLess(time.monotonic()-started,.07)
if __name__=='__main__':unittest.main(verbosity=2)
