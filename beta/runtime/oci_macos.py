"""Credential-free macOS transport to an existing local Linux OCI VM.

Native host process, native-architecture Linux checks; not native macOS isolation.
No pulls, VM configuration, daemon changes or host/project bind mounts.
"""
from __future__ import annotations

from image_profile_macos import validate_profile, matches_image
from macos_engine import load_engine, command_prefix
import base64
import hashlib
import json
import math
import os
from pathlib import Path
import re
import signal
import stat
import subprocess
import time
import uuid

PROFILE = Path(__file__).with_name('profile.json')
# Explicit operator-selected engine socket; no implicit daemon/config fallback.
FILES = frozenset(('TASK.md', 'solution.py', 'acceptance.py'))
OWNER = 'sky-closed-beta'
MIB = 1024 ** 2
TMPFS = {'/tmp': 'rw,nosuid,nodev,size=67108864,mode=1777',
         '/scratch': 'rw,exec,nosuid,nodev,size=1073741824,mode=1777',
         '/work': 'rw,nosuid,nodev,size=268435456,mode=1777'}
CONTAINER_ENV = {'HOME': '/scratch/home', 'PATH': '/usr/local/go/bin:/usr/local/cargo/bin:/usr/local/bin:/usr/bin:/bin',
                 'TMPDIR': '/tmp', 'LANG': 'C.UTF-8', 'PYTHONDONTWRITEBYTECODE': '1', 'RUSTUP_HOME': '/usr/local/rustup', 'CARGO_HOME': '/scratch/cargo', 'GOCACHE': '/scratch/go-cache', 'GOMODCACHE': '/opt/sky/go-mod', 'GOPROXY': 'off', 'GOTOOLCHAIN': 'local', 'GOMAXPROCS': '2', 'GOFLAGS': '-p=2', 'CARGO_BUILD_JOBS': '2', 'CARGO_NET_OFFLINE': 'true', 'npm_config_cache': '/scratch/npm', 'npm_config_offline': 'true'}


def digest(data):
    return hashlib.sha256(data).hexdigest()


def save(path, value):
    path = Path(path)
    temp = path.with_name(path.name + '.tmp-' + uuid.uuid4().hex)
    with temp.open('xb') as stream:
        os.chmod(temp, 0o600)
        stream.write(json.dumps(value, indent=2, ensure_ascii=False).encode() + b'\n')
        stream.flush()
        os.fsync(stream.fileno())
    os.replace(temp, path)


def canonical_path(path, *, existing=True):
    path = Path(path)
    if not path.is_absolute() or path.resolve(strict=existing) != path:
        raise ValueError('Ordinary absolute path without symlink components required')
    return path


def load_profile(profile=PROFILE):
    if isinstance(profile, dict):
        value = json.loads(json.dumps(profile))
    else:
        path = canonical_path(profile)
        mode = path.lstat()
        if (not stat.S_ISREG(mode.st_mode) or mode.st_nlink != 1
                or mode.st_uid not in (0, os.geteuid()) or mode.st_mode & 0o022):
            raise ValueError('Profile must be a trusted, non-writable regular file')
        value = json.loads(path.read_text())
    validate_profile(value)
    canonical_path(value['allowed_workspace_root'])
    return value


from general_project import snapshot, inventory, writable_paths, deliver


def resource_spec(profile=PROFILE, *, readonly=False):
    p = load_profile(profile)
    return {'experiment': OWNER, 'runtime': 'macOS OCI VM', 'platform': 'linux/' + p['architecture'],
            'image': p['image'], 'image_id': p['image_id'], 'user': f"{p['uid']}:{p['gid']}",
            'network': 'none', 'read_only_rootfs': True, 'cap_drop': ['ALL'],
            'no_new_privileges': True, 'pids_limit': 128, 'memory': 2048 * MIB,
            'memory_swap': 2048 * MIB, 'cpu_period': 100000, 'cpu_quota': 200000,
            'tmpfs': TMPFS, 'user_bind_mounts': [], 'image_volumes': 'forbidden',
            'docker_engine_generated_files': 'Docker-owned hostname/hosts/resolv files; no public/project/oracle bind',
            'host_credentials_in_container': False, 'image_environment': 'exact separately pinned Config.Env',
            'workspace_mode': 'root-owned readable snapshot, write bits stripped, directory0555; nonroot check process'
                              if readonly else 'private writable tmpfs, deliver only explicit registered writable files',
            'historical_arm64_equivalence': False, 'live_acceptance': False}


