"""Offline regression tests for the historical Python client and its local engine selection."""
import contextlib
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import agent
import onboarding
import prepare_image
import sky


class PackageRuntime(unittest.TestCase):
    def test_adapter_and_native_versions_may_differ(self):
        from verify_guided_installer import verify_versions
        adapter, core = '0.1.0-beta.4.7', '0.1.0-beta.4.9'
        source = {'adapter_version': adapter, 'native_version': core, 'package_version_tag': 'v' + adapter}
        verify_versions(adapter, adapter, source, adapter, 'Sky ' + core)
        with self.assertRaises(AssertionError):
            verify_versions(adapter, adapter, source, adapter, 'Sky ' + adapter)

    def test_windows_system_directory_is_resolved_from_the_os(self):
        import ctypes
        runtime = str(Path(__file__).with_name('runtime'))
        with patch.object(sys, 'path', [runtime, *sys.path]):
            import oci_windows

        def get_root(buffer, size):
            buffer.value = r'D:\WinSystem'
            return len(buffer.value)

        with patch.object(ctypes, 'WinDLL', create=True,
                          return_value=SimpleNamespace(GetSystemWindowsDirectoryW=get_root)):
            env = oci_windows.system_environment()
        self.assertEqual(env['SystemRoot'], r'D:\WinSystem')
        self.assertEqual(env['WINDIR'], env['SystemRoot'])
        self.assertEqual(env['PATH'], r'D:\WinSystem\System32;D:\WinSystem;D:\WinSystem\System32\Wbem')


