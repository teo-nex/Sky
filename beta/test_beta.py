"""Boundary regressions for the distributed launcher/installer, no model calls."""
import contextlib,importlib.util,io,json,os,stat,tempfile,unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch
HERE=Path(__file__).resolve().parent
def load(name,path):
    spec=importlib.util.spec_from_file_location(name,path);m=importlib.util.module_from_spec(spec);spec.loader.exec_module(m);return m
sky=load('beta_sky',HERE/'sky.py');installer=load('beta_installer',HERE/'install.py')
class BetaTests(unittest.TestCase):
    def test_source_is_not_completion(self):self.assertFalse(sky.verified({'turns':[]}));self.assertFalse(sky.verified({'error':'MODEL_HTTP_401'}))
    def test_error_cannot_be_success(self):self.assertFalse(sky.verified({'error':'x','turns':[{'tool_calls':[{'name':'code_verify','arguments':{'complete':True}}],'tool_results':[{'ok':True,'checks':[{'passed':True}]}]}]}))
    def test_scope_hides_credentials(self):
        with tempfile.TemporaryDirectory() as d:
            p=Path(d).resolve();(p/'a.py').write_text('x=1');(p/'.env').write_text('SECRET');self.assertEqual(set(sky.selected(p)),{'a.py'})
    def test_hardlink_rejected(self):
        with tempfile.TemporaryDirectory() as d:
            p=Path(d).resolve();(p/'a.py').write_text('x=1');os.link(p/'a.py',p/'b.py')
            with self.assertRaises(ValueError):sky.selected(p)
    @unittest.skipIf(os.name=='nt','Unprivileged Windows symlink creation depends on host policy')
    def test_symlink_rejected(self):
        with tempfile.TemporaryDirectory() as d:
            p=Path(d).resolve();(p/'a.py').write_text('x=1');(p/'b.py').symlink_to(p/'a.py')
            with self.assertRaises(ValueError):sky.selected(p)
    def test_no_empty_project(self):
        with tempfile.TemporaryDirectory() as d:
            with self.assertRaises(ValueError):sky.selected(Path(d).resolve())
    def test_install_refuses_existing(self):
        with tempfile.TemporaryDirectory() as d:
            with self.assertRaises(ValueError):installer.install(HERE,Path(d))
    def test_traversal_manifest_rejected(self):
        with tempfile.TemporaryDirectory() as d:
            p=Path(d).resolve();(p/'outside').write_text('x');s=p/'src';s.mkdir();(s/'MANIFEST.json').write_text(json.dumps({'files':{'../outside':'abc'},'platform':'linux-x86_64'}))
            with self.assertRaises(ValueError):installer.install(s,p/'new')

