#!/usr/bin/env python3
"""Render both full research reports with ReportLab. No inference or network.
Dependency: reportlab. Embedded fonts are the repository's OFL fonts.
"""
import html,pathlib,re
from reportlab.pdfgen import canvas
from reportlab.pdfbase import pdfmetrics
from reportlab.pdfbase.ttfonts import TTFont
from reportlab.lib import colors
from reportlab.lib.styles import ParagraphStyle
from reportlab.lib.enums import TA_LEFT
from reportlab.platypus import SimpleDocTemplate,Paragraph,Spacer,PageBreak,LongTable,TableStyle,KeepTogether
from reportlab.graphics.shapes import Drawing,Line,Circle,String
from content import CHAPTERS
from build import ROOT,DATA,T,blocks,host,model
FONT_DIR=ROOT/'site/assets'
pdfmetrics.registerFont(TTFont('SkyInter',str(FONT_DIR/'Inter.ttf')))
pdfmetrics.registerFont(TTFont('SkyMono',str(FONT_DIR/'JetBrainsMono.ttf')))
pdfmetrics.registerFontFamily('SkyInter',normal='SkyInter',bold='SkyInter',italic='SkyInter',boldItalic='SkyInter')
GOLD=colors.HexColor('#a5753c');INK=colors.HexColor('#15181f');MUTED=colors.HexColor('#555d69');WIDTH=499.28
ST={
 'p':ParagraphStyle('Body',fontName='SkyInter',fontSize=9.2,leading=14.3,textColor=INK,spaceAfter=9,allowWidows=0,allowOrphans=0),
 'h1':ParagraphStyle('Chapter',fontName='SkyInter',fontSize=27,leading=32,spaceAfter=18,textColor=INK),
 'h2':ParagraphStyle('Section',fontName='SkyInter',fontSize=16,leading=21,spaceBefore=16,spaceAfter=10,keepWithNext=True,textColor=INK),
 'h3':ParagraphStyle('Subsection',fontName='SkyInter',fontSize=12,leading=17,spaceBefore=14,spaceAfter=8,keepWithNext=True,textColor=INK),
 'deck':ParagraphStyle('Deck',fontName='SkyInter',fontSize=11.5,leading=18,textColor=MUTED,spaceAfter=18),
 'meta':ParagraphStyle('Meta',fontName='SkyMono',fontSize=7,leading=11,textColor=GOLD,spaceAfter=12,wordWrap='CJK'),
 'note':ParagraphStyle('Note',fontName='SkyInter',fontSize=9,leading=14,textColor=INK,backColor=colors.HexColor('#f6f1e9'),borderPadding=12,spaceBefore=16,spaceAfter=18),
 'cell':ParagraphStyle('Cell',fontName='SkyInter',fontSize=7.5,leading=11,textColor=INK,wordWrap='CJK'),
 'head':ParagraphStyle('Head',fontName='SkyInter',fontSize=7,leading=10,textColor=GOLD,wordWrap='CJK'),
 'toc':ParagraphStyle('Contents',fontName='SkyInter',fontSize=11,leading=16,textColor=INK,spaceAfter=12),
}
def markup(text):
 s=html.escape(str(text));s=re.sub(r'\[([^\]]+)\]\((https://[^\s)]+)\)',r'<link href="\2" color="#8a602b">\1</link>',s)
 # Thin spaces render consistently in embedded font.
 return s.replace('\u2009',' ')
def frame(c,doc):
 c.saveState();w,h=doc.pagesize
 c.setStrokeColor(colors.HexColor('#d6cbbb'));c.setLineWidth(.4);c.line(54,40,w-54,40)
 c.setFillColor(MUTED);c.setFont('SkyMono',7);c.drawString(54,27,'SKY / RESEARCH / 2026-11-03');c.drawRightString(w-54,27,str(doc.page));c.restoreState()
def cover(c,doc,lang):
 c.saveState();w,h=doc.pagesize;c.setFillColor(colors.HexColor('#06070a'));c.rect(0,0,w,h,fill=1,stroke=0)
 c.setStrokeColor(colors.HexColor('#59442c'));c.line(54,h-110,w-54,h-110)
 c.setFillColor(colors.HexColor('#d4a76b'));c.setFont('SkyMono',9);c.drawString(54,h-75,'SKY / RESEARCH EDITION / 2026-11-03')
 title=['Context.','Execution.','Evidence.'] if lang=='en' else ['Контекст.','Исполнение.','Данные.']
 c.setFillColor(colors.HexColor('#eae3d6'));c.setFont('SkyInter',43)
 for i,line in enumerate(title):c.drawString(52,h-196-i*55,line)
 sub=T[lang]['subtitle'];para=Paragraph(markup(sub),ParagraphStyle('CoverSubtitle',fontName='SkyInter',fontSize=15,leading=23,textColor=colors.HexColor('#d1c8b9')));_,ph=para.wrap(w-108,130);para.drawOn(c,54,h-407-ph)
 para=Paragraph(markup(T[lang]['abstract']),ParagraphStyle('CoverAbstract',fontName='SkyInter',fontSize=10.5,leading=17,textColor=colors.HexColor('#b1afb0')));_,ph=para.wrap(w-108,150);para.drawOn(c,54,244-ph)
 c.setFillColor(colors.HexColor('#d4a76b'));c.setFont('SkyMono',9);c.drawString(54,104,'24 TASKS / 192 EXECUTIONS / 1,036 REQUESTS' if lang=='en' else '24 ЗАДАЧИ / 192 ИСПОЛНЕНИЯ / 1 036 ЗАПРОСОВ')
 c.setFont('SkyInter',8);c.drawString(54,74,'14 chapters / English edition' if lang=='en' else '14 глав / Полная русская версия')
 c.restoreState()
