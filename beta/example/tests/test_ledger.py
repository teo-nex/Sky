import copy, json, os, subprocess, sys, tempfile, unittest
from pathlib import Path
from ledger.aggregate import summarize
def row(amount='1',currency='USD',status='posted'):return dict(amount=amount,currency=currency,status=status)
class LedgerTests(unittest.TestCase):
    def test_empty(self):self.assertEqual(summarize([]),{})
    def test_grouped(self):self.assertEqual(summarize([row('1.25'),row('2.75'),row('4','EUR')]),{'EUR':'4.00','USD':'4.00'})
    def test_exact(self):self.assertEqual(summarize([row('0.1')]*10),{'USD':'1.00'})
    def test_refund(self):self.assertEqual(summarize([row('9'),row('-2.01')]),{'USD':'6.99'})
    def test_round_half_up(self):self.assertEqual(summarize([row('1.005')]),{'USD':'1.01'})
    def test_round_after_sum(self):self.assertEqual(summarize([row('.004'),row('.004')]),{'USD':'0.01'})
    def test_trim(self):self.assertEqual(summarize([row(' 2.50 ',' usd ',' POSTED ')]),{'USD':'2.50'})
    def test_skip_first(self):self.assertEqual(summarize([{'status':'cancelled'}]),{})
    def test_invalid(self):
        for v in ('','NaN','Infinity','oops'):
            with self.subTest(v=v),self.assertRaises(ValueError):summarize([row(v)])
    def test_currency(self):
        for v in ('','US','USDD','€UR','123'):
            with self.subTest(v=v),self.assertRaises(ValueError):summarize([row(currency=v)])
    def test_immutable(self):
        rows=[row('2')];before=copy.deepcopy(rows);summarize(rows);self.assertEqual(rows,before)
    def test_order(self):self.assertEqual(list(summarize([row(currency='USD'),row(currency='EUR')])),['EUR','USD'])
    def test_cli(self):
        with tempfile.TemporaryDirectory() as d:
            p=Path(d)/'in.csv';p.write_text('currency,amount,status\nUSD,2.35,posted\nUSD,-.35,posted\n',encoding='utf-8')
            r=subprocess.run([sys.executable,'-B','-m','ledger.cli',str(p)],capture_output=True,text=True)
            self.assertEqual(r.returncode,0,r.stderr);self.assertEqual(json.loads(r.stdout),{'USD':'2.00'})
    def test_cli_invalid(self):
        with tempfile.TemporaryDirectory() as d:
            p=Path(d)/'in.csv';p.write_text('currency,amount,status\nUSD,NaN,posted\n')
            r=subprocess.run([sys.executable,'-B','-m','ledger.cli',str(p)],capture_output=True,text=True)
            self.assertEqual(r.returncode,2);self.assertTrue(r.stderr.strip())
    def test_cli_missing(self):
        r=subprocess.run([sys.executable,'-B','-m','ledger.cli'],capture_output=True,text=True);self.assertEqual(r.returncode,2)
if __name__=='__main__':unittest.main()