class LegacyRuns(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve()
        self.base = self.root / 'install'
        (self.base / 'runtime').mkdir(parents=True)
        (self.base / 'runs').mkdir()
        for name in ['sky.py', 'agent.py', 'onboarding.py', 'benchmark.py', 'file_updates.py',
                     'runtime/general_project.py']:
            shutil.copyfile(Path(sky.__file__).parent / name, self.base / name)
        self.project = self.root / 'project'
        self.project.mkdir()
        (self.project / 'input.py').write_text('pass\n')
        sky.save(self.base / 'MANIFEST.json', {'files': {}})
        sky.save(self.base / 'runtime/profile.json', {})
        self.args = onboarding.scope(self.project, write=['input.py'], checks=['python3 input.py'], codex=True)

    def test_follow_exits_after_missing_gateway_key(self):
        sky.save(self.base / 'config.json', {'model': 'fixture', 'api_key_env': 'SKY_TEST_ABSENT'})
        args = SimpleNamespace(project=str(self.project), write=['input.py'], create=[],
                               check=['python3 input.py'], check_timeout=10, task='Update input.py',
                               stdio=False, apply=False)
        sealed = SimpleNamespace(returncode=0, stdout='{"ok":true,"contract":{}}', stderr='')
        with patch.object(sky, 'BASE', self.base), patch.object(sky, 'require_run_space'), \
             patch.object(sky.subprocess, 'run', return_value=sealed), patch.dict(os.environ):
            os.environ.pop('SKY_TEST_ABSENT', None)
            with self.assertRaisesRegex(ValueError, 'Missing SKY_TEST_ABSENT'):
                sky.run(args)
        run, = (self.base / 'runs').iterdir()
        self.assertEqual(sky.read(run / 'RESULT.json')['status'], 'FAILED')
        follow = subprocess.run([sys.executable, '-I', '-B', self.base / 'sky.py', 'watch',
                                 run.name, '--follow'], capture_output=True, text=True, timeout=5, check=True)
        rows = [json.loads(line) for line in follow.stdout.splitlines()]
        self.assertEqual((rows[0]['event'], rows[-1]['event'], rows[-1]['ok']), ('run_start', 'run_done', False))

    def reconnect(self, feedback, handoff):
        sky.save(self.base / 'config.json', {'check_backend': 'macos-seatbelt', 'api_key_env': 'SKY_TEST_ABSENT'})
        self.args.parent_feedback, self.args.codex_handoff_only = feedback, handoff
        with patch.object(sky, 'BASE', self.base), patch.object(sky, 'validate_contract'), \
             patch.object(sky, 'require_parent_feedback'):
            agent.init(sky, self.args)
            for _ in range(2):
                out = io.StringIO()
                with contextlib.redirect_stdout(out):
                    self.assertEqual(onboarding.connect(sky, self.args), 0)
                self.assertIn('"mcp_stdio": "verified"', out.getvalue())
                self.assertIn('"model_calls": 0', out.getvalue())

    def test_reconnect_feedback_stdio(self):
        self.reconnect(True, False)

    def test_reconnect_handoff_stdio(self):
        self.reconnect(False, True)


@unittest.skipIf(os.name == 'nt', 'POSIX fixture for testing the three platform adapters')
class ImageSelection(unittest.TestCase):
    def test_prepare_and_setup_share_local_endpoint(self):
        import macos_engine
        import oci_linux
        import oci_windows

        for platform in ['linux', 'win32', 'darwin']:
            with self.subTest(platform=platform), tempfile.TemporaryDirectory() as temp, contextlib.ExitStack() as stack:
                root = Path(temp).resolve()
                base = root / 'install'
                (base / 'runtime').mkdir(parents=True)
                project = root / 'project'
                project.mkdir()
                (project / 'go.mod').write_text('module fixture\n')
                output = root / 'build'
                binary = root / ('podman' if platform == 'darwin' else 'docker')
                binary.touch()
                old_id, built_id = ('sha256:' + char * 64 for char in 'ab')
                arch = 'arm64' if platform == 'darwin' else 'amd64'
                image = {'Id': old_id, 'Architecture': arch, 'Os': 'linux',
                         'Config': {'Env': []}, 'RootFS': {'Type': 'layers', 'Layers': [old_id]}}
                store = {old_id: image}
                tag = 'sky-test:local'
                if platform == 'darwin':
                    marker = base / 'runtime/engine.json'
                    marker.write_text(json.dumps({'schema': 1, 'kind': 'podman', 'binary': str(binary),
                                                 'uri': 'unix:///pinned.sock'}))
                    marker.chmod(0o600)
                    stack.enter_context(patch.object(macos_engine, 'CONFIG', marker))
                    stack.enter_context(patch.object(macos_engine, 'validate', side_effect=lambda config: config))
                    stack.enter_context(patch.object(macos_engine, 'discover', side_effect=AssertionError('unexpected discovery')))
                    prefix = [str(binary), '--url', 'unix:///pinned.sock']
                elif platform == 'win32':
                    stack.enter_context(patch.object(oci_windows, 'discover_docker', return_value=binary))
                    prefix = [str(binary), '--host=' + oci_windows.DAEMON]
                else:
                    stack.enter_context(patch.object(oci_linux, 'DOCKER', str(binary)))
                    prefix = [str(binary), '--host=' + oci_linux.DAEMON]

                def engine(command, *, env, **kwargs):
                    self.assertEqual(command[:len(prefix)], prefix)
                    self.assertNotIn('DOCKER_CONTEXT', env)
                    self.assertNotIn('DOCKER_HOST', env)
                    self.assertNotIn('BUILDX_BUILDER', env)
                    args = command[len(prefix):]
                    result = ''
                    if args[:2] == ['image', 'inspect']:
                        result = json.dumps([store[args[2]]])
                    elif args[0] == 'tag':
                        store[args[2]] = store[args[1]]
                    elif args[:2] == ['build', '--tag']:
                        store[args[2]] = store[built_id] = dict(image, Id=built_id)
                    else:
                        self.fail(f'unexpected engine operation {args}')
                    return subprocess.CompletedProcess(command, 0, stdout=result)

                stack.enter_context(patch.object(sys, 'platform', platform))
                stack.enter_context(patch('platform.machine', return_value=arch))
                stack.enter_context(patch.object(sky, 'BASE', base))
                stack.enter_context(patch.object(sky, 'verify'))
                stack.enter_context(patch.dict(os.environ, {'DOCKER_CONTEXT':'other', 'DOCKER_HOST':'tcp://other.invalid:1234',
                                                            'BUILDX_BUILDER':'other-builder'}))
                stack.enter_context(patch.object(subprocess, 'run', side_effect=engine))
                stack.enter_context(contextlib.redirect_stdout(io.StringIO()))
                prepare_image.main(SimpleNamespace(project=project, base=old_id, output=output, tag=tag,
                                                   allow_unlocked=False, legacy_peer_deps=False))
                sky.setup(SimpleNamespace(base_url='http://127.0.0.1:9/v1', model='fixture', key_env='SKY_FIXTURE',
                                          image=built_id, pull_image=False))
                self.assertEqual(sky.read(output/'IMAGE.json')['Id'], built_id)
                self.assertEqual(sky.read(base/'runtime/profile.json')['image_id'], built_id)