class Report(SimpleDocTemplate):
 def afterFlowable(self,flow):
  if isinstance(flow,Paragraph) and getattr(flow,'bookmark',None):
   self.canv.bookmarkPage(flow.bookmark);self.canv.addOutlineEntry(flow.getPlainText(),flow.bookmark,0,False)
def chart(lang):
 d=Drawing(WIDTH,195);x=lambda v:142+v*260
 for v in [0,.25,.5,.75,1]:d.add(Line(x(v),30,x(v),180,strokeColor=colors.HexColor('#d3d6dc'),strokeWidth=.5));d.add(String(x(v),15,f'{v:g}',fontName='SkyInter',fontSize=8,textAnchor='middle',fillColor=MUTED))
 for i,s in enumerate(DATA['strata']):
  y=160-i*36;lo,hi=s['logical_ratio_ci95'];d.add(String(0,y-3,host(s['host'])+' / '+model(s['model']),fontName='SkyInter',fontSize=8));d.add(Line(x(lo),y,x(hi),y,strokeColor=GOLD,strokeWidth=2));d.add(Circle(x(s['logical_ratio']),y,3,fillColor=GOLD,strokeColor=GOLD));d.add(String(425,y-3,f'{s["logical_ratio"]:.3f}×',fontName='SkyMono',fontSize=8))
 return d
def make_table(b):
 cols=len(b['head']);widths=[WIDTH/cols]*cols
 if cols>=5: widths=[WIDTH*.21]+[WIDTH*.79/(cols-1)]*(cols-1)
 if cols==2:widths=[WIDTH*.32,WIDTH*.68]
 data=[[Paragraph(markup(v),ST['head']) for v in b['head']]]+[[Paragraph(markup(v),ST['cell']) for v in row] for row in b['body']]
 tab=LongTable(data,colWidths=widths,repeatRows=1,hAlign='LEFT',spaceBefore=8,spaceAfter=18)
 tab.setStyle(TableStyle([('VALIGN',(0,0),(-1,-1),'TOP'),('BACKGROUND',(0,0),(-1,0),colors.HexColor('#f4f0e9')),('LINEBELOW',(0,0),(-1,0),.6,GOLD),('LINEBELOW',(0,1),(-1,-1),.3,colors.HexColor('#dddfe3')),('LEFTPADDING',(0,0),(-1,-1),7),('RIGHTPADDING',(0,0),(-1,-1),7),('TOPPADDING',(0,0),(-1,-1),8),('BOTTOMPADDING',(0,0),(-1,-1),8)]))
 return tab
def run():
 for lang in ['en','ru']:
  path=ROOT/f'site/research/downloads/sky-research.{lang}.pdf';story=[Spacer(1,1),PageBreak(),Paragraph(T[lang]['toc'],ST['h1'])]
  for i,c in enumerate(CHAPTERS):story.append(Paragraph(f'<link href="#{c["slug"]}" color="#815b2c">{i+1:02d} / {html.escape(c["title"][lang])}</link>',ST['toc']))
  story+=[Spacer(1,20),Paragraph(markup(T[lang]['unit']),ST['note'])]
  for i,c in enumerate(CHAPTERS):
   # These dense chapters fit on one page without orphan continuation pages.
   compact = c['slug'] in {'protocol','next'}
   styles = dict(ST)
   if compact:
    for name in ['p','note','deck','h2','h3']:
     styles[name]=ParagraphStyle('Compact-'+name,parent=ST[name],fontSize=ST[name].fontSize*.96,leading=ST[name].leading*.91,spaceBefore=ST[name].spaceBefore*.75,spaceAfter=ST[name].spaceAfter*.75)
   story.extend([PageBreak(),Paragraph(f'{i+1:02d} / SKY RESEARCH',ST['meta'])]);title=Paragraph(markup(c['title'][lang]),ST['h1']);title.bookmark=c['slug'];story+=[title,Paragraph(markup(c['deck'][lang]),ST['deck'])]
   def render(b):
    if b['kind']=='table':return [make_table(b)]
    if b['kind']=='chart':return [chart(lang),Paragraph(markup(T[lang]['ci']),ST['meta'])]
    return [Paragraph(markup(b['text']),styles[b['kind']])]
   expanded=blocks(c,lang);j=0
   while j<len(expanded):
    b=expanded[j]
    if c['slug']=='tasks' and b['kind']=='h3':
     group=render(b);j+=1
     while j<len(expanded) and expanded[j]['kind'] not in {'h2','h3'}:
      group.extend(render(expanded[j]));j+=1
     story.append(KeepTogether(group))
    else:story.extend(render(b));j+=1
  doc=Report(str(path),pagesize=(595.28,841.89),rightMargin=48,leftMargin=48,topMargin=48,bottomMargin=54,title=T[lang]['title']+' — Sky Research',author='Sky research',subject='Controlled coding-agent experiments; aggregate evidence and limitations')
  doc.build(story,onFirstPage=lambda c,d:cover(c,d,lang),onLaterPages=frame)
  print(lang,path.stat().st_size,'bytes')
if __name__=='__main__':run()
