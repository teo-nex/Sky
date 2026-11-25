"""Explicit fixed reasoning survives setup; no provider or Docker calls."""
import contextlib, importlib.util, io, json, sys, tempfile, types, unittest
from pathlib import Path
from unittest.mock import call, patch

HERE=Path(__file__).resolve().parent
spec=importlib.util.spec_from_file_location('sky_reasoning_setup',HERE/'sky.py')
sky=importlib.util.module_from_spec(spec);spec.loader.exec_module(sky)

def args(**extra):
    return types.SimpleNamespace(base_url='http://127.0.0.1:1/v1',model='commandcode/deepseek/deepseek-v4.1-flash',
                                 key_env='SKY_TEST_KEY',image='sha256:'+'a'*64,pull_image=False,**extra)

class SetupReasoningTests(unittest.TestCase):
    def test_legacy_call_keeps_exact_default_config(self):
        self.assertEqual(sky.model_config(args()),{
            'base_url':'http://127.0.0.1:1/v1','model':'commandcode/deepseek/deepseek-v4.1-flash',
            'api_key_env':'SKY_TEST_KEY','max_output_tokens':12000,'reasoning_effort':'high',
            'economy':{'selective_inputs':True,'prefill_sources':False,'prefill_references':False}})

    def test_every_explicit_level_is_kept_without_mapping(self):
        original=sky.model_config(args())
        for effort in sky.REASONING_EFFORTS:
            with self.subTest(effort=effort):
                value=sky.model_config(args(reasoning_effort=effort))
                self.assertEqual(value,{**original,'reasoning_effort':effort})

    def test_invalid_direct_setup_has_no_filesystem_or_docker_side_effect(self):
        for effort in ['auto','HIGH','',None,42]:
            with self.subTest(effort=effort),tempfile.TemporaryDirectory() as d:
                with patch.object(sky,'BASE',Path(d)),patch.object(sky,'verify'),patch.object(sky,'docker') as docker:
                    with self.assertRaisesRegex(ValueError,'Invalid reasoning effort'):
                        sky.setup(args(reasoning_effort=effort))
                    docker.assert_not_called();self.assertEqual(list(Path(d).iterdir()),[])

    def test_real_setup_persists_selected_value_and_refuses_reconfigure(self):
        image={'Architecture':'amd64','Os':'linux','Config':{'Volumes':None}}
        profile={'image_id':'sha256:'+'a'*64}
        fake_profile=types.SimpleNamespace(make_profile=lambda image,root:profile)
        with tempfile.TemporaryDirectory() as d:
            root=Path(d).resolve();(root/'runtime').mkdir()
            response=types.SimpleNamespace(returncode=0,stdout=json.dumps([image]))
            with patch.object(sky,'BASE',root),patch.object(sky,'verify'),patch.object(sky.sys,'platform','linux'),patch.object(sky,'docker',return_value=response),patch.dict(sys.modules,{'image_profile':fake_profile}),contextlib.redirect_stdout(io.StringIO()):
                sky.setup(args(reasoning_effort='low'))
                stored=json.loads((root/'config.json').read_text())
                self.assertEqual(stored,sky.model_config(args(reasoning_effort='low')))
                before=(root/'config.json').read_bytes()
                with self.assertRaisesRegex(ValueError,'Already configured'):
                    sky.setup(args(reasoning_effort='high'))
                self.assertEqual((root/'config.json').read_bytes(),before)

    def test_setup_distinguishes_offline_engine_from_missing_pinned_image(self):
        inspect_failed=types.SimpleNamespace(returncode=1)
        for engine_rc,message in [(1,'Container engine is unavailable'),(0,'Pinned toolchain image is missing')]:
            with self.subTest(engine_rc=engine_rc),tempfile.TemporaryDirectory() as d:
                root=Path(d).resolve()
                with patch.object(sky,'BASE',root),patch.object(sky,'verify'),patch.object(sky.sys,'platform','linux'),patch.object(
                    sky,'docker',side_effect=[inspect_failed,types.SimpleNamespace(returncode=engine_rc)]
                ) as docker:
                    with self.assertRaisesRegex(ValueError,message):
                        sky.setup(args())
                    self.assertEqual(docker.call_args_list,[call('image','inspect',args().image),call('info')])
                    self.assertEqual(list(root.iterdir()),[])

    def test_setup_retries_after_generated_profile_and_interpreter(self):
        image={'Architecture':'amd64','Os':'linux','Config':{'Volumes':None}}
        response=types.SimpleNamespace(returncode=0,stdout=json.dumps([image]))
        fake_profile=types.SimpleNamespace(make_profile=lambda image,root:{'image_id':'sha256:'+'a'*64})
        real_save=sky.save
        with tempfile.TemporaryDirectory() as d:
            root=Path(d).resolve()
            (root/'runtime').mkdir()
            (root/'runs').mkdir()
            def fail_config(path,value):
                if path.name=='config.json':
                    raise OSError('injected configuration write failure')
                real_save(path,value)
            with patch.object(sky,'BASE',root),patch.object(sky,'verify'),patch.object(sky.sys,'platform','linux'),patch.object(sky,'docker',return_value=response),patch.dict(sys.modules,{'image_profile':fake_profile}),contextlib.redirect_stdout(io.StringIO()):
                with patch.object(sky,'save',side_effect=fail_config), self.assertRaisesRegex(OSError,'injected'):
                    sky.setup(args())
                self.assertTrue((root/'runs').is_dir())
                self.assertEqual(list((root/'runtime').iterdir()),[])
                self.assertFalse((root/'config.json').exists())
                sky.setup(args())
                self.assertTrue((root/'config.json').is_file())

    def test_cli_default_explicit_and_invalid_selection(self):
        for arguments,expected in [([], 'high'),(['--reasoning-effort','low'],'low')]:
            with patch.object(sky,'setup',return_value=None) as setup,patch.object(sys,'argv',['sky','setup','--model','fixture',*arguments]):
                self.assertEqual(sky.main(),0)
                self.assertEqual(setup.call_args.args[0].reasoning_effort,expected)
        with patch.object(sky,'setup') as setup,patch.object(sys,'argv',['sky','setup','--model','fixture','--reasoning-effort','auto']),contextlib.redirect_stderr(io.StringIO()):
            with self.assertRaises(SystemExit) as e:sky.main()
            self.assertEqual(e.exception.code,2);setup.assert_not_called()

if __name__=='__main__':unittest.main()
