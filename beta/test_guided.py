"""Regressions for comparisons and the isolated candidate grader."""
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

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

    def test_isolated_parent_receives_only_the_generated_mcp_entry(self):
        import tomllib

        project = onboarding.public_fixture(self.root / 'project')
        entry = {'command': str(self.root / 'Sky runtime' / 'python'), 'args': ['-I', 'serve'],
                 'startup_timeout_sec': 20, 'tool_timeout_sec': 720, 'env_vars': []}
        with patch.object(benchmark.subprocess, 'run') as launch:
            launch.return_value.returncode = 0
            benchmark.run_parent('codex', project, self.root, 'model', 'medium', 'task', mcp=entry)
        command = launch.call_args.args[0]
        config = next(flag for flag in command if flag.startswith('mcp_servers.sky='))
        self.assertEqual(tomllib.loads(config)['mcp_servers']['sky'], entry)
        self.assertIn('--ignore-user-config', command)
        self.assertIn('--ephemeral', command)
        self.assertNotIn('--trust', command)

    def test_windows_npm_launcher_uses_the_packaged_executable(self):
        launcher = self.root / 'codex.cmd'
        executable = self.root / ('node_modules/@openai/codex/node_modules/@openai/codex-win32-x64/'
                                  'vendor/x86_64-pc-windows-msvc/bin/codex.exe')
        executable.parent.mkdir(parents=True)
        executable.touch()
        with patch.object(benchmark.shutil, 'which', side_effect=[None, str(launcher)]):
            self.assertEqual(benchmark.codex_binary(None, windows=True), str(executable))
