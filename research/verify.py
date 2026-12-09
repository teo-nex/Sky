#!/usr/bin/env python3
"""Offline release checks for aggregate arithmetic, bilingual completeness and local links."""
import csv,hashlib,json,pathlib,re,sys,urllib.parse
from html.parser import HTMLParser
from build import ROOT,DATA,RECOVERED,CHAPTERS,LANGS
class Page(HTMLParser):
 def __init__(self,text):
  super().__init__();self.links=[];self.ids=set();self.lang=None;self.feed(text)
 def handle_starttag(self,tag,attrs):
  a=dict(attrs)
  if tag=='html':self.lang=a.get('lang')
  if a.get('id'):self.ids.add(a['id'])
  for k in ['href','src']:
   if a.get(k):self.links.append(a[k])
def verify_result_rows(reader, strata):
    fields = ['study', 'host', 'model', 'pairs', 'sky_logical', 'mini_logical', 'ratio',
              'ci95_low', 'ci95_high', 'sky_functional', 'mini_functional', 'sky_strict',
              'mini_strict', 'unknown_usage']
    if reader.fieldnames != fields:
        raise ValueError('Unexpected results.csv header')
    remaining = {(s['host'], s['model']): s for s in strata}
    for row in reader:
        key = (row['host'], row['model'])
        s = remaining.pop(key, None)
        if s is None or row['study'] != 'v359' or None in row:
            raise ValueError(f'Unexpected results.csv row {key}')
        sky, mini = s['arms']['sky'], s['arms']['mini']
        expected = [s['execution_pairs'], sky['logical'], mini['logical'],
                    sky['logical'] / mini['logical'], *s['logical_ratio_ci95'],
                    sky['functional_passes'], mini['functional_passes'],
                    sky['strict_quality_passes'], mini['strict_quality_passes'],
                    sky['unknown_usage_attempts'] + mini['unknown_usage_attempts']]
        for field, value in zip(fields[3:], expected, strict=True):
            if type(value)(row[field]) != value:
                raise ValueError(f'results.csv {key}: {field} differs from evidence')
    if remaining:
        raise ValueError('Missing results.csv rows')


def check():
 errors=[];links=0;pages={p:Page(p.read_text()) for p in (ROOT/'site').rglob('*.html')}
 for path,page in pages.items():
  for url in page.links:
   u=urllib.parse.urlsplit(url)
   if u.scheme or u.netloc:continue
   target=(path.parent/urllib.parse.unquote(u.path)).resolve() if u.path else path
   if target.is_dir():target=target/'index.html'
   links+=1
   if not target.exists():errors.append(f'{path.relative_to(ROOT)} missing {url}')
   elif u.fragment and target.suffix=='.html':
    dest=pages.get(target) or Page(target.read_text())
    if urllib.parse.unquote(u.fragment) not in dest.ids:errors.append(f'{path.relative_to(ROOT)} missing fragment {url}')
 for lang in LANGS:
  folder=ROOT/'site/research'/lang
  expected={'index.html','report.html'}|{c['slug']+'.html' for c in CHAPTERS}
  if {p.name for p in folder.glob('*.html')}!=expected:errors.append('chapter coverage '+lang)
  for p in folder.glob('*.html'):
   if pages[p].lang!=lang:errors.append('wrong language '+str(p))
  for c in CHAPTERS:
   if not c['title'].get(lang) or not c['deck'].get(lang):errors.append('missing translation')
   for b in c['blocks']:
    if b['kind'] in ['p','h2','note'] and not b.get(lang):errors.append('missing paragraph translation')
 s=DATA['summary'];arms=[s['arms'][a] for s in DATA['strata'] for a in ['sky','mini']]
 assert sum(x['logical'] for x in arms)==s['logical']==4710218
 assert sum(x['requests'] for x in arms)==s['requests']==1036
 assert sum(x['functional_passes'] for x in arms)==192
 assert sum(x['strict_quality_passes'] for x in arms)==187
 assert len(DATA['tasks'])==24 and len({x['family'] for x in DATA['tasks']})==6
 assert sum(x['edit_stratum']=='multi_edit' for x in DATA['tasks'])==12
 assert all(x['public_test_methods']>0 and x['private_test_methods']>0 for x in DATA['tasks'])
 for x in DATA['strata']:
  a=x['arms'];assert x['logical_ratio']==a['sky']['logical']/a['mini']['logical']
  assert all(a[k]['unknown_usage_attempts']==0 for k in ['sky','mini'])
 for r in DATA['mechanism']:
  for a in r['arms'].values():assert a['known_first_input']+a['known_later_input']+a['known_output']==a['logical']
 assert (ROOT/'site/research/downloads/evidence.json').read_bytes()==(ROOT/'research/evidence.json').read_bytes()
 with (ROOT/'site/research/downloads/results.csv').open(encoding='utf-8',newline='') as csv_file:
  verify_result_rows(csv.DictReader(csv_file), DATA['strata'])
 assert len(RECOVERED['studies'])==6 and RECOVERED['selected_primary_hash_checks']==118
 assert RECOVERED['full_raw_reaudit'] is False and RECOVERED['current_beta_measurement'] is False
 assert RECOVERED['first_ever_Sky_version_recovered'] is False
 assert all(r['fresh_full_raw_audit'] is False and r['current_beta_measurement'] is False for r in RECOVERED['studies'])
 archive_rows=list(csv.DictReader((ROOT/'site/research/downloads/historical-index.csv').open()))
 assert [r['study'] for r in archive_rows]==[r['study'] for r in RECOVERED['studies']]
 assert (ROOT/'site/research/downloads/historical-index.json').read_bytes()==(ROOT/'research/historical-index.json').read_bytes()
 for lang in LANGS:
  assert '0.690×' in (ROOT/f'site/research/{lang}/index.html').read_text()
  assert 'research-v3-20261008' in (ROOT/f'site/research/{lang}/lineage.html').read_text()
 sensitive=re.compile(r'/Volumes/|/Users/|100\.126\.|BEGIN (?:OPENSSH|RSA) PRIVATE KEY|sk-(?:proj-)?[A-Za-z0-9]{20}')
 for p in [ROOT/'README.md',*list((ROOT/'site/research').rglob('*.html')),*list((ROOT/'docs/research').glob('*.md')),ROOT/'research/evidence.json',ROOT/'research/historical-index.json']:
  if sensitive.search(p.read_text()):errors.append('operator-specific or secret-shaped content '+str(p))
 result={'passed':not errors,'html_pages':len(pages),'research_pages':32,'local_links_checked':links,'chapters_per_language':len(CHAPTERS),'languages':list(LANGS),'main_aggregate_checks':True,'errors':errors}
 print(json.dumps(result,ensure_ascii=False,indent=2))
 if errors:sys.exit(1)
if __name__=='__main__':check()