BOOTSTRAP = r'''
import base64,hashlib,json,os,pathlib,selectors,signal,subprocess,sys,time
p=json.load(sys.stdin); work=pathlib.Path('/work')
if p['op']=='hydrate':
    if p['readonly']:
        if os.getuid()!=0:raise RuntimeError('Readonly snapshot hydration requires owned root bootstrap')
    else:
        pathlib.Path('/scratch/home').mkdir(exist_ok=True)
    for name,row in p['files'].items():
        if not isinstance(name,str) or not name or pathlib.PurePosixPath(name).is_absolute() or pathlib.PurePosixPath(name).as_posix()!=name or any(x in ('..','.') for x in pathlib.PurePosixPath(name).parts) or chr(92) in name or ':' in name:raise RuntimeError('Unsafe input')
        data=base64.b64decode(row['body'],validate=True)
        if hashlib.sha256(data).hexdigest()!=row['sha256']:raise RuntimeError('Hydration digest mismatch')
        f=work/name;f.parent.mkdir(parents=True,exist_ok=True);f.write_bytes(data)
        # Readonly snapshots are root-owned. A newly delivered host file may be
        # 0600, so stripping write bits alone would deny the UID 1000 checker.
        # Keep every snapshot readable without granting write/ownership rights.
        f.chmod((row['mode']&~0o222)|0o444 if p['readonly'] else row['mode'])
    if p['readonly']:
        for d in sorted(work.rglob('*'),reverse=True):
            if d.is_dir():d.chmod(0o555)
        work.chmod(0o555)
    print(json.dumps({'hydrated':True}));sys.exit(0)
if p['op']!='execute':raise RuntimeError('Unknown bootstrap operation')
argv=p['argv'] if p.get('argv') is not None else ['/bin/sh','-c',p['command']]
proc=subprocess.Popen(argv,cwd='/work',stdin=subprocess.DEVNULL,stdout=subprocess.PIPE,
    stderr=subprocess.STDOUT,start_new_session=True,env=p['environment'])
selector=selectors.DefaultSelector();selector.register(proc.stdout,selectors.EVENT_READ)
chunks=[];size=0;timed=False;limited=False;deadline=time.monotonic()+p['timeout']
try:
    while selector.get_map():
        if time.monotonic()>=deadline:timed=True;break
        for key,_ in selector.select(min(.1,max(.001,deadline-time.monotonic()))):
            chunk=os.read(key.fileobj.fileno(),65536)
            if not chunk:selector.unregister(key.fileobj);continue
            room=1048576-size;chunks.append(chunk[:max(0,room)]);size+=len(chunk)
            if size>1048576:limited=True;break
        if limited:break
finally:
    selector.close()
    try:os.killpg(proc.pid,signal.SIGKILL)
    except ProcessLookupError:pass
    proc.wait()
files={};invalid=[];total=0;directories=[]
for f in sorted(work.rglob('*')):
    name=f.relative_to(work).as_posix()
    if f.is_symlink():invalid.append(name);continue
    if f.is_dir():directories.append(name);continue
    if not f.is_file():invalid.append(name);continue
    m=f.stat();total+=m.st_size
    if m.st_nlink!=1 or len(files)>=2048 or m.st_size>4194304 or total>33554432:invalid.append(name);continue
    data=f.read_bytes();files[name]={'body':base64.b64encode(data).decode(),
        'mode':m.st_mode&0o777,'sha256':hashlib.sha256(data).hexdigest()}
reason='Command timed out' if timed else ('Command output limit exceeded' if limited else '')
print(json.dumps({'output':b''.join(chunks).decode('utf-8','replace'),'returncode':-1 if reason else proc.returncode,
    'exception_info':reason,'timed_out':timed,'output_limited':limited,'files':files,'invalid_paths':invalid,'directories':directories}))
'''


