"""Boundary regressions for the distributed launcher/installer, no model calls."""
import importlib.util,json,os,tempfile,unittest
from pathlib import Path
HERE=Path(__file__).resolve().parent
def load(name,path):
    spec=importlib.util.spec_from_file_location(name,path);m=importlib.util.module_from_spec(spec);spec.loader.exec_module(m);return m
sky=load('beta_sky',HERE/'sky.py');installer=load('beta_installer',HERE/'install.py')
class BetaTests(unittest.TestCase):
    def test_source_is_not_completion(self):self.assertFalse(sky.verified({'turns':[]}));self.assertFalse(sky.verified({'error':'MODEL_HTTP_401'}))
    def test_error_cannot_be_success(self):self.assertFalse(sky.verified({'error':'x','turns':[{'tool_calls':[{'name':'code_verify','arguments':{'complete':True}}],'tool_results':[{'ok':True,'checks':[{'passed':True}]}]}]}))
    def test_scope_hides_credentials(self):
        with tempfile.TemporaryDirectory() as d:
            p=Path(d);(p/'a.py').write_text('x=1');(p/'.env').write_text('SECRET');self.assertEqual(set(sky.selected(p)),{'a.py'})
    def test_hardlink_rejected(self):
        with tempfile.TemporaryDirectory() as d:
            p=Path(d);(p/'a.py').write_text('x=1');os.link(p/'a.py',p/'b.py')
            with self.assertRaises(ValueError):sky.selected(p)
    @unittest.skipIf(os.name=='nt','Unprivileged Windows symlink creation depends on host policy')
    def test_symlink_rejected(self):
        with tempfile.TemporaryDirectory() as d:
            p=Path(d);(p/'a.py').write_text('x=1');(p/'b.py').symlink_to(p/'a.py')
            with self.assertRaises(ValueError):sky.selected(p)
    def test_no_empty_project(self):
        with tempfile.TemporaryDirectory() as d:
            with self.assertRaises(ValueError):sky.selected(Path(d))
    def test_install_refuses_existing(self):
        with tempfile.TemporaryDirectory() as d:
            with self.assertRaises(ValueError):installer.install(HERE,Path(d))
    def test_traversal_manifest_rejected(self):
        with tempfile.TemporaryDirectory() as d:
            p=Path(d);(p/'outside').write_text('x');s=p/'src';s.mkdir();(s/'MANIFEST.json').write_text(json.dumps({'files':{'../outside':'abc'},'platform':'linux-x86_64'}))
            with self.assertRaises(ValueError):installer.install(s,p/'new')
if __name__=='__main__':unittest.main()
