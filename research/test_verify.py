"""Checks for exported results using the published aggregate evidence."""
import csv
import io
import unittest
from pathlib import Path

from verify import DATA, verify_result_rows


class PublishedResultsTests(unittest.TestCase):
    def setUp(self):
        results = Path(__file__).resolve().parents[1] / 'site/research/downloads/results.csv'
        with results.open(encoding='utf-8', newline='') as source:
            reader = csv.DictReader(source)
            self.fields = reader.fieldnames
            self.rows = list(reader)

    def verify(self, rows):
        output = io.StringIO()
        writer = csv.DictWriter(output, self.fields)
        writer.writeheader()
        writer.writerows(rows)
        output.seek(0)
        verify_result_rows(csv.DictReader(output), DATA['strata'])

    def test_accepts_all_strata_in_any_order(self):
        self.verify(reversed(self.rows))

    def test_rejects_modified_mini_arm(self):
        for field in ('mini_logical', 'mini_strict'):
            with self.subTest(field=field):
                modified = dict(self.rows[0])
                modified[field] = str(int(modified[field]) + 1)
                with self.assertRaisesRegex(ValueError, field):
                    self.verify([modified, *self.rows[1:]])

    def test_each_stratum_must_appear_once(self):
        with self.assertRaisesRegex(ValueError, 'Missing'):
            self.verify(self.rows[1:])
        with self.assertRaisesRegex(ValueError, 'Unexpected'):
            self.verify([*self.rows, self.rows[0]])
