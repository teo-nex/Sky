"""Deterministic document admission and usage accounting, no encoder/model calls."""
import importlib.util
import json
from pathlib import Path
import tempfile
import unittest

TOOLS=Path(__file__).resolve().parents[1]/'tools'
def load(name):
    spec=importlib.util.spec_from_file_location(name,TOOLS/(name+'.py'))
    module=importlib.util.module_from_spec(spec);spec.loader.exec_module(module);return module
docs=load('compress_documents');meter=load('usage_accounting')


class Accounting(unittest.TestCase):
    def test_subsets_are_never_added_twice(self):
        usage=dict(prompt_tokens=100,completion_tokens=40,total_tokens=140,
            prompt_tokens_details=dict(cached_tokens=80),completion_tokens_details=dict(reasoning_tokens=30))
        result=meter.aggregate([dict(usage=usage),dict(usage=None)])
        self.assertEqual(result['logical_tokens_known'],140)
        self.assertEqual(result['usage_unknown_requests'],1)
        self.assertIsNone(result['logical_tokens_exact'])
        self.assertEqual(result['cached_input_tokens_known'],80)
        self.assertEqual(meter.normalize(dict(input_tokens=100,output_tokens=40))['logical_tokens'],140)

    def test_invalid_and_missing_counts_cannot_look_free(self):
        for usage in [dict(prompt_tokens=True,completion_tokens=1),dict(prompt_tokens=-1,completion_tokens=1),
            dict(prompt_tokens=1,completion_tokens=1,total_tokens=0),
            dict(prompt_tokens=1,completion_tokens=1,prompt_tokens_details=dict(cached_tokens=2))]:
            with self.assertRaises(ValueError):meter.normalize(usage)
        self.assertFalse(meter.normalize({})['known'])
        self.assertFalse(meter.normalize(dict(total_tokens=100))['known'])


class Documents(unittest.TestCase):
    def test_model_family_comes_from_metadata_not_directory_name(self):
        with tempfile.TemporaryDirectory(prefix='arbitrary-name-') as name:
            root=Path(name)
            for kind,expected in [('bert','bert-base-multilingual-cased'),('xlm-roberta','xlm-roberta-large')]:
                (root/'config.json').write_text(json.dumps(dict(model_type=kind,architectures=['ModelForTokenClassification'])))
                self.assertEqual(docs.model_family(root),expected)
            for kind,architecture in [('bert','BertForCausalLM'),('unsupported','ModelForTokenClassification')]:
                (root/'config.json').write_text(json.dumps(dict(model_type=kind,architectures=[architecture])))
                with self.assertRaises(ValueError):docs.model_family(root)

    def test_only_explicit_readonly_nonrequirement_documents(self):
        with tempfile.TemporaryDirectory() as name:
            root=Path(name).resolve();(root/'guide.md').write_text('reference '*200)
            (root/'code.py').write_text('x=1\n'*200)
            draft=dict(inputs=['guide.md','code.py'],scope=dict(write=['code.py']),requirements=[])
            before=(root/'guide.md').read_bytes()
            admitted=docs.prepare(root,draft,['guide.md']);self.assertEqual(len(admitted),1)
            for path in ['code.py','../guide.md','/etc/passwd','missing.md']:
                with self.assertRaises((ValueError,FileNotFoundError)):docs.prepare(root,draft,[path])
            draft['requirements']=[dict(source='guide.md')]
            with self.assertRaises(ValueError):docs.prepare(root,draft,['guide.md'])
            self.assertEqual((root/'guide.md').read_bytes(),before)

    def test_adapter_contract_has_explicit_synthetic_encoder(self):
        class SyntheticEncoder:
            def compress_prompt(self,text,**kwargs):
                assert kwargs==dict(rate=0.5,force_tokens=['\n','?'])
                return dict(compressed_prompt='advisory',origin_tokens=100,compressed_tokens=10)
        result,rows=docs.compress([('guide.md','long '*100,'a'*64)],SyntheticEncoder(),0.5)
        self.assertEqual(result[0]['sha256'],'a'*64)
        self.assertTrue(rows[0]['model_tokens_not_measured'])
        self.assertGreaterEqual(rows[0]['compression_seconds'],0)


if __name__=='__main__':unittest.main()
