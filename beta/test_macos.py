"""macOS platform boundary regressions; fixtures contain no provider requests."""
import copy,importlib.util,json,os,socket,struct,sys,tempfile,unittest
from pathlib import Path
from unittest.mock import patch
if os.name == "nt":
 raise unittest.SkipTest("macOS engine tests require POSIX APIs")
HERE=Path(__file__).resolve().parent
sys.path.insert(0,str(HERE/'runtime'))
import macos_engine as engine
from image_profile_macos import make_profile,matches_image
import oci_macos as oci

def image():
 return {'Id':'sha256:'+'a'*64,'Architecture':'arm64','Os':'linux','Config':{'Env':['PATH=/bin'],'Volumes':None},'RootFS':{'Type':'layers','Layers':['sha256:'+'b'*64]}}

def boundary(e):
 return {'Id':'d'*64,'Name':e.name,'Image':'a'*64,'OCIRuntime':'crun','EffectiveCaps':None,'BoundingCaps':None,'Mounts':[],
  'Config':{'Image':e.profile['image'],'User':'1000:1000','Entrypoint':['/usr/local/bin/python3'],'Cmd':e.keepalive_argv,'WorkingDir':'/work','Env':[k+'='+v for k,v in (dict(x.split('=',1) for x in e.profile['image_env'])|oci.CONTAINER_ENV|{'container':'podman'}).items()],'Healthcheck':{'Test':['NONE']},'Labels':{'sky.study.owner':oci.OWNER}},
  'HostConfig':{'NetworkMode':'none','ReadonlyRootfs':True,'CapDrop':['ALL'],'CapAdd':None,'SecurityOpt':['no-new-privileges'],'Privileged':False,'PidMode':'private','IpcMode':'private','UTSMode':'private','CgroupMode':'private','UsernsMode':'','PidsLimit':128,'Memory':2048*oci.MIB,'MemorySwap':2048*oci.MIB,'CpuPeriod':100000,'CpuQuota':200000,'NanoCpus':2000000000,'Tmpfs':{k:v+',rprivate' for k,v in oci.TMPFS.items()},'RestartPolicy':{'Name':'no'},'LogConfig':{'Type':'none'}}}

class MacProfileTests(unittest.TestCase):
 def test_native_arm64_image_is_exact(self):
  i=image();p=make_profile(i,'/owned');self.assertTrue(matches_image(p,i));i['Id']=i['Id'][7:];self.assertTrue(matches_image(p,i))
 def test_image_config_and_architecture_drift_rejected(self):
  i=image();p=make_profile(i,'/owned')
  for key,value in [('Architecture','amd64'),('RootFS',{'Type':'layers','Layers':['sha256:'+'c'*64]}),('Config',{'Env':['PATH=/evil'],'Volumes':None})]:
   with self.subTest(key=key):j=copy.deepcopy(i);j[key]=value;self.assertFalse(matches_image(p,j))
 def test_volume_and_root_identity_rejected(self):
  i=image();i['Config']['Volumes']={'/host':{}}
  with self.assertRaises(ValueError):make_profile(i,'/owned')
  p=make_profile(image(),'/owned');p['uid']=0
  with self.assertRaises(ValueError):matches_image(p,image())
 def test_remote_engine_endpoint_rejected(self):
  for uri in ['ssh://root@host/run/podman.sock','tcp://127.0.0.1:2375']:
   with self.subTest(uri=uri),patch.object(Path,'is_file',return_value=True),patch.object(Path,'stat',return_value=type('M',(),{'st_uid':os.geteuid(),'st_gid':os.getgid(),'st_mode':0o100755})()):
    with self.assertRaises(ValueError):engine.validate({'schema':1,'kind':'podman','binary':'/usr/bin/podman','uri':uri})
 def test_engine_config_schema_rejects_extra_authority(self):
  with self.assertRaises(ValueError):engine.validate({'schema':1,'kind':'podman','binary':'/usr/bin/podman','uri':'unix:///x','privileged':True})

 def test_socket_diagnostics_preserve_private_socket_policy(self):
  with tempfile.TemporaryDirectory() as temp:
   path=Path(temp).resolve()/'engine.sock'
   cli=Path('/usr/bin/docker')
   config={'schema':1,'kind':'docker','binary':str(cli),'uri':'unix://'+str(path)}
   real_resolve=Path.resolve
   def fixture_resolve(item, *args, **kwargs):
    return real_resolve(Path('/usr/bin/true') if item==cli else item, *args, **kwargs)
   with patch.object(Path,'is_file',return_value=True),patch.object(Path,'resolve',fixture_resolve):
    with self.assertRaisesRegex(ValueError,'socket is missing'):
     engine.validate(config)
    with socket.socket(socket.AF_UNIX) as local:
     local.bind(str(path))
     path.chmod(0o755)
     with self.assertRaisesRegex(engine.SocketPolicyError,r'mode 0755'):
      engine.validate(config)
     path.chmod(0o700)
     self.assertEqual(engine.validate(config),config)