class RepositoryTests(unittest.TestCase):
    def test_delivery_receipt_bound_preview_and_real_check_output(self):
        with tempfile.TemporaryDirectory() as temp:
            snapshot, candidate = (Path(temp) / n for n in ('before', 'after'))
            snapshot.mkdir()
            candidate.mkdir()
            for path in (snapshot, candidate):
                (path / 'same.py').write_bytes(b'pass')
            (snapshot / 'fix.py').write_bytes(b'old')
            (candidate / 'fix.py').write_bytes(b'new')
            (candidate / 'new.txt').write_bytes(b'added\n')
            (candidate / 'large.txt').write_bytes(b'x' * 6000)
            checks = [{'id':'acceptance','passed':True,'command':{'stdout':'88 passed\n'}}]
            receipt = sky.delivery_receipt(snapshot, candidate, ['fix.py','new.txt','large.txt','same.py'],
                                           {p.name:sky.digest(p) for p in snapshot.iterdir()},
                                           checks, {'acceptance':'python3 acceptance.py'})
            self.assertEqual(receipt['changed_files'], ['fix.py','new.txt','large.txt'])
            self.assertIn('--- /dev/null', receipt['diff'])
            self.assertIn('+new', receipt['diff'])
            self.assertTrue(receipt['diff_truncated'])
            self.assertLessEqual(len(receipt['diff'].encode()),4096)
            self.assertEqual(receipt['checks'][0]['stdout_tail'],'88 passed')

    def test_partial_create_scope_applies_only_delivered_files(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d).resolve()
            project, candidate, run = (root / n for n in ('project', 'candidate', 'run'))
            for path in (project, candidate, run):
                path.mkdir()
            original = project / 'main.go'
            original.write_bytes(b'old')
            baseline = {'main.go': sky.digest(original)}
            modes = {'main.go': stat.S_IMODE(original.stat().st_mode)}
            (candidate / 'main.go').write_bytes(b'new')
            allowed = {'used.go', 'unused.go'}
            self.assertEqual(sky.candidate_creations(candidate, baseline, allowed), set())
            (candidate / 'used.go').write_bytes(b'added')
            created = sky.candidate_creations(candidate, baseline, allowed)
            self.assertEqual(created, {'used.go'})
            sky.apply_candidate(project, candidate, run, baseline, modes, ['main.go', *created], created)
            self.assertEqual(original.read_bytes(), b'new')
            self.assertEqual((project / 'used.go').read_bytes(), b'added')
            self.assertFalse((project / 'unused.go').exists())
            self.assertEqual(sky.read(run / 'APPLY-PLAN.json')['created'], ['used.go'])
            (candidate / 'extra.go').write_bytes(b'extra')
            with self.assertRaisesRegex(ValueError, 'Candidate file set changed'):
                sky.candidate_creations(candidate, baseline, allowed)
            (candidate / 'extra.go').unlink()
            (candidate / 'main.go').unlink()
            with self.assertRaisesRegex(ValueError, 'Candidate file set changed'):
                sky.candidate_creations(candidate, baseline, allowed)

    def test_helper_protocol_preserves_unicode_with_cp1251_stdout(self):
        import io
        from unittest.mock import patch
        receipt={'exit_code':1,'timed_out':False,'wall_seconds':1.0,
                 'stdout':'\u2713 \u0416 \U0001f31f','stderr':'\u5931\u6557','output_truncated':False}
        for platform in ['linux','windows']:
            environment=load('protocol_oci_'+platform,HERE/'runtime'/('oci_'+platform+'.py'))
            with patch.dict('sys.modules',{'oci_environment':environment}):
                helper=load('protocol_'+platform,HERE/'runtime'/('helper_'+platform+'.py'))
            raw=io.BytesIO();stream=io.TextIOWrapper(raw,encoding='cp1251',errors='strict',write_through=True)
            with patch.object(helper.sys,'stdin',io.TextIOWrapper(io.BytesIO(b'{}'),encoding='ascii')),patch.object(helper.sys,'stdout',stream),patch.object(helper,'run_request',return_value=receipt):
                status=helper.main();stream.flush()
            self.assertEqual(status,0 if platform=='windows' else None)
            self.assertEqual(json.loads(raw.getvalue().decode('utf-8')),receipt)
    def test_verbose_check_log_is_retained_without_false_capture_failure(self):
        from check_output import present
        import hashlib
        with tempfile.TemporaryDirectory() as d:
            root=Path(d);log='warning\n'*3000+'ALL TESTS PASSED\n'
            shown,limited=present(log,False,root)
            self.assertFalse(limited);self.assertLess(len(shown),8000)
            self.assertIn('ALL TESTS PASSED',shown)
            self.assertEqual((root/'CHECK-OUTPUT.txt').read_text(),log)
            meta=json.loads((root/'CHECK-OUTPUT.json').read_text())
            self.assertEqual(meta['sha256'],hashlib.sha256(log.encode()).hexdigest())
            self.assertTrue(meta['complete_capture']);self.assertTrue(meta['display_excerpt'])
    def test_real_check_capture_limit_remains_failure(self):
        from check_output import present
        with tempfile.TemporaryDirectory() as d:
            _,limited=present('partial log',True,Path(d))
            self.assertTrue(limited)
            self.assertFalse(json.loads((Path(d)/'CHECK-OUTPUT.json').read_text())['complete_capture'])
    def test_configs_selected_but_secrets_pruned(self):
        with tempfile.TemporaryDirectory() as d:
            p=Path(d).resolve()
            for n in ['Cargo.toml','.cargo/config.toml','.gitignore','.github/workflows/ci.yml','src/main.rs','.env.production','.ssh/id_ed25519','node_modules/large.js','target/build.bin']:
                f=p/n;f.parent.mkdir(parents=True,exist_ok=True);f.write_text('public' if 'env' not in n else 'SECRET')
            self.assertEqual(set(sky.selected(p)),{'Cargo.toml','.cargo/config.toml','.gitignore','.github/workflows/ci.yml','src/main.rs'})
    def test_repository_file_count_boundary(self):
        with tempfile.TemporaryDirectory() as d:
            p=Path(d).resolve()
            for i in range(2048):(p/('f'+str(i)+'.rs')).write_text('')
            self.assertEqual(len(sky.selected(p)),2048)
            (p/'overflow.rs').write_text('')
            with self.assertRaises(ValueError):sky.selected(p)
    def test_case_collision_rejected(self):
        with tempfile.TemporaryDirectory() as d:
            p=Path(d).resolve();(p/'A.rs').write_text('');(p/'a.rs').write_text('')
            if len(list(p.iterdir()))==2:
                with self.assertRaises(ValueError):sky.selected(p)
    def test_multiple_checks_cannot_be_silently_omitted(self):
        r={'turns':[{'tool_calls':[{'id':'v','name':'code_verify','arguments':{'complete':True}}],'tool_results':[{'id':'v','ok':True,'checks':[{'id':'check1','passed':True}]}]}]}
        self.assertFalse(sky.verified(r,['check1','check2']))
        r['turns'][0]['tool_results'][0]['checks'].append({'id':'check2','passed':True})
        self.assertTrue(sky.verified(r,['check1','check2']))
    def test_toolchain_commands_are_sealed_argv(self):
        from check_runner import parse_command,wrapper
        for text in ['go test ./...','cargo test --offline','npm test','node --test','tsc --noEmit']:
            argv=parse_command(text);w=wrapper(argv);self.assertEqual(w[:4],['python3','-I','-B','-c']);compile(w[-1],'<check>','exec');self.assertIn('shell=False',w[-1]);self.assertIn("'/scratch/check-project'",w[-1])
        for text in ['', '/bin/sh -c whoami','../tool','go\x00test']:
            with self.assertRaises(ValueError):parse_command(text)
    def test_image_config_and_layer_drift_rejected(self):
        from image_profile import make_profile,matches_image
        import copy
        image={'Id':'sha256:'+'a'*64,'Architecture':'amd64','Os':'linux','Config':{'Env':['PATH=/bin'],'Volumes':None},'RootFS':{'Type':'layers','Layers':['sha256:'+'b'*64]}}
        p=make_profile(image,'/owned/runs');self.assertTrue(matches_image(p,image))
        changed=copy.deepcopy(image);changed['Config']['Env']=['PATH=/evil'];self.assertFalse(matches_image(p,changed))
        changed=copy.deepcopy(image);changed['RootFS']['Layers']=['sha256:'+'c'*64];self.assertFalse(matches_image(p,changed))

    @unittest.skipIf(os.name=='nt','POSIX executable bits')
    def test_snapshot_keeps_executable_without_special_bits(self):
        with tempfile.TemporaryDirectory() as d:
            source=Path(d)/'gradlew'
            target=Path(d)/'snapshot'
            source.write_bytes(b'#!/bin/sh\nexit 0\n')
            source.chmod(0o4755)
            sky.snapshot_file(source,target)
            self.assertEqual(stat.S_IMODE(target.stat().st_mode),0o755)
            self.assertEqual(target.read_bytes(),source.read_bytes())

    def test_apply_failure_on_second_file_writes_result_and_restores_first(self):
        with tempfile.TemporaryDirectory() as d:
            root=Path(d).resolve()
            base=root/'install'
            (base/'runs').mkdir(parents=True)
            project=root/'project'
            project.mkdir()
            (project/'b.py').write_bytes(b'original b')
            (project/'c.py').write_bytes(b'original c')
            if os.name!='nt':
                (project/'b.py').chmod(0o755)
            sky.save(base/'config.json',{'model':'fixture','api_key_env':'SKY_FIXTURE_KEY'})
            args=SimpleNamespace(project=str(project),write=['b.py','c.py'],create=['a.py'],
                                 check=['python3 c.py'],check_timeout=10,task='Update all three files',
                                 stdio=False,apply=True)
            def finish_worker(command,stdout,stderr):
                candidate=Path(command[command.index('--state')+1])/'prepared/workspace'
                candidate.mkdir(parents=True)
                for name in ('a.py','b.py','c.py'):
                    (candidate/name).write_bytes(b'candidate')
                result={'turns':[{'tool_calls':[{'id':'q','name':'code_verify','arguments':{'complete':True}}],
                                  'tool_results':[{'id':'q','ok':True,'checks':[{'id':'acceptance','passed':True}]}]}]}
                stdout.write(json.dumps(result).encode())
                return SimpleNamespace(poll=lambda:0,returncode=0)
            real_replace=os.replace
            def fail_second(source,target):
                if target==project/'c.py':
                    raise OSError('injected replacement failure')
                real_replace(source,target)
            seal=SimpleNamespace(returncode=0,stdout='{"ok":true,"contract":{}}',stderr='')
            with (patch.object(sky,'BASE',base),patch.object(sky,'verify'),
                  patch.dict(os.environ,{'SKY_FIXTURE_KEY':'fixture-key'}),
                  patch.object(sky.shutil,'disk_usage',return_value=SimpleNamespace(free=10*1024**3)),
                  patch.object(sky.subprocess,'run',return_value=seal),
                  patch.object(sky.subprocess,'Popen',side_effect=finish_worker),
                  patch.object(sky.os,'replace',side_effect=fail_second),contextlib.redirect_stdout(io.StringIO())):
                self.assertEqual(sky.run(args),1)
            (run,)=list((base/'runs').iterdir())
            result=sky.read(run/'RESULT.json')
            self.assertFalse(result['ok'])
            self.assertTrue(result['submitted'])
            self.assertFalse(result['applied'])
            self.assertIn('injected replacement failure',result['error'])
            self.assertEqual(sky.read(run/'APPLY-STATUS.json')['status'],'rolled_back')
            self.assertEqual(sorted(p.name for p in project.iterdir()),['b.py','c.py'])
            self.assertEqual((project/'b.py').read_bytes(),b'original b')
            self.assertEqual((project/'c.py').read_bytes(),b'original c')
            if os.name!='nt':
                self.assertEqual(stat.S_IMODE((project/'b.py').stat().st_mode),0o755)

if __name__=='__main__':unittest.main()
