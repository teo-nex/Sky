#!/usr/bin/env python3
"""Offline release checks for aggregate arithmetic, bilingual completeness and local links."""
import csv,hashlib,json,pathlib,re,sys,urllib.parse
from html.parser import HTMLParser
from build import ROOT,DATA,RECOVERED,CHAPTERS,LANGS
from comparison import BASELINES,model_ranges,percent_range
class Page(HTMLParser):
 def __init__(self,text):
  super().__init__();self.links=[];self.ids=set();self.lang=None;self.feed(text)
 def handle_starttag(self,tag,attrs):
  a=dict(attrs)
  if tag=='html':self.lang=a.get('lang')
  if a.get('id'):self.ids.add(a['id'])
  for k in ['href','src']:
   if a.get(k):self.links.append(a[k])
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
 rows=list(csv.DictReader((ROOT/'site/research/downloads/results.csv').open()));assert len(rows)==4
 for row,s in zip(rows,DATA['strata']):assert int(row['sky_logical'])==s['arms']['sky']['logical'] and float(row['ratio'])==s['logical_ratio']
 assert len(RECOVERED['studies'])==6 and RECOVERED['selected_primary_hash_checks']==118
 assert RECOVERED['full_raw_reaudit'] is False and RECOVERED['current_beta_measurement'] is False
 assert RECOVERED['first_ever_Sky_version_recovered'] is False
 assert all(r['fresh_full_raw_audit'] is False and r['current_beta_measurement'] is False for r in RECOVERED['studies'])
 archive_rows=list(csv.DictReader((ROOT/'site/research/downloads/historical-index.csv').open()))
 assert [r['study'] for r in archive_rows]==[r['study'] for r in RECOVERED['studies']]
 assert (ROOT/'site/research/downloads/historical-index.json').read_bytes()==(ROOT/'research/historical-index.json').read_bytes()
 for lang in LANGS:
  overview=(ROOT/f'site/research/{lang}/index.html').read_text()
  assert all(percent_range(row,lang) in overview for row in model_ranges(DATA))
  assert 'class="forest"' not in overview
  assert 'Codex CLI' in overview
  assert ('daily profile' if lang=='en' else 'повседневный профиль') in overview
  assert '0.690×' in (ROOT/f'site/research/{lang}/results.html').read_text()
  assert 'research-v3-20261008' in (ROOT/f'site/research/{lang}/lineage.html').read_text()
 assert (ROOT/'site/research/downloads/comparators.json').read_bytes()==(ROOT/'research/comparators.json').read_bytes()
 assert all(BASELINES[k]['logical_ratio'] is None and BASELINES[k]['matched_executions']==0 for k in ['codex_clean','codex_daily'])
 old=BASELINES['historical_configured_codex']
 assert old['pairs']==704 and old['native']['combined']['logical_tokens']==180745271 and old['sky']['combined']['logical_tokens']==84048526
 assert old['combined_logical_ratio']==old['sky']['combined']['logical_tokens']/old['native']['combined']['logical_tokens']
 assert not old['fresh_raw_SSE_reaudit'] and not old['clean_CLI'] and not old['current_daily_profile']
 assert old['historical_program_operational_unknown_usage']==13
 sensitive=re.compile(r'/Volumes/|/Users/|100\.126\.|BEGIN (?:OPENSSH|RSA) PRIVATE KEY|sk-(?:proj-)?[A-Za-z0-9]{20}')
 for p in [ROOT/'README.md',*list((ROOT/'site/research').rglob('*.html')),*list((ROOT/'docs/research').glob('*.md')),ROOT/'research/evidence.json',ROOT/'research/historical-index.json']:
  if sensitive.search(p.read_text()):errors.append('operator-specific or secret-shaped content '+str(p))
 result={'passed':not errors,'html_pages':len(pages),'research_pages':32,'local_links_checked':links,'chapters_per_language':len(CHAPTERS),'languages':list(LANGS),'main_aggregate_checks':True,'errors':errors}
 print(json.dumps(result,ensure_ascii=False,indent=2))
 if errors:sys.exit(1)
if __name__=='__main__':check()