class OCIEnvironment:
    def __init__(self, project, artifact_dir, profile=PROFILE, timeout=40, root_seconds=600,
                 *, readonly=False, submission_checker=None, writable=None):
        self.profile = load_profile(profile)
        self.engine = load_engine()
        self.project = canonical_path(project)
        self.artifact_dir = canonical_path(artifact_dir, existing=False)
        allowed = Path(self.profile['allowed_workspace_root'])
        if (not self.project.is_relative_to(allowed) or not self.artifact_dir.is_relative_to(allowed)
                or self.artifact_dir.is_relative_to(self.project) or self.project.is_relative_to(self.artifact_dir)):
            raise ValueError('Disjoint project/artifacts beneath registered workspace root required')
        if (type(root_seconds) not in (int, float) or not math.isfinite(root_seconds) or not 0 < root_seconds <= 1200
                or type(timeout) not in (int, float) or not math.isfinite(timeout) or not 0 < timeout <= 120):
            raise ValueError('Bounded root seconds and command timeout <=120 required')
        self.before = snapshot(self.project)
        self.writable = [] if readonly else writable_paths(writable, self.before)
        self.readonly = bool(readonly)
        self.submission_checker = submission_checker
        self.timeout, self.deadline = timeout, time.monotonic() + root_seconds
        self.closed = self.created = self.creation_attempted = False
        self.steps, self.scope_valid, self.invalid_paths = 0, True, []
        self.artifact_dir.mkdir(parents=True, exist_ok=False, mode=0o700)
        (self.artifact_dir / 'home').mkdir(mode=0o700)
        self.name = 'sky-v359-' + uuid.uuid4().hex
        self.cli_env = {'PATH': '/usr/bin:/bin', 'HOME': str(self.artifact_dir / 'home'),
                        'DOCKER_HOST': self.engine['uri'], 'LANG': 'C.UTF-8'}
        self._save('ENVIRONMENT.json', {'resource_spec': resource_spec(self.profile, readonly=self.readonly),
                   'name': self.name, 'profile_sha256': digest(json.dumps(self.profile, sort_keys=True).encode()),
                   'runtime_source_sha256': {p.name: digest(p.read_bytes()) for p in
                      (Path(__file__), Path(__file__).with_name('sky_oci_command.py')) if p.is_file()},
                   'model_calls': 0, 'service_mutated': False, 'project_host_mount': False})
        try:
            self._preflight()
            flags = self._create_argv(root_seconds)
            self._save('CREATE.json', {'argv': flags})
            self.creation_attempted = True
            result = self._docker(flags, 30)
            if result.returncode:
                raise RuntimeError('Docker create failed: ' + result.stderr.decode('utf-8', 'replace')[:1000])
            self.created = True
            observed = json.loads(self._require(['inspect', self.name], 15).stdout)[0]
            self._save('INSPECT.json', observed)
            self._attest_spec(observed)
            self._require(['start', self.name], 15)
            self._runtime_attest()
            self._json_exec({'op': 'hydrate', 'files': self.before, 'readonly': self.readonly}, 20,
                            root=self.readonly)
        except BaseException as exc:
            try:
                self.close()
            except BaseException as cleanup_error:
                if hasattr(exc, 'add_note'):
                    exc.add_note('Cleanup also failed: ' + str(cleanup_error)[:500])
            raise

    def _save(self, name, value):
        save(self.artifact_dir / name, value)

    def _docker(self, argv, timeout, stdin=None):
        proc = subprocess.Popen([*command_prefix(self.engine), *argv], env=self.cli_env,
                                stdin=subprocess.PIPE if stdin is not None else subprocess.DEVNULL,
                                stdout=subprocess.PIPE, stderr=subprocess.PIPE, start_new_session=True)
        try:
            out, err = proc.communicate(stdin, timeout=max(.01, timeout))
        except subprocess.TimeoutExpired:
            os.killpg(proc.pid, signal.SIGKILL)
            out, err = proc.communicate()
            raise subprocess.TimeoutExpired(argv, timeout, output=out, stderr=err)
        return subprocess.CompletedProcess(argv, proc.returncode, out, err)

    def _require(self, argv, timeout, stdin=None):
        result = self._docker(argv, timeout, stdin)
        if result.returncode:
            raise RuntimeError('Docker ' + argv[0] + ' failed: ' + result.stderr.decode('utf-8', 'replace')[:1000])
        return result

    def _preflight(self):
        info = json.loads(self._require(['info', '--format', '{{json .}}'], 15).stdout)
        host = info.get('host', {}) if self.engine['kind']=='podman' else info
        arch = host.get('arch') if self.engine['kind']=='podman' else host.get('Architecture')
        os_type = host.get('os') if self.engine['kind']=='podman' else host.get('OSType')
        if os_type != 'linux' or {'x86_64':'amd64','aarch64':'arm64'}.get(arch,arch) != self.profile['architecture']:
            raise RuntimeError('Engine/image platform mismatch')
        image = json.loads(self._require(['image', 'inspect', self.profile['image']], 15).stdout)[0]
        if not matches_image(self.profile, image):
            raise RuntimeError('Pinned image/config/rootfs absent or mismatched; pulling is forbidden')
        self._save('IMAGE.json', image)
        self._save('PREFLIGHT.json', {k: info.get(k) for k in ('OSType', 'Architecture', 'ServerVersion', 'SecurityOptions')} |
                   {'image_id': image['Id'], 'platform': 'linux/'+self.profile['architecture'], 'engine':self.engine['kind'], 'pull_performed': False,
                    'credentials_forwarded': False, 'historical_arm64_equivalence': False})

    def _create_argv(self, root_seconds):
        flags = ['create', '--name=' + self.name, '--label=sky.study.owner=' + OWNER,
                 '--pull=never', '--platform=linux/'+self.profile['architecture'], '--runtime='+('crun' if self.engine['kind']=='podman' else 'runc'), '--network=none', '--read-only',
                 '--cap-drop=ALL', '--security-opt=no-new-privileges',
                 '--user=' + str(self.profile['uid']) + ':' + str(self.profile['gid']),
                 '--ipc=private', '--cgroupns=private', '--pids-limit=128',
                 '--memory=2147483648', '--memory-swap=2147483648',
                 '--cpu-period=100000', '--cpu-quota=200000', '--restart=no', '--log-driver=none',
                 '--no-healthcheck', '--workdir=/work']
        if self.engine['kind']=='podman':
            # Remote Podman does not accept --runtime; attest the observed runtime.
            flags=[flag for flag in flags if not flag.startswith('--runtime=')]
            flags += ['--read-only-tmpfs=false','--http-proxy=false','--systemd=false','--sdnotify=ignore']
        flags += ['--tmpfs=' + path + ':' + options + (',notmpcopyup' if self.engine['kind']=='podman' else '') for path, options in TMPFS.items()]
        flags += ['--env=' + key + '=' + value for key, value in CONTAINER_ENV.items()]
        self.keepalive_argv = ['-I', '-B', '-c', 'import time; time.sleep(' + str(math.ceil(root_seconds) + 15) + ')']
        return flags + ['--entrypoint=/usr/local/bin/python3', self.profile['image'], *self.keepalive_argv]

    def _attest_spec(self, observed):
        if self.engine['kind']=='podman':
            return self._attest_podman(observed)
        config, host = observed.get('Config', {}), observed.get('HostConfig', {})
        expected_env = dict(x.split('=', 1) for x in self.profile['image_env']) | CONTAINER_ENV
        actual_env = config.get('Env') or []
        env_map = dict(x.split('=', 1) for x in actual_env if isinstance(x, str) and '=' in x)
        tmpfs = host.get('Tmpfs') or {}
        mounts = observed.get('Mounts') or []
        security = host.get('SecurityOpt') or []
        restart = host.get('RestartPolicy') or {}
        checks = {
            'owned_container_identity': observed.get('Name') == '/' + self.name
                                        and re.fullmatch('[0-9a-f]{64}', observed.get('Id', '')) is not None,
            'image_id': observed.get('Image') == self.profile['image_id'],
            'image_reference': config.get('Image') == self.profile['image'],
            'nonroot_uid_gid': config.get('User') == f"{self.profile['uid']}:{self.profile['gid']}",
            'entrypoint': config.get('Entrypoint') == ['/usr/local/bin/python3'],
            'keepalive_command': config.get('Cmd') == self.keepalive_argv,
            'cwd': config.get('WorkingDir') == '/work',
            'network_none': host.get('NetworkMode') == 'none',
            'readonly_rootfs': host.get('ReadonlyRootfs') is True,
            'capabilities_dropped': {x.upper() for x in host.get('CapDrop') or []} == {'ALL'} and not host.get('CapAdd'),
            'no_new_privileges': security in (['no-new-privileges'], ['no-new-privileges:true']),
            'not_privileged': host.get('Privileged') is False,
            'runc_runtime': host.get('Runtime') == 'runc',
            'private_namespaces': host.get('PidMode', '') == '' and host.get('IpcMode') == 'private'
                                  and host.get('UTSMode', '') == '' and host.get('CgroupnsMode') == 'private',
            'no_user_namespace_override': host.get('UsernsMode', '') == '',
            'pids_limit': host.get('PidsLimit') == 128,
            'memory_limit': host.get('Memory') == 2048 * MIB and host.get('MemorySwap') == 2048 * MIB,
            'cpu_limit': host.get('CpuPeriod') == 100000 and host.get('CpuQuota') == 200000
                         and not host.get('NanoCpus'),
            'no_extra_devices': not host.get('Devices') and not host.get('DeviceRequests') and not host.get('DeviceCgroupRules'),
            'no_extra_network_or_groups': not host.get('GroupAdd') and not host.get('ExtraHosts')
                                          and not host.get('PortBindings') and not host.get('PublishAllPorts')
                                          and not host.get('Links') and not host.get('Sysctls'),
            'no_user_mounts': not host.get('Binds') and not host.get('Mounts') and not host.get('VolumesFrom')
                              and not config.get('Volumes'),
            'only_known_tmpfs_mounts': all(m.get('Type') == 'tmpfs' and m.get('Destination') in TMPFS
                                           and not m.get('Source') for m in mounts)
                                      and len({m.get('Destination') for m in mounts}) == len(mounts),
            'exact_tmpfs_policy': set(tmpfs) == set(TMPFS) and all(
                set(tmpfs[p].split(',')) == set(TMPFS[p].split(',')) for p in TMPFS),
            'exact_pinned_environment': len(actual_env) == len(env_map) and env_map == expected_env,
            'no_restart': restart.get('Name') in ('no', '') and not restart.get('MaximumRetryCount'),
            'no_container_logging': (host.get('LogConfig') or {}).get('Type') == 'none',
            'no_healthcheck': (config.get('Healthcheck') or {}).get('Test') == ['NONE'],
            'owner_label': (config.get('Labels') or {}).get('sky.study.owner') == OWNER,
        }
        self._save('ATTESTATION.json', {'checks': checks, 'passed': all(checks.values()),
                   'attestation_scope': 'Docker Config/HostConfig/Mounts; not a raw OCI seccomp equivalence proof',
                   'historical_arm64_equivalence': False})
        if not all(checks.values()):
            raise RuntimeError('Docker isolation attestation failed: ' + ','.join(k for k, v in checks.items() if not v))

    def _attest_podman(self, observed):
        config,host=observed.get('Config',{}),observed.get('HostConfig',{})
        env=config.get('Env') or []
        expected=dict(x.split('=',1) for x in self.profile['image_env']) | CONTAINER_ENV | {'container':'podman'}
        actual=dict(x.split('=',1) for x in env if isinstance(x,str) and '=' in x)
        tmpfs=host.get('Tmpfs') or {}
        checks={
            'owned_identity':observed.get('Name')==self.name and re.fullmatch('[0-9a-f]{64}',observed.get('Id','')) is not None,
            'image_id':'sha256:'+observed.get('Image','').removeprefix('sha256:')==self.profile['image_id'],
            'image_reference':config.get('Image')==self.profile['image'],
            'nonroot_uid_gid':config.get('User')==f"{self.profile['uid']}:{self.profile['gid']}",
            'entrypoint':config.get('Entrypoint')==['/usr/local/bin/python3'],
            'keepalive_command':config.get('Cmd')==self.keepalive_argv,
            'cwd':config.get('WorkingDir')=='/work',
            'network_none':host.get('NetworkMode')=='none',
            'readonly_rootfs':host.get('ReadonlyRootfs') is True,
            'zero_capabilities':not observed.get('EffectiveCaps') and not observed.get('BoundingCaps') and not host.get('CapAdd') and bool(host.get('CapDrop')),
            'no_new_privileges':host.get('SecurityOpt') in (['no-new-privileges'],['no-new-privileges:true']),
            'not_privileged':host.get('Privileged') is False,
            'crun_runtime':observed.get('OCIRuntime')=='crun',
            'private_namespaces':all(host.get(k)=='private' for k in ['PidMode','IpcMode','UTSMode','CgroupMode']),
            'no_user_namespace_override':host.get('UsernsMode','')=='',
            'pids_limit':host.get('PidsLimit')==128,
            'memory_limit':host.get('Memory')==2048*MIB and host.get('MemorySwap')==2048*MIB,
            'cpu_limit':host.get('CpuPeriod')==100000 and host.get('CpuQuota')==200000 and host.get('NanoCpus')==2000000000,
            'no_extra_devices':not host.get('Devices') and not host.get('DeviceRequests') and not host.get('DeviceCgroupRules'),
            'no_extra_network_groups':all(not host.get(k) for k in ['GroupAdd','ExtraHosts','PortBindings','PublishAllPorts','Links','Sysctls','Dns','DnsOptions','DnsSearch']),
            'no_host_mounts':not host.get('Binds') and not host.get('Mounts') and not host.get('VolumesFrom') and not config.get('Volumes') and not observed.get('Mounts'),
            'exact_tmpfs_policy':set(tmpfs)==set(TMPFS) and all(set(tmpfs[k].split(','))==set(TMPFS[k].split(','))|{'rprivate'} for k in TMPFS),
            'exact_environment':len(env)==len(actual) and actual==expected,
            'no_restart':(host.get('RestartPolicy')or{}).get('Name')=='no' and not (host.get('RestartPolicy')or{}).get('MaximumRetryCount'),
            'no_logging':(host.get('LogConfig')or{}).get('Type')=='none',
            'no_healthcheck':(config.get('Healthcheck')or{}).get('Test')==['NONE'],
            'owner_label':(config.get('Labels')or{}).get('sky.study.owner')==OWNER,
        }
        self._save('ATTESTATION.json',{'checks':checks,'passed':all(checks.values()),'scope':'Podman Config/HostConfig plus separate actual process boundary probe; not Windows/Linux image equivalence'})
        if not all(checks.values()):raise RuntimeError('Podman isolation attestation failed: '+','.join(k for k,v in checks.items() if not v))

    def _runtime_attest(self):
        code="""import json,os,pathlib
s=dict(line.split(':',1) for line in pathlib.Path('/proc/self/status').read_text().splitlines() if ':' in line)
print(json.dumps({'uid':os.getuid(),'gid':os.getgid(),'groups':os.getgroups(),'status':{k:s[k].strip() for k in ['CapEff','CapBnd','NoNewPrivs','Seccomp']},'root_readonly':bool(os.statvfs('/').f_flag&os.ST_RDONLY),'interfaces':os.listdir('/sys/class/net'),'uid_map':pathlib.Path('/proc/self/uid_map').read_text(),'gid_map':pathlib.Path('/proc/self/gid_map').read_text()}))"""
        result=self._require(['exec','--user='+f"{self.profile['uid']}:{self.profile['gid']}",self.name,'/usr/local/bin/python3','-I','-B','-c',code],15)
        data=json.loads(result.stdout);s=data['status']
        checks={'uid_gid':data['uid']==self.profile['uid'] and data['gid']==self.profile['gid'],
                'no_extra_groups':set(data['groups'])<=set([self.profile['gid']]),
                'no_caps':int(s['CapEff'],16)==0 and int(s['CapBnd'],16)==0,
                'no_new_privs':s['NoNewPrivs']=='1','seccomp_filter':s['Seccomp']=='2',
                'readonly_root':data['root_readonly'] is True,'no_network_interface':data['interfaces']==['lo']}
        self._save('RUNTIME-ATTESTATION.json',{'observed':data,'checks':checks,'passed':all(checks.values())})
        if not all(checks.values()):raise RuntimeError('Actual container boundary failed: '+','.join(k for k,v in checks.items() if not v))

    def _json_exec(self, request, timeout, *, root=False):
        argv = ['exec', '--interactive', '--user=' + ('0:0' if root else f"{self.profile['uid']}:{self.profile['gid']}"),
                self.name, '/usr/local/bin/python3', '-I', '-B', '-c', BOOTSTRAP]
        result = self._require(argv, timeout, json.dumps(request).encode())
        if len(result.stdout) > 64 * MIB:
            raise RuntimeError('Bootstrap JSON output budget exceeded')
        return json.loads(result.stdout)

    def _deliver(self, result):
        if not self.readonly:
            deliver(self, result)
            return
        # The root-owned check snapshot deliberately normalizes read bits for
        # private/new 0600 files. Verify that exact projection, not a looser
        # content-only comparison, and independently retain the host modes.
        files = result['files']
        self.invalid_paths = result['invalid_paths']
        expected_dirs = {p.as_posix() for n in self.before for p in Path(n).parents if p.as_posix() != '.'}
        self.scope_valid = bool(self.scope_valid and not self.invalid_paths
            and set(result['directories']) == expected_dirs
            and set(files) == set(self.before)
            and all(files[n]['mode'] == ((row['mode'] & ~0o222) | 0o444)
                    and files[n]['sha256'] == row['sha256'] for n, row in self.before.items())
            and snapshot(self.project) == self.before)

    def execute(self, action, cwd='', *, timeout=None):
        if self.closed or cwd not in ('', '.', '/work'):
            raise ValueError('Closed environment or unregistered cwd')
        command = action if isinstance(action, str) else action.get('command') if isinstance(action, dict) else None
        if not isinstance(command, str) or '\0' in command or len(command.encode()) > 128000:
            raise ValueError('Bounded command string required')
        return self._execute({'command': command, 'argv': None}, timeout)

    def execute_argv(self, argv, *, timeout=None):
        if (not isinstance(argv, list) or len(argv) not in (4, 5) or argv[0] != 'python3'
                or argv[1:-1] not in (['-I', '-c'], ['-I', '-B', '-c'])
                or not all(isinstance(a, str) and '\0' not in a and len(a) <= 4000 for a in argv)):
            raise ValueError('Only python3 -I [-B] -c CODE is admitted')
        if not self.readonly:
            raise ValueError('Sky argv checks require a readonly snapshot')
        return self._execute({'argv': argv, 'command': None}, timeout)

    def _execute(self, action, requested):
        requested = self.timeout if requested is None else requested
        if self.closed or type(requested) not in (int, float) or not math.isfinite(requested) or not 0 < requested <= 120:
            raise ValueError('Open environment and finite timeout <=120 required')
        seconds = min(requested, self.deadline - time.monotonic())
        if seconds <= 0:
            raise TimeoutError('Root wall time exhausted')
        self.steps += 1
        number = f'{self.steps:04d}'
        self._save(number + '.intent.json', action | {'timeout': seconds, 'readonly_snapshot': self.readonly})
        started = time.monotonic()
        try:
            result = self._json_exec({'op': 'execute', **action, 'timeout': seconds,
                                     'environment': CONTAINER_ENV}, seconds + 10)
            self._deliver(result)
            self._save(number + '.receipt.json', result | {'seconds': time.monotonic() - started,
                       'scope_valid': self.scope_valid, 'model_calls': 0, 'host_workspace_delivered': not self.readonly})
            output = {k: result[k] for k in ('output', 'returncode', 'exception_info')}
            output['extra'] = {'scope_valid': self.scope_valid, 'timed_out': result['timed_out'],
                               'output_limited': result['output_limited']}
            if self.submission_checker is not None:
                self.submission_checker(self, output)
            return output
        except BaseException as exc:
            self._save(number + '.error.json', {'type': type(exc).__name__, 'message': str(exc)[:1500]})
            raise

    def get_template_vars(self, **kwargs):
        return {'cwd': '/work', 'system': 'Linux', 'release': 'v351-docker-amd64', 'machine': self.profile['architecture'],
                'node': 'isolated-oci', 'version': 'separately-pinned-image', **CONTAINER_ENV, **kwargs}

    def serialize(self):
        return {'info': {'config': {'environment_type': __name__ + '.OCIEnvironment',
                                   'environment': resource_spec(self.profile, readonly=self.readonly)},
                         'container_name': self.name, 'closed': self.closed, 'scope_valid': self.scope_valid}}

    def close(self):
        if self.closed:
            return
        self.closed = True
        if not self.creation_attempted:
            self._save('CLEANUP.json', {'removed': True, 'created': False, 'name': self.name})
            return
        result = self._docker(['rm', '--force', self.name], 20)
        absent = not self.created and b'No such container' in result.stderr
        removed = result.returncode == 0 or absent
        self._save('CLEANUP.json', {'removed': removed, 'created': self.created,
                   'creation_attempted': self.creation_attempted,
                   'returncode': result.returncode, 'stderr': result.stderr.decode('utf-8', 'replace')[:1000],
                   'name': self.name})
        if not removed:
            raise RuntimeError('Owned Docker container cleanup failed')

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.close()
