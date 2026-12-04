"""Boundary regressions for the distributed launcher/installer, no model calls."""
import contextlib,importlib.util,io,json,os,stat,sys,tempfile,threading,unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch
HERE=Path(__file__).resolve().parent
def load(name,path):
    spec=importlib.util.spec_from_file_location(name,path);m=importlib.util.module_from_spec(spec);spec.loader.exec_module(m);return m
sky=load('beta_sky',HERE/'sky.py');installer=load('beta_installer',HERE/'install.py')
class BetaTests(unittest.TestCase):
    def test_nested_runs_is_not_an_owned_artifact(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(sky, 'BASE', Path(tmp).resolve()):
            root = sky.BASE
            (root/'INSTALL.json').write_text(json.dumps({'prefix':str(root)}))
            (root/'runs').mkdir()
            nested = root/'notes/runs/notes.txt'
            nested.parent.mkdir(parents=True)
            nested.write_text('personal')
            with patch.object(sky, 'verify', return_value={'files':[]}), self.assertRaisesRegex(ValueError,'Unrecognized files'):
                sky.uninstall(SimpleNamespace(yes=True,purge=True))
            self.assertEqual(nested.read_text(), 'personal')

    def test_watch_reads_latest_and_explicit_run_without_inference(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(sky, 'BASE', Path(tmp).resolve()):
            root = sky.BASE / 'runs'
            old = root / ('run-' + 'a' * 32)
            latest = root / ('run-' + 'b' * 32)
            for folder, turn in ((old, 1), (latest, 2)):
                folder.mkdir(parents=True)
                (folder / 'events.jsonl').touch()
                sky.run_event(folder / 'events.jsonl', 'turn_start', turn=turn)
            os.utime(old, (1, 1))
            sky.run_event(latest / 'events.jsonl', 'run_done', status='DONE')
            for run_id, follow, turns in ((None, True, [2, None]), (old.name, False, [1])):
                with contextlib.redirect_stdout(io.StringIO()) as output:
                    self.assertEqual(sky.watch(SimpleNamespace(run_id=run_id, follow=follow)), 0)
                self.assertEqual([json.loads(row).get('turn') for row in output.getvalue().splitlines()], turns)
            with self.assertRaisesRegex(ValueError, 'run_id'):
                sky.watch(SimpleNamespace(run_id='../outside', follow=False))

    def test_chatgpt_doctor_requires_catalog_model_and_disk_space(self):
        from chatgpt_auth import Session

        for catalog, free, model_route, error in [
            (['worker'], sky.MIN_RUN_DISK_BYTES, 'catalog_verified', None),
            (['another-model'], sky.MIN_RUN_DISK_BYTES, 'failed', 'CHATGPT_MODEL_UNLISTED'),
            (OSError('fixture network failure'), sky.MIN_RUN_DISK_BYTES, 'failed', 'CHATGPT_CATALOG_UNAVAILABLE'),
            (['worker'], 1, 'catalog_verified', None),
        ]:
            with self.subTest(catalog=catalog, free=free), tempfile.TemporaryDirectory() as tmp:
                base = Path(tmp).resolve()
                (base / 'runs').mkdir()
                sky.save(base / 'config.json', {'model': 'worker', 'provider': 'chatgpt',
                                               'check_backend': 'macos-seatbelt'})
                output = io.StringIO()
                with patch.object(sky, 'BASE', base), patch.object(sky, 'verify'), \
                     patch.object(sky, 'mkdir_private', side_effect=Path.mkdir), \
                     patch.object(sky, 'probe_native_sandbox'), \
                     patch.object(sky.shutil, 'disk_usage', return_value=SimpleNamespace(free=free)), \
                     patch.object(sky.subprocess, 'check_output', return_value='Sky test'), \
                     patch.object(sky, 'check_model_route') as completion, \
                     patch.object(Session, 'models', return_value=catalog,
                                  side_effect=catalog if isinstance(catalog, Exception) else None), \
                     contextlib.redirect_stdout(output), contextlib.redirect_stderr(io.StringIO()):
                    rc = sky.doctor(SimpleNamespace(check_model=True))
                completion.assert_not_called()
                receipt = json.loads(output.getvalue())
                self.assertEqual(receipt, sky.read(next((base / 'runs').glob('*/RESULT.json'))))
                self.assertEqual(receipt['model_route'], model_route)
                self.assertEqual(receipt.get('model_error'), error)
                self.assertEqual(receipt['model_calls'], 0)
                self.assertEqual(rc, int(error is not None or free < sky.MIN_RUN_DISK_BYTES))

    def test_onboarding_offers_client_registration_without_project_or_task(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            prefix = root / 'installation'
            prefix.mkdir()
            source = root / 'archive'
            source.mkdir()
            manifest = {'version': sky.VERSION, 'files': {}}
            for folder in (prefix, source):
                sky.save(folder / 'MANIFEST.json', manifest)
            sky.save(prefix / 'INSTALL.json', {'prefix': str(prefix), 'owned': True})
            sky.save(prefix / 'config.json', {'provider': 'chatgpt', 'check_backend': 'macos-seatbelt'})
            python = installer.interpreter(prefix)
            python.parent.mkdir(parents=True)
            python.touch()
            args = SimpleNamespace(prefix=str(prefix), install_only=False, login_only=False, container=False,
                                   install_engine=False, model=None, project=None, guided=False, codex=False)
            with patch.object(installer, 'verify_launch'), patch.object(installer.sys.stdin, 'isatty', return_value=True), \
                 patch.object(installer.subprocess, 'run') as command, \
                 contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
                installer.onboard(source, args)
            self.assertEqual([call.args[0][4:] for call in command.call_args_list],
                             [['doctor']])

    def test_work_selects_explicit_inputs_and_one_new_report(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve() / 'workspace'
            args = SimpleNamespace(workspace=str(root), prepare=True)
            with contextlib.redirect_stdout(io.StringIO()):
                sky.work(args)
                (root / 'Inputs' / 'values.csv').write_text('item,value\na,2\n', encoding='utf-8')
                (root / 'TASK.md').write_text('Summarize the values.', encoding='utf-8')
                (root / 'Result-previous.md').write_text('previous', encoding='utf-8')
                sky.work(args)
            with patch.object(sky, 'run', return_value=0) as run, contextlib.redirect_stderr(io.StringIO()):
                sky.work(SimpleNamespace(workspace=str(root), prepare=False))
            job = run.call_args.args[0]
            self.assertEqual(job.read, ['Inputs/values.csv'])
            self.assertEqual(job.task_file, 'TASK.md')
            self.assertEqual(job.write, [])
            self.assertEqual(job.create, [job.workspace_report])
            self.assertRegex(job.workspace_report, r'^Result-[0-9a-f]{12}\.md$')
            self.assertTrue(job.apply and job.scoped)
            self.assertEqual((root / 'Result-previous.md').read_text(), 'previous')

    @unittest.skipUnless(os.environ.get('SKY_TEST_INSTALLED_PREFIX'), 'requires the installed package')
    def test_installed_native_gateway_probe(self):
        from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
        from threading import Thread

        base = Path(os.environ['SKY_TEST_INSTALLED_PREFIX']).resolve()
        requests = []
        secret = 'synthetic-sky-gateway-key'
        events = [
            {'choices': [], 'model': 'keepalive'},
            {'choices': [{'index': 0, 'delta': {'content': 'OK'}, 'finish_reason': 'stop'}],
             'usage': {'prompt_tokens': 4, 'completion_tokens': 1, 'total_tokens': 5, 'tokens_per_second': 1}},
            {'choices': [], 'usage': {'prompt_tokens': 4, 'completion_tokens': 1, 'total_tokens': 5,
                                     'usage_evidence': 'synthetic', 'tokens_per_second': 1.25}},
        ]
        stream = (''.join('data: '+json.dumps(event)+'\n\n' for event in events) + 'data: [DONE]\n\n').encode()

        class Gateway(BaseHTTPRequestHandler):
            def log_message(self, *unused):
                pass

            def do_POST(self):
                request = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
                requests.append((self.path, self.headers['Authorization'], request))
                ready = len(requests) > 1
                body = stream if ready else b'{"error":"missing url or token"}'
                self.send_response(200 if ready else 503)
                self.send_header('Content-Type', 'text/event-stream' if ready else 'application/json')
                self.send_header('Content-Length', str(len(body)))
                self.end_headers()
                self.wfile.write(body)

        with ThreadingHTTPServer(('127.0.0.1', 0), Gateway) as gateway:
            config = base/'config.json'
            sky.save(config, {'base_url': f'http://127.0.0.1:{gateway.server_port}/v1',
                              'model': 'synthetic-worker', 'api_key_env': 'SKY_GATEWAY_TEST_KEY',
                              'max_output_tokens': 12000})
            self.addCleanup(config.unlink)
            thread = Thread(target=gateway.serve_forever, daemon=True)
            thread.start()
            try:
                with patch.object(sky, 'BASE', base), patch.dict(os.environ, {'SKY_GATEWAY_TEST_KEY': secret}):
                    self.assertEqual(sky.check_model_route(), ('failed', 'MODEL_PROVIDER_UNAVAILABLE'))
                    self.assertEqual(sky.check_model_route(), ('ok', None))
            finally:
                gateway.shutdown()
                thread.join()
        self.assertEqual(len(requests), 2)
        for path, auth, request in requests:
            self.assertEqual(path, '/v1/chat/completions')
            self.assertEqual(auth, 'Bearer '+secret)
            self.assertEqual(request['model'], 'synthetic-worker')
            self.assertTrue(request['stream'])
            self.assertEqual(request['tools'], [])
            self.assertLessEqual(request['max_tokens'], 128)

    def test_doctor_distinguishes_local_checks_from_opt_in_model_route(self):
        env = SimpleNamespace(scope_valid=True, execute_argv=lambda *args, **kw:
                              {'returncode': 0, 'output': 'SKY_OCI_OK'}, close=lambda: None)
        cases = [
            (False, None, 'not_checked', 0),
            (True, (0, '{"ok":true}'), 'ok', 0),
            (True, (1, '{"ok":false,"code":"MODEL_PROVIDER_UNAVAILABLE"}'), 'failed', 1),
        ]
        for check_model, probe, route, exit_code in cases:
            with self.subTest(route=route), tempfile.TemporaryDirectory() as tmp:
                base = Path(tmp).resolve()
                runs = base/'runs'
                runs.mkdir()
                sky.save(base/'config.json', {'model': 'test-model', 'api_key_env': 'SKY_TEST_KEY'})
                output = io.StringIO()
                with patch.object(sky, 'BASE', base), patch.object(sky, 'verify'), \
                     patch.object(sky, 'mkdir_private', side_effect=Path.mkdir), \
                     patch.dict('sys.modules', {'oci_environment': SimpleNamespace(OCIEnvironment=lambda *args, **kw: env)}), \
                     patch.object(sky.subprocess, 'check_output', return_value='Sky test'), \
                     patch.object(sky.subprocess, 'run') as invoke, contextlib.redirect_stdout(output):
                    if probe:
                        invoke.return_value = SimpleNamespace(returncode=probe[0], stdout=probe[1])
                    self.assertEqual(sky.doctor(SimpleNamespace(check_model=check_model)), exit_code)
                receipt = json.loads(output.getvalue())
                self.assertEqual(receipt, sky.read(next(runs.glob('*/RESULT.json'))))
                self.assertEqual(receipt['model_route'], route)
                self.assertEqual(receipt['model_probe_attempts'], int(check_model))
                if not check_model:
                    invoke.assert_not_called()
                    self.assertEqual(receipt['model_calls'], 0)
                else:
                    self.assertEqual(invoke.call_args.args[0][1:], ['--check-model-route', str(base/'config.json')])
                if exit_code:
                    self.assertFalse(receipt['ok'])
                    self.assertEqual(receipt['model_error'], 'MODEL_PROVIDER_UNAVAILABLE')
                    self.assertIn('token-file reference', receipt['model_hint'])

    def test_doctor_after_incomplete_setup_points_to_installer(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(sky, 'BASE', Path(tmp).resolve()), \
                patch.object(sky, 'verify'), patch.object(sky.sys, 'argv', ['sky', 'doctor']):
            error = io.StringIO()
            with contextlib.redirect_stderr(error):
                self.assertEqual(sky.main(), 2)
        result = json.loads(error.getvalue())
        self.assertIn('Sky setup is incomplete', result['error'])
        self.assertIn('rerun the same installer', result['next_step'])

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
    def test_first_setup_overlaps_image_pull_with_chatgpt(self):
        pulling = threading.Event()
        signed_in = threading.Event()
        image = {'Id':'sha256:fixture'}
        args = SimpleNamespace(image='fixture-image', pull_image=True)

        def docker(*argv, **kwargs):
            if argv[0] == 'pull':
                pulling.set()
                self.assertTrue(signed_in.wait(3))
                return SimpleNamespace(returncode=0)
            if argv[0] == 'info' or signed_in.is_set():
                return SimpleNamespace(returncode=0, stdout=json.dumps([image]))
            return SimpleNamespace(returncode=1)

        def browser(*unused):
            self.assertTrue(pulling.wait(3))
            signed_in.set()
            return 0.2

        with patch.object(sky,'docker',side_effect=docker), patch.object(sky,'configure_chatgpt',side_effect=browser):
            prepared, timing = sky.prepare_setup(args, {}, True, {})
        self.assertEqual(prepared, image)
        self.assertTrue(timing['download_and_account_can_overlap'])
        self.assertEqual(timing['account'], 0.2)
    def test_missing_engine_does_not_start_login_or_report_ready(self):
        args = SimpleNamespace(image='fixture-image', pull_image=True)
        with patch.object(sky,'docker',return_value=SimpleNamespace(returncode=1)), patch.object(sky,'configure_chatgpt') as login:
            with self.assertRaisesRegex(ValueError,'Container engine is unavailable'):
                sky.prepare_setup(args, {}, True, {})
        login.assert_not_called()
    def test_traversal_manifest_rejected(self):
        with tempfile.TemporaryDirectory() as d:
            p=Path(d).resolve();(p/'outside').write_text('x');s=p/'src';s.mkdir();(s/'MANIFEST.json').write_text(json.dumps({'files':{'../outside':'abc'},'platform':'linux-x86_64'}))
            with self.assertRaises(ValueError):installer.install(s,p/'new')

class RepositoryTests(unittest.TestCase):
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
            with self.assertRaisesRegex(ValueError, r'file-count limit exceeded: at least 2,049 selected files \(limit: 2,048\)'):
                sky.selected(p)

    def test_scoped_snapshot_skips_unrelated_oversized_files_and_tree(self):
        with tempfile.TemporaryDirectory() as d:
            project = Path(d).resolve()
            readme = project / 'README.md'
            readme.write_text('Keep this file')
            with (project / 'large.bin').open('wb') as stream:
                stream.truncate(5 * 1024**2)
            (project / '.env').write_text('excluded fixture')
            with patch.object(sky, 'project_file_names', side_effect=AssertionError('walked whole tree')):
                self.assertEqual(sky.selected(project, ['README.md']), {'README.md': readme})
                for name in ['.env', '../README.md', 'absent.txt', 'node_modules/package.json']:
                    with self.subTest(name=name), self.assertRaises(ValueError):
                        sky.selected(project, [name])
                with self.assertRaisesRegex(ValueError, 'per-file limit'):
                    sky.selected(project, ['large.bin'])

    def test_build_input_is_exact_read_only_and_still_subject_to_path_policy(self):
        with tempfile.TemporaryDirectory() as directory:
            project = Path(directory).resolve()
            (project / 'code.py').write_text('VALUE = 1\n')
            (project / 'build').mkdir()
            (project / 'build/spec.txt').write_text('VALUE = 2\n')
            (project / 'build/other.txt').write_text('unselected\n')
            (project / 'build/private').mkdir()
            (project / 'build/private/spec.txt').write_text('dummy\n')
            self.assertEqual(set(sky.selected(project)), {'code.py'})
            selected = sky.selected(project, include_build=['build/spec.txt'])
            self.assertEqual(set(selected), {'code.py', 'build/spec.txt'})
            self.assertEqual(sky.selected(project, ['build/spec.txt', 'code.py']), selected)
            for name in ('build/private/spec.txt', 'build/../code.py', 'code.py'):
                with self.subTest(path=name), self.assertRaises(ValueError):
                    sky.selected(project, include_build=[name])
            from agent import validate_scope
            with self.assertRaisesRegex(ValueError, 'read-only'):
                validate_scope(project, selected, ['build/spec.txt'], [], ['python3 code.py'])

    def test_worker_usage_preserves_cache_and_estimate_provenance(self):
        usage = {'prompt_tokens': 100, 'completion_tokens': 20, 'prompt_cache_hit_tokens': 42}
        result = sky.worker_usage({'turns': [{'usage': usage}, {'usage': dict(usage, estimated=True)}]},
                                  None, attempts=2)
        self.assertEqual((result['state'], result['usage_evidence']), ('complete', 'mixed'))
        self.assertEqual((result['reported_attempts'], result['estimated_attempts']), (1, 1))
        self.assertEqual(result['cached_input_tokens'], 84)
        unknown = sky.worker_usage({'turns': [{'usage': usage}, {'usage': dict(usage, usage_evidence='other')}]},
                                   None, attempts=2)
        self.assertEqual((unknown['state'], unknown['usage_evidence'], unknown['unknown_usage_attempts']),
                         ('complete', 'unknown', 1))

    def test_worker_telemetry_separates_wire_bytes_from_usage_and_filters_diagnostics(self):
        with tempfile.TemporaryDirectory() as directory:
            stderr = Path(directory) / 'stderr.log'
            events = [
                {'event': 'reasoning_route', 'request_bytes': 170},
                {'event': 'reasoning_route', 'request_bytes': 240},
                {'event': 'reasoning_route'},
                {'event': 'model_protocol_failure', 'stage': 'stream_finish', 'reason': 'MISSING_DONE'},
                {'event': 'model_protocol_failure', 'stage': 'stream_finish', 'reason': 'private raw detail'},
            ]
            stderr.write_text(''.join(json.dumps(event) + '\n' for event in events), encoding='utf-8')
            attempts, telemetry = sky.worker_observations(stderr, 'PROTOCOL_ERROR')
            self.assertEqual(attempts, 3)
            self.assertEqual(telemetry, {'measured_requests': 2, 'request_bytes': 410, 'peak_request_bytes': 240,
                                        'diagnostic': {'stage': 'stream_finish', 'reason': 'MISSING_DONE'}})
            self.assertNotIn('diagnostic', sky.worker_observations(stderr, 'CANCELLED')[1])
            self.assertEqual(sky.worker_usage({}, stderr, attempts=attempts)['state'], 'unknown')

    def test_repository_per_file_boundary_reports_relative_path_and_size(self):
        with tempfile.TemporaryDirectory() as d:
            project = Path(d).resolve()
            (project / 'assets').mkdir()
            asset = project / 'assets' / 'large image.bin'
            with asset.open('wb') as stream:
                stream.truncate(4 * 1024**2)
            self.assertEqual(sky.selected(project), {'assets/large image.bin': asset})
            with asset.open('ab') as stream:
                stream.write(b'x')
            with self.assertRaisesRegex(
                ValueError, r'per-file limit exceeded: "assets/large image\.bin" is 4,194,305 bytes \(limit: 4,194,304 bytes\)'
            ) as failure:
                sky.selected(project)
            self.assertNotIn(str(project), str(failure.exception))

    def test_repository_total_size_boundary_reports_largest_counted_files(self):
        with tempfile.TemporaryDirectory() as d:
            project = Path(d).resolve()
            for index in range(8):
                with (project / f'asset-{index}.bin').open('wb') as stream:
                    stream.truncate(4 * 1024**2)
            self.assertEqual(len(sky.selected(project)), 8)
            (project / 'overflow.txt').write_bytes(b'x')
            with self.assertRaisesRegex(
                ValueError, r'total-size limit exceeded: at least 33,554,433 bytes \(limit: 33,554,432 bytes\)'
            ) as failure:
                sky.selected(project)
            self.assertTrue(str(failure.exception).endswith(
                'Largest files counted so far: "asset-0.bin" (4,194,304 bytes), '
                '"asset-1.bin" (4,194,304 bytes), "asset-2.bin" (4,194,304 bytes).'
            ))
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

    def test_provider_usage_does_not_impute_missing_turns_or_cache(self):
        with tempfile.TemporaryDirectory() as d:
            stderr=Path(d)/'stderr.log'
            stderr.write_bytes(b'{"event":"reasoning_route"}\n{"event":"reasoning_route"}\n')
            turn={'usage':{'prompt_tokens':50,'completion_tokens':10,
                           'prompt_tokens_details':{'cached_tokens':20}}}
            partial=sky.worker_usage({'turns':[turn,{'usage':None}]},stderr)
            self.assertEqual(partial['state'],'partial')
            self.assertIsNone(partial['input_tokens'])
            self.assertEqual(partial['known_tokens']['input_tokens'],50)
            self.assertEqual(partial['observed_attempts'],2)
            full=sky.worker_usage({'turns':[turn,turn]},stderr)
            self.assertEqual(full['state'],'complete')
            self.assertEqual(full['cached_input_tokens'],40)

    def test_worker_environment_limits_ambient_worker_capabilities(self):
        values={'SKY_KEY':'fake','SKY_UI_PROFILE':'example','SKY_STUDY_PREFILL_CORE':'1',
                'ANOTHER_SECRET':'other','PATH':'path'}
        with patch.dict(os.environ,values,clear=True):
            self.assertEqual(sky.worker_environment('SKY_KEY'),{'SKY_KEY':'fake','PATH':'path'})
            self.assertEqual(sky.worker_environment('SKY_KEY',True),
                             {'SKY_KEY':'fake','PATH':'path','SKY_STUDY_PREFILL_CORE':'1'})

    def test_interrupted_run_writes_terminal_receipt(self):
        cases = [
            ('prelaunch', 'CANCELLED', 'CANCELLED', 2),
            ('cancel', 'CANCELLED', 'CANCELLED', 2),
            ('forced', 'CANCELLED', 'CANCELLED', 2),
            ('watchdog', 'TIMEOUT', 'DEADLINE_EXCEEDED', 2),
            ('worker-deadline', 'TIMEOUT', 'DEADLINE_EXCEEDED', 1),
        ]
        for mode, status, error, exit_code in cases:
            with self.subTest(mode=mode), tempfile.TemporaryDirectory() as d:
                root = Path(d).resolve()
                base = root / 'install'
                (base / 'runs').mkdir(parents=True)
                project = root / 'project'
                project.mkdir()
                source = project / 'code.py'
                source.write_text('VALUE = 1\n', encoding='utf-8')
                flag = root / 'CANCEL'
                if mode == 'prelaunch':
                    flag.touch()
                sky.save(base / 'config.json', {'model':'fixture','api_key_env':'SKY_FIXTURE_KEY'})
                args = SimpleNamespace(project=str(project), write=['code.py'], create=[],
                                       check=['python3 code.py'], check_timeout=10, task='Update code.py',
                                       stdio=False, apply=True, cancel_file=str(flag))
                worker = root / 'fixture.py'
                worker.write_text("""import json, sys, time
from pathlib import Path
mode, state, flag = sys.argv[1:]
state = Path(state)
state.mkdir()
cancel = state / 'cancel'
cancel.write_bytes(b'0')
print('{"event":"reasoning_route"}', file=sys.stderr, flush=True)
if mode in ('cancel', 'forced'):
    Path(flag).touch()
if mode == 'forced':
    time.sleep(10)
if mode != 'worker-deadline':
    end = time.monotonic() + 10
    while cancel.read_bytes() != b'1':
        if time.monotonic() >= end:
            sys.exit(9)
        time.sleep(.01)
error = 'DEADLINE_EXCEEDED' if mode == 'worker-deadline' else 'CANCELLED'
print(json.dumps({'error':error,'turns':[{'usage':{'prompt_tokens':12,'completion_tokens':3}}]}))
sys.exit(1)
""", encoding='utf-8')
                popen = sky.subprocess.Popen
                processes = []
                def start_worker(command, **kwargs):
                    state = command[command.index('--state') + 1]
                    process = popen([sys.executable, '-I', '-B', str(worker), mode, state, str(flag)], **kwargs)
                    processes.append(process)
                    return process
                seal = SimpleNamespace(returncode=0, stdout='{"ok":true,"contract":{}}', stderr='')
                stdout = io.StringIO()
                with (patch.object(sky, 'BASE', base), patch.object(sky, 'verify'),
                      patch.object(sky, 'WORKER_TIMEOUT_SECONDS', 0.75 if mode == 'watchdog' else 10),
                      patch.object(sky, 'WORKER_CANCEL_GRACE_SECONDS', 0 if mode == 'forced' else 3),
                      patch.dict(os.environ, {'SKY_FIXTURE_KEY':'fixture-key'}),
                      patch.object(sky.shutil, 'disk_usage', return_value=SimpleNamespace(free=10*1024**3)),
                      patch.object(sky.subprocess, 'run', return_value=seal),
                      patch.object(sky.subprocess, 'Popen', side_effect=start_worker),
                      contextlib.redirect_stdout(stdout)):
                    self.assertEqual(sky.run(args), exit_code)
                run, = (base / 'runs').iterdir()
                receipt = sky.read(run / 'RESULT.json')
                self.assertEqual(json.loads(stdout.getvalue()), receipt)
                self.assertEqual((receipt['status'], receipt['error']), (status, error))
                self.assertFalse(receipt['ok'])
                self.assertFalse(receipt['submitted'])
                self.assertFalse(receipt['applied'])
                self.assertIsNone(receipt['candidate'])
                self.assertEqual(source.read_text(encoding='utf-8'), 'VALUE = 1\n')
                if mode == 'prelaunch':
                    self.assertEqual(processes, [])
                    self.assertEqual(receipt['usage']['state'], 'unknown')
                elif mode == 'forced':
                    self.assertEqual(len(processes), 1)
                    self.assertNotIn(processes[0].poll(), (None, 0))
                    self.assertEqual(receipt['usage']['state'], 'unknown')
                    self.assertEqual(receipt['usage']['observed_attempts'], 1)
                else:
                    self.assertEqual([process.poll() for process in processes], [1])
                    self.assertEqual(receipt['usage']['input_tokens'], 12)
                    if mode in ('cancel', 'watchdog'):
                        self.assertEqual((run/'state/cancel').read_bytes(), b'1')

    def test_unfinished_run_reports_latest_acceptance_timeout(self):
        def turn(timed_out, name='code_verify', passed=False):
            return {
                'usage': {'prompt_tokens': 12, 'completion_tokens': 3},
                'tool_calls': [{'id': 'verify', 'name': name, 'arguments': {'complete': True}}],
                'tool_results': [{'id': 'verify', 'ok': True, 'checks': [
                    {'id': 'acceptance', 'passed': passed, 'command': {'timed_out': timed_out}},
                ]}],
            }

        timeout = turn(True)
        ordinary_failure = turn(False)
        cases = [
            ('check timeout', [timeout, {}], None, 'TIMEOUT'),
            ('no check', [{}], None, 'INCOMPLETE_SUBMISSION'),
            ('ordinary check failure', [ordinary_failure, {}], None, 'INCOMPLETE_SUBMISSION'),
            ('failed retry', [timeout, ordinary_failure, {}], None, 'INCOMPLETE_SUBMISSION'),
            ('passing retry without final submission', [timeout, turn(False, passed=True), {}],
             None, 'INCOMPLETE_SUBMISSION'),
            ('non-acceptance timeout', [turn(True, name='code_run'), {}],
             None, 'INCOMPLETE_SUBMISSION'),
            ('cancel after timeout', [timeout], 'CANCELLED', 'CANCELLED'),
        ]
        for name, turns, worker_error, status in cases:
            with self.subTest(name=name), tempfile.TemporaryDirectory() as d:
                root = Path(d).resolve()
                base = root / 'install'
                (base / 'runs').mkdir(parents=True)
                project = root / 'project'
                project.mkdir()
                (project / 'code.py').write_text('VALUE = 1\n', encoding='utf-8')
                sky.save(base / 'config.json', {'model': 'fixture', 'api_key_env': 'SKY_FIXTURE_KEY'})
                args = SimpleNamespace(project=str(project), write=['code.py'], create=[],
                                       check=['python3 code.py'], check_timeout=10, task='Update code.py',
                                       stdio=False, apply=True)

                def finish_worker(command, *, stdout, stderr, env):
                    stdout.write(json.dumps({'error': worker_error, 'turns': turns}).encode())
                    return SimpleNamespace(poll=lambda: 0, returncode=0)

                seal = SimpleNamespace(returncode=0, stdout='{"ok":true,"contract":{}}', stderr='')
                stdout = io.StringIO()
                with (patch.object(sky, 'BASE', base), patch.object(sky, 'verify', return_value={}),
                      patch.dict(os.environ, {'SKY_FIXTURE_KEY': 'fixture-key'}),
                      patch.object(sky.shutil, 'disk_usage', return_value=SimpleNamespace(free=10*1024**3)),
                      patch.object(sky.subprocess, 'run', return_value=seal),
                      patch.object(sky.subprocess, 'Popen', side_effect=finish_worker),
                      contextlib.redirect_stdout(stdout)):
                    self.assertEqual(sky.run(args), 1)
                run, = (base / 'runs').iterdir()
                receipt = sky.read(run / 'RESULT.json')
                self.assertEqual(receipt, json.loads(stdout.getvalue()))
                self.assertEqual(receipt['status'], status)
                self.assertFalse(receipt['ok'])
                self.assertFalse(receipt['submitted'])
                self.assertFalse(receipt['applied'])
                self.assertIsNone(receipt['candidate'])
                if status == 'TIMEOUT':
                    self.assertEqual(receipt['error'], 'CHECK_TIMEOUT')
                    self.assertEqual(receipt['timed_out_checks'], ['acceptance'])
                    self.assertEqual(receipt['usage']['known_tokens']['input_tokens'], 12)
                else:
                    self.assertTrue(receipt['error'].startswith(status))
                    self.assertNotIn('timed_out_checks', receipt)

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
            def finish_worker(command,stdout,stderr,env):
                candidate=Path(command[command.index('--state')+1])/'prepared/workspace'
                candidate.mkdir(parents=True)
                for name in ('a.py','b.py','c.py'):
                    (candidate/name).write_bytes(b'candidate')
                revision='fixture-revision'
                receipt={'revision':revision,'files':{p.name:sky.digest(p) for p in candidate.iterdir()},
                         'directories':[]}
                sky.save(candidate.parent.parent/'VERIFIED-CANDIDATE.json',receipt)
                result={'turns':[{'tool_calls':[{'id':'q','name':'code_verify','arguments':{'complete':True}}],
                                  'tool_results':[{'id':'q','ok':True,'revision':revision,
                                                   'checks':[{'id':'acceptance','passed':True,'revision':revision}]}]}]}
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