class MacAttestationTests(unittest.TestCase):
 def setUp(self):
  self.e=oci.OCIEnvironment.__new__(oci.OCIEnvironment);self.e.profile=make_profile(image(),'/owned');self.e.name='sky-v359-test';self.e.keepalive_argv=['-I','-B','-c','import time;time.sleep(60)'];self.e._save=lambda *a:None
 def test_expected_podman_boundary_passes(self):self.e._attest_podman(boundary(self.e))
 def test_authority_drift_fails_closed(self):
  cases=[('HostConfig','NetworkMode','host'),('HostConfig','ReadonlyRootfs',False),('HostConfig','CapAdd',['SYS_ADMIN']),('HostConfig','SecurityOpt',[]),('HostConfig','Privileged',True),('HostConfig','PidMode','host'),('HostConfig','IpcMode','host'),('HostConfig','UTSMode','host'),('HostConfig','CgroupMode','host'),('HostConfig','UsernsMode','host'),('HostConfig','Memory',0),('HostConfig','MemorySwap',-1),('HostConfig','CpuQuota',-1),('HostConfig','NanoCpus',0),('HostConfig','PidsLimit',0),('HostConfig','Binds',['/host:/host']),('HostConfig','Devices',[{'PathOnHost':'/dev/disk0'}]),('HostConfig','GroupAdd',['0']),('HostConfig','PortBindings',{'80':[]}),('HostConfig','Dns',['1.1.1.1']),('HostConfig','RestartPolicy',{'Name':'always'}),('HostConfig','LogConfig',{'Type':'journald'}),('HostConfig','Tmpfs',{}),('Config','User','0:0'),('Config','Env',['SECRET=leak']),('Config','Volumes',{'/volume':{}}),('Config','WorkingDir','/'),('Config','Entrypoint',['/bin/sh']),('Config','Labels',{}),('Config','Healthcheck',{'Test':['CMD','curl','example.com']})]
  for area,key,value in cases:
   with self.subTest(area=area,key=key):
    x=boundary(self.e);x[area][key]=value
    with self.assertRaises(RuntimeError):self.e._attest_podman(x)
 def test_implicit_tmpcopyup_rejected(self):
  x=boundary(self.e);x['HostConfig']['Tmpfs']['/work']+=',tmpcopyup'
  with self.assertRaises(RuntimeError):self.e._attest_podman(x)
 def test_actual_process_boundary_required(self):
  data={'uid':1000,'gid':1000,'groups':[1000],'status':{'CapEff':'0','CapBnd':'0','NoNewPrivs':'1','Seccomp':'2'},'root_readonly':True,'interfaces':['lo']}
  with patch.object(self.e,'_require',return_value=type('R',(),{'stdout':json.dumps(data).encode()})()):self.e._runtime_attest()
  for field,value in [('uid',0),('groups',[0,1000]),('root_readonly',False),('interfaces',['lo','eth0'])]:
   with self.subTest(field=field):
    bad=copy.deepcopy(data);bad[field]=value
    with patch.object(self.e,'_require',return_value=type('R',(),{'stdout':json.dumps(bad).encode()})()),self.assertRaises(RuntimeError):self.e._runtime_attest()
  for field,value in [('CapEff','1'),('CapBnd','1'),('NoNewPrivs','0'),('Seccomp','0')]:
   with self.subTest(field=field):
    bad=copy.deepcopy(data);bad['status'][field]=value
    with patch.object(self.e,'_require',return_value=type('R',(),{'stdout':json.dumps(bad).encode()})()),self.assertRaises(RuntimeError):self.e._runtime_attest()

 def test_private_candidate_readonly_projection_remains_strict(self):
  with tempfile.TemporaryDirectory() as tmp:
   project=Path(tmp).resolve();(project/'new.py').write_text('value=1\n');(project/'new.py').chmod(0o600)
   e=self.e;e.project=project;e.before=oci.snapshot(project);e.readonly=True;e.scope_valid=True
   good={'files':copy.deepcopy(e.before),'directories':[],'invalid_paths':[]};good['files']['new.py']['mode']=0o444
   e._deliver(good);self.assertTrue(e.scope_valid);self.assertEqual((project/'new.py').stat().st_mode&0o777,0o600)
   for kind in ['writable','changed','extra','directory','invalid']:
    with self.subTest(kind=kind):
     bad=copy.deepcopy(good);e.scope_valid=True
     if kind=='writable':bad['files']['new.py']['mode']=0o644
     elif kind=='changed':bad['files']['new.py']['sha256']='0'*64
     elif kind=='extra':bad['files']['extra.py']=copy.deepcopy(bad['files']['new.py'])
     elif kind=='directory':bad['directories']=['extra']
     else:bad['invalid_paths']=['new.py']
     e._deliver(bad);self.assertFalse(e.scope_valid)

if __name__=='__main__':unittest.main()
