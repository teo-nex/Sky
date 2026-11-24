"""Regressions for comparisons and the isolated candidate grader."""
import json
from pathlib import Path
import tempfile
import unittest

import benchmark
import onboarding


class GuidedTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name).resolve()

    def test_independent_grade_never_executes_sample(self):
        project = onboarding.public_fixture(self.root / 'project')
        sample = project / 'sample.py'
        sample.write_text('VALUE = 7\nraise RuntimeError()\n', encoding='utf-8')
        self.assertFalse(onboarding.accepted(project, project))
        sample.write_text('VALUE = 7\n', encoding='utf-8')
        self.assertTrue(onboarding.accepted(project, project))
        (project / 'acceptance.py').write_text('pass\n', encoding='utf-8')
        self.assertFalse(onboarding.accepted(project, project))

    def usage(self, records, complete=True):
        path = self.root / 'events.jsonl'
        path.write_text(''.join(json.dumps(event) + '\n' for event in records), encoding='utf-8')
        return benchmark.parent_usage(path, complete)

    def test_combines_only_measured_totals(self):
        usage = self.usage([{'type': 'turn.started'},
                            {'type': 'turn.completed', 'usage': {'input_tokens': 80, 'output_tokens': 20}}])
        self.assertEqual(usage['state'], 'complete')
        worker = {'state': 'complete', 'input_tokens': 5, 'output_tokens': 2, 'cached_input_tokens': 0}
        self.assertEqual(benchmark.combined_usage(usage, worker),
                         {'input_tokens': 85, 'output_tokens': 22, 'cached_input_tokens': None})

    def test_interrupted_turn_does_not_report_total(self):
        usage = self.usage([{'type': 'turn.started'},
                            {'type': 'turn.completed', 'usage': {'input_tokens': 80, 'output_tokens': 20}},
                            {'type': 'turn.started'}, {'type': 'turn.failed'}], complete=False)
        self.assertEqual(usage['state'], 'partial')
        self.assertEqual(usage['known_tokens']['input_tokens'], 80)
        self.assertIsNone(usage['input_tokens'])
        self.assertIsNone(benchmark.combined_usage(usage, {'state': 'unknown'})['output_tokens'])
