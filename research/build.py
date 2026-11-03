#!/usr/bin/env python3
"""Build the static bilingual research edition. Python stdlib only.
Run from any directory. Optional PDF rendering is a separate command.
"""
import csv,hashlib,html,io,json,pathlib,re
from content import CHAPTERS
from comparison import BASELINES,RANGE_NOTE,HISTORY_NOTE,model_ranges,percent_range,comparison_rows
ROOT=pathlib.Path(__file__).resolve().parents[1]
DATA=json.loads((ROOT/'research/evidence.json').read_text())
RECOVERED=json.loads((ROOT/'research/historical-index.json').read_text())
LANGS=('en','ru')
T={
'en':{'title':'Context. Execution. Evidence.','subtitle':'An experimental report on Sky and coding-agent efficiency.','edition':'RESEARCH EDITION / 03 NOVEMBER 2026','toc':'Contents','home':'Sky home','research':'Research','read':'Read chapter','download':'Download the full report','pdf':'PDF edition','full':'Read as one page','data':'Aggregate data · JSON','csv':'Results · CSV','prev':'Previous','next':'Next','note':'Interpretation','skip':'Skip to content','chapter':'Chapter','minute':'min read','scope':'24 authored tasks · 6 families · 2 models · 2 hosts','abstract':'In the controlled engineering cohort, Sky used 31.0–47.7% fewer logical tokens with Luna and 62.6–64.3% fewer with DeepSeek than mini. Both systems passed every functional check. The study also documents mixed earlier results, incomplete accounting and the limits of what this comparison can establish.','stat1':'main executions, fully audited','stat2':'distinct task identities','stat3':'authoritative main requests','disclaimer':'Research snapshots · Private repository · No universal saving or quality-equivalence claim','summary':'The result, with its boundaries','guide':'Follow the evidence','long':'Fourteen chapters. One shared evidence dataset.','unit':'Numbers refer to the v359 main cohort unless a different series is named. Historical cohorts stay separate.','quality':'All 192 candidates passed functional checks. Strict: Sky 96/96, mini 91/96. The five differences were file-scope violations.','foot':'Source snapshots, methods and aggregate results. Raw traces and private graders are excluded.','tablecaption':'Sky / mini · 24 paired tasks per host/model stratum','reduction':'Fewer logical tokens','ratio':'Logical-token ratio (Sky / mini)','ci':'Pointwise 95% task-cluster bootstrap interval','family':'Family','task':'Task / objective','edit':'Repair scope','single':'One module; read multiple','multi':'Two-module repair','fulltitle':'Full research report','none':'Unavailable','sky':'Sky','mini':'mini'},
'ru':{'title':'Контекст. Исполнение. Данные.','subtitle':'Экспериментальный отчёт о Sky и эффективности кодовых агентов.','edition':'ИССЛЕДОВАТЕЛЬСКАЯ РЕДАКЦИЯ / 3 НОЯБРЯ 2026','toc':'Содержание','home':'Главная Sky','research':'Исследование','read':'Читать главу','download':'Скачать полный отчёт','pdf':'Версия PDF','full':'Читать одной страницей','data':'Агрегаты · JSON','csv':'Результаты · CSV','prev':'Назад','next':'Далее','note':'Интерпретация','skip':'К содержанию страницы','chapter':'Глава','minute':'мин чтения','scope':'24 авторские задачи · 6 семейств · 2 модели · 2 хоста','abstract':'В контролируемой инженерной серии Sky использовал относительно mini на 31,0–47,7% меньше логических токенов с Luna и на 62,6–64,3% — с DeepSeek. Обе системы прошли все функциональные проверки. Отчёт также раскрывает неоднозначные ранние результаты, неполный учёт и границы выводов этого сравнения.','stat1':'основных исполнений с полным аудитом','stat2':'различные идентичности задач','stat3':'авторитетных основных запроса','disclaimer':'Исследовательские снимки · Закрытый репозиторий · Нет обещания универсальной экономии или эквивалентного качества','summary':'Результат и его границы','guide':'Проследить цепочку данных','long':'Четырнадцать глав. Единый набор проверенных агрегатов.','unit':'Если другая серия не указана, цифры относятся к основной v359. Исторические серии учитываются отдельно.','quality':'Все 192 кандидата прошли функциональные проверки. Строгий успех: Sky 96/96, mini 91/96. Пять расхождений связаны с областью записи файлов.','foot':'Снимки исходников, методы и агрегаты. Сырые трассы и приватные грейдеры не раскрываются.','tablecaption':'Sky / mini · 24 парные задачи в группе «хост × модель»','reduction':'Меньше логических токенов','ratio':'Отношение логических токенов (Sky / mini)','ci':'Поточечный 95% интервал кластерного бутстрэпа','family':'Семейство','task':'Задача / цель','edit':'Область ремонта','single':'Один модуль; чтение нескольких','multi':'Ремонт двух модулей','fulltitle':'Полный исследовательский отчёт','none':'Недоступно','sky':'Sky','mini':'mini'}}
FAMILIES={
'multi_file_api_refactor':('API compatibility','Совместимость API'),
'stateful_event_idempotency':('State & idempotency','Состояние и идемпотентность'),
'serialization_stream_boundary':('Serialization & streams','Сериализация и потоки'),
'cli_filesystem_integration':('CLI & filesystems','CLI и файловые системы'),
'graph_workflow_scheduling':('Graph & workflow','Графы и рабочие процессы'),
'cache_concurrency_lifecycle':('Cache & lifecycle','Кэши и жизненный цикл')}
TASK_RU=['Совместимое объединение слоёв конфигурации','Миграция API курсорной пагинации','Реестр псевдонимов и совместимый поиск','Округление счетов и прежние итоги','Проекция событий с ревизиями','Входящая очередь с токенами доставки','Аренды с логическими часами и fencing','Журнал контрольных точек подписчиков','Инкрементальные UTF-8 фреймы с длиной','Сохранение границ таблиц CSV','Правки диапазонов байтов UTF-8','Канонический query-кодек с повторами','CLI манифеста содержимого','Атомарное версионное обновление JSON','Копирование выбранных файлов с предварительной проверкой','Замена строк в дереве с dry-run','Волны зависимостей с замыканием цели','Критический путь и объяснение цели','Повторяемый рабочий процесс зависимостей','Детерминированный планировщик ресурсов','TTL LRU с логическими часами и загрузчиком','Асинхронный singleflight-кэш с безопасной отменой','Жизненный цикл аренды пула ресурсов','Кэш зависимостей с отклонением устаревшей сборки']
TASK_DESC=[
('Merge nested layers without input mutation; preserve legacy lookup behavior.','Объединять вложенные слои без изменения входа, сохраняя прежний поиск.'),
('Keep cursor traversal and compatibility entry points coherent.','Согласовать обход курсоров и совместимые точки входа.'),
('Resolve aliases while preserving the specified public API.','Разрешать псевдонимы с сохранением заданного публичного API.'),
('Reconcile rounding rules with the legacy totals interface.','Согласовать правила округления с прежним интерфейсом итогов.'),
('Apply event revisions with stable projection semantics.','Применять ревизии событий с устойчивой семантикой проекции.'),
('Handle retried deliveries without duplicate state changes.','Обрабатывать повторные доставки без дублирования изменений состояния.'),
('Reject stale lease operations using logical-clock fencing.','Отклонять устаревшие операции аренды через логические часы и fencing.'),
('Maintain subscriber progress through checkpoint operations.','Поддерживать прогресс подписчиков через операции контрольных точек.'),
('Preserve framing when UTF-8 data arrives in chunks.','Сохранять фреймы при порционном поступлении UTF-8.'),
('Preserve row and field boundaries through CSV processing.','Сохранять границы строк и полей при обработке CSV.'),
('Apply byte-range edits without corrupting UTF-8 boundaries.','Применять байтовые правки без повреждения границ UTF-8.'),
('Canonicalize query encoding without dropping duplicate entries.','Канонизировать query-кодирование без потери повторных записей.'),
('Connect filesystem traversal with a deterministic content-manifest CLI.','Связать обход файлов с детерминированным CLI манифеста.'),
('Connect a versioned state update with atomic CLI behavior.','Связать версионное изменение состояния с атомарным поведением CLI.'),
('Validate selected-file copy operations before applying changes.','Проверять копирование выбранных файлов до внесения изменений.'),
('Keep preview and applied literal tree replacements consistent.','Согласовать предпросмотр и применение буквальных замен в дереве.'),
('Schedule dependency waves over the requested target closure.','Планировать волны зависимостей в замыкании заданной цели.'),
('Connect critical-path timing with target explanations.','Связать расчёт критического пути с объяснением целей.'),
('Maintain dependency workflow state across retry operations.','Сохранять состояние процесса зависимостей при повторах.'),
('Produce deterministic scheduling under resource constraints.','Детерминированно планировать при ограниченных ресурсах.'),
('Combine TTL, LRU ordering and loader integration.','Согласовать TTL, порядок LRU и интеграцию загрузчика.'),
('Share asynchronous work safely when callers cancel.','Безопасно разделять асинхронную работу при отмене вызывающих.'),
('Connect resource leasing, release and context-manager lifetime.','Согласовать выдачу ресурсов, возврат и контекстный менеджер.'),
('Invalidate dependent cache entries and reject stale builds.','Инвалидировать зависимые записи и отклонять устаревшие сборки.')]
HISTORY=[
('v225','Parent batching / Sky v177','Пакетирование родителя / Sky v177','24 jobs/arm; 8 paired bundles','24 задания/сторону; 8 парных пакетов','Logical −48.65%; uncached +2.39%; both delivered 24/24.','Логические −48,65%; без кэша +2,39%; сдача 24/24 у обеих сторон.'),
('v252','Configured Codex worker vs Sky v177','Настроенный Codex-воркер против Sky v177','48 jobs/arm; 6 families','48 заданий/сторону; 6 семейств','Logical −81.81%; late content-only 42→37/48.','Логические −81,81%; поздняя content-only оценка 42→37/48.'),
('v212 / v327','Specification & feedback; offline reanalysis','Спецификация и обратная связь; офлайн-пересмотр','4 pairs; one known task','4 пары; одна известная задача','Strict 0→1/4; logical +50.93%.','Строгий успех 0→1/4; логические +50,93%.'),
('v274','Specification clarification','Уточнение спецификации','16 pairs; 2 known tasks + pilots','16 пар; 2 известные задачи + пилоты','Strict 12→15/16; uncached 21,033→45,972.','Строгий успех 12→15/16; без кэша 21 033→45 972.'),
('v281 / v331','Invalid-edit feedback / experimental v272','Обратная связь после неверной правки / v272','4 pairs + pilots','4 пары + пилоты','Strict 0→1/4; not release v177.','Строгий успех 0→1/4; это не релиз v177.'),
('v295 / v299','Skill-loop pilots','Пилоты skill-loop','2 pilots; main 0','2 пилота; основной прогон 0','Driver failure; 522,051 operational logical tokens.','Сбой драйвера; 522 051 инфраструктурный логический токен.'),
('v300 / v302','Skill-loop intervention','Изменение skill-loop','12 jobs/arm; 6 families','12 заданий/сторону; 6 семейств','Strict 8→11/12; logical −26.24%.','Строгий успех 8→11/12; логические −26,24%.'),
('v313 / v314','Separate skill-loop replication','Отдельное повторение skill-loop','6 jobs/arm; same families','6 заданий/сторону; те же семейства','Strict 6→4/6; logical −27.95%; quality hold.','Строгий успех 6→4/6; логические −27,95%; качество не принято.'),
('v324 / v325','Stronger public checks; offline export','Усиленные публичные проверки; офлайн-экспорт','12 pairs; 3 tasks + pilots','12 пар; 3 задачи + пилоты','Strict 11→10/12; logical +12.21%; not promoted.','Строгий успех 11→10/12; логические +12,21%; кандидат не принят.'),
('v332–v345 / v347','Native CLI workers vs Sky v177','Native CLI-воркеры против Sky v177','2,113/2,400 pairs; 200 task IDs','2 113/2 400 пар; 200 идентификаторов','Logical −56.8%; strict 1,800→1,790; partial, 13 unknown.','Логические −56,8%; строгий успех 1 800→1 790; неполная серия, 13 неизвестных.'),
('v351–v357','Sky / mini, function cohorts','Sky / mini, серии на функциях','400 + 400 + 1,600 executions','400 + 400 + 1 600 исполнений','Cohorts separate; quality tradeoffs and missingness retained.','Серии раздельны; потери качества и пропуски сохранены.'),
('v359','Sky / mini, authored engineering bank','Sky / mini, авторский инженерный банк','192 executions; 24 tasks','192 исполнения; 24 задачи','Main complete; zero unknown; all functional checks pass.','Основная серия полная; неизвестных нет; все функциональные проверки пройдены.')]

def n(v): return f'{v:,}'.replace(',','\u2009')
def host(s): return 'PC1 · Windows' if s=='pc1-windows' else 'PC2 · Linux'
def model(s): return 'Luna' if 'luna' in s else 'DeepSeek'
def block(kind,**kw): return {'kind':kind,**kw}
def tb(head,rows): return block('table',head=head,body=rows)
def expand(b,lang):
 t=T[lang];ru=lang=='ru'
 if b['kind'] in ('p','h2','note'): return [block(b['kind'],text=b[lang])]
 if b['kind']=='table': return [tb(b['headers'][lang],[r[1 if ru else 0] for r in b['rows']])]
 if b['kind']=='results':
  rows=[]
  for s in DATA['strata']:
   lo,hi=s['logical_ratio_ci95'];arms=s['arms']
   rows.append([host(s['host'])+' / '+model(s['model']),n(arms['sky']['logical']),n(arms['mini']['logical']),f"{s['logical_ratio']:.3f}× [{lo:.3f}–{hi:.3f}]",f"{100*(1-s['logical_ratio']):.1f}%",f"{arms['sky']['strict_quality_passes']}/24 · {arms['mini']['strict_quality_passes']}/24"])
  return [tb(['Хост / модель','Токены Sky','Токены mini','Отношение [95% ДИ]','Снижение','Строгий Sky · mini'] if ru else ['Host / model','Sky tokens','mini tokens','Ratio [95% CI]','Reduction','Strict Sky · mini'],rows)]
 if b['kind']=='ranges':
  return [tb(['Модель','Меньше логических токенов Sky / mini'] if ru else ['Model','Fewer logical tokens, Sky / mini'],[[r['label'],percent_range(r,lang)] for r in model_ranges(DATA)]),block('p',text=RANGE_NOTE[lang])]
 if b['kind']=='comparators':
  return [tb(['Сравнение','Статус','Условия'] if ru else ['Comparison','Status','Condition'],comparison_rows(lang)),block('note',text=HISTORY_NOTE[lang])]
 if b['kind']=='detail':
  rows=[]
  for s in DATA['mechanism']:
   a=s['arms'];rows.append([host(s['host'])+' / '+model(s['model']),f"{a['sky']['requests']} / {a['mini']['requests']}",f"{a['sky']['worker_seconds']:.1f} / {a['mini']['worker_seconds']:.1f}",f"{a['sky']['root_seconds']:.1f} / {a['mini']['root_seconds']:.1f}",t['none'] if a['sky']['cached_input'] is None else f"{n(a['sky']['cached_input'])} / {n(a['mini']['cached_input'])}",t['none'] if a['sky']['uncached_input'] is None else f"{n(a['sky']['uncached_input'])} / {n(a['mini']['uncached_input'])}"])
  return [tb(['Хост / модель','Запросы S / m','Секунды воркера S / m','Секунды исполнения S / m','Кэш S / m','Без кэша S / m'] if ru else ['Host / model','Requests S / m','Worker seconds S / m','Root seconds S / m','Cached S / m','Uncached S / m'],rows)]
 if b['kind']=='components':
  rows=[]
  for s in DATA['mechanism']:
   a=s['arms'];rows.append([host(s['host'])+' / '+model(s['model'])]+[n(a['sky'][k])+' / '+n(a['mini'][k]) for k in ['known_first_input','known_later_input','known_output','tool_calls']])
  return [tb(['Хост / модель','Первый ввод S / m','Поздний ввод S / m','Вывод S / m','Инструменты S / m'] if ru else ['Host / model','First input S / m','Later input S / m','Output S / m','Tool calls S / m'],rows)]
 if b['kind']=='protocol':
  return [tb(['Параметр','Одинаковые условия'] if ru else ['Parameter','Matched condition'],[
   ['Модели' if ru else 'Models','codex/gpt-6-luna; commandcode/deepseek/deepseek-v4.1-flash'],
   ['Лимиты' if ru else 'Limits','32 requests · 96 tools · 600 s · 192,000 UTF-8 bytes' if not ru else '32 запроса · 96 инструментальных вызовов · 600 с · 192 000 байт UTF-8'],
   ['Режим / вывод' if ru else 'Mode / output','high / default · 12,000 output tokens'],
   ['Файлы' if ru else 'Files','Identical public starting files; independent reading; no source preload.' if not ru else 'Одинаковые исходные публичные файлы; самостоятельное чтение; без предзагрузки исходников.'],
   ['Параллелизм' if ru else 'Concurrency','8 paired blocks/host; arms serial.' if not ru else '8 парных блоков/хост; стороны пары последовательно.'],
   ['Повторы' if ru else 'Retries','No quality retries, fallback or claimed-outcome replacement.' if not ru else 'Без повторов ради качества, fallback и замены исходов.']])]
 if b['kind']=='history':
  return [tb(['Серия','Вмешательство','Объём','Результат / ограничение'] if ru else ['Series','Intervention','Scale','Result / limit'],[[r[0],r[2 if ru else 1],r[4 if ru else 3],r[6 if ru else 5]] for r in HISTORY])]
 if b['kind']=='recovered':
  return [tb(['Архивная серия','Файлы результатов / оценок','Статус'] if ru else ['Archived campaign','Result / grade files','Status'],[[r['study'],f"{n(r['result_files'])} / {n(r['grade_files'])}" if r['result_files'] is not None else ('Вложенные запуски; см. статус' if ru else 'Nested runs; see status'),r['note_ru' if ru else 'note_en']] for r in RECOVERED['studies']])]
 if b['kind']=='tasks':
  result=[]
  for fid,(en,rs) in FAMILIES.items():
   result.append(block('h2',text=rs if ru else en))
   for i,task in enumerate(DATA['tasks']):
    if task['family']!=fid:continue
    result.append(block('h3',text=f"{i+1:02d} · "+(TASK_RU[i] if ru else task['title'])))
    result.append(block('p',text=TASK_DESC[i][1 if ru else 0]))
    result.append(block('meta',text=task['id']+' · '+t['multi' if task['edit_stratum']=='multi_edit' else 'single']))
    result.append(block('p',text=(f"Test methods: {task['public_test_methods']} public / {task['private_test_methods']} private." if not ru else f"Тестовых методов: {task['public_test_methods']} публичных / {task['private_test_methods']} приватных.")))
  return result
 if b['kind']=='sources':
  result=[]
  for x in DATA['source_branches']:
   result.append(block('h3',text=x['platform'].title()))
   result.append(block('p',text=f"[{x['branch']}](https://github.com/teo-nex/Sky/tree/{x['branch']})"))
   result.append(block('meta',text='Commit: '+x['commit']))
   result.append(block('meta',text='Binary SHA-256: '+x['final_research_binary_sha256']))
   result.append(block('p',text=(f"{x['source_files_verified']} source files and {x['helper_files_verified']} helper files verified." if not ru else f"Проверено {x['source_files_verified']} файлов исходников и {x['helper_files_verified']} файлов помощников.")))
  result.append(block('p',text=('mini-SWE-agent source commit: ' if not ru else 'Коммит mini-SWE-agent: ')+DATA['mini_commit']))
  return result
 if b['kind']=='hashes':return [tb(['Артефакт','SHA-256'] if ru else ['Artifact','SHA-256'],list(DATA['evidence_sha256'].items()))]
 if b['kind']=='chart': return [block('chart')]
 raise ValueError(b['kind'])

def blocks(c,lang):return [x for b in c['blocks'] for x in expand(b,lang)]
def inline(s):
 # All text is authored; escape first, then permit only Markdown links with explicit https URLs.
 escaped=html.escape(s)
 return re.sub(r'\[([^\]]+)\]\((https://[^\s)]+)\)',r'<a href="\2">\1</a>',escaped)
def range_cards(lang):
 cards=''.join('<article class="range-card"><p class="eyebrow">'+r['label']+'</p><strong>'+percent_range(r,lang)+'</strong><p>'+('меньше логических токенов' if lang=='ru' else 'fewer logical tokens')+'</p><span>Sky / mini-SWE-agent</span></article>' for r in model_ranges(DATA))
 details='Методика, конфигурации и доверительные интервалы →' if lang=='ru' else 'Methods, configurations and confidence intervals →'
 return '<div class="range-grid">'+cards+'</div><p class="range-note">'+RANGE_NOTE[lang]+'</p><a class="range-method" href="results.html">'+details+'</a>'
def comparator_panel(lang):
 title='И оба варианта Codex' if lang=='ru' else 'And both Codex baselines'
 copy='Чистый CLI и повседневный профиль — разные условия. Пока сопоставленных измерений для них нет; исторический native-воркер не заменяет эти два теста.' if lang=='ru' else 'Clean CLI and the daily profile are different conditions. Neither has a matched measurement yet; the historical native-worker study does not replace these two tests.'
 table=render_block(tb(['Сравнение','Статус','Условия'] if lang=='ru' else ['Comparison','Status','Condition'],comparison_rows(lang)),lang)
 link='Протокол двух сравнений · ещё не запущены →' if lang=='ru' else 'Protocol for both comparisons · not launched yet →'
 return '<section class="overview comparator-panel"><p class="eyebrow">02 / Codex</p><h2>'+title+'</h2><p class="range-note">'+copy+'</p>'+table+'<a class="range-method" href="../../../docs/research/CODEX-COMPARISON.md">'+link+'</a></section>'
def forest(lang):
 t=T[lang];svg=[f'<svg class="forest" viewBox="0 0 880 334" role="img" aria-labelledby="forest-title-{lang} forest-desc-{lang}"><title id="forest-title-{lang}">{t["ratio"]}</title><desc id="forest-desc-{lang}">{t["ci"]}. '+('Все четыре интервала ниже 1; функциональное качество имеет потолок.' if lang=='ru' else 'All four intervals are below 1; functional quality has a ceiling.')+'</desc>']
 for tick in [0,.25,.5,.75,1]:
  x=250+tick*470;svg.append(f'<line x1="{x}" y1="28" x2="{x}" y2="264" stroke="{ "#d4a76b" if tick==1 else "#2e3646"}" stroke-dasharray="4 5"/><text x="{x}" y="293" text-anchor="middle" fill="#b7b8bf" font-size="14">{tick:g}</text>')
 for i,s in enumerate(DATA['strata']):
  y=63+i*56;lo,hi=s['logical_ratio_ci95'];x=lambda v:250+v*470
  svg.append(f'<text x="8" y="{y+5}" fill="#eae3d6" font-size="16">{host(s["host"])} / {model(s["model"])}</text><line x1="{x(lo)}" y1="{y}" x2="{x(hi)}" y2="{y}" stroke="#d4a76b" stroke-width="3"/><circle cx="{x(s["logical_ratio"])}" cy="{y}" r="6" fill="#f9dca9"/><text x="755" y="{y+5}" fill="#eae3d6" font-size="16">{s["logical_ratio"]:.3f}×</text>')
 svg.append(f'<text x="485" y="325" fill="#9b9da3" text-anchor="middle" font-size="13">{t["ratio"]}</text></svg>')
 mobile='<div class="forest-mobile">'
 for s in DATA['strata']:
  lo,hi=s['logical_ratio_ci95'];mobile+=f'<div class="forest-cell"><div><span>{host(s["host"])} / {model(s["model"])}</span><strong>{s["logical_ratio"]:.3f}×</strong></div><div class="interval-track" aria-hidden="true"><i style="left:{lo*100:.2f}%;width:{(hi-lo)*100:.2f}%"></i><b style="left:{s["logical_ratio"]*100:.2f}%"></b></div><p>95%: {lo:.3f}–{hi:.3f} · {100*(1-s["logical_ratio"]):.1f}% '+('меньше токенов' if lang=='ru' else 'fewer tokens')+'</p></div>'
 mobile+='</div>'
 explanation=('Отношение = токены Sky ÷ токены mini. 0.690× означает 69% расхода mini, то есть на 31% меньше; это не номер версии. Хосты показаны раздельно, причинный эффект ОС не измерен.' if lang=='ru' else 'Ratio = Sky tokens ÷ mini tokens. 0.690× means 69% of mini’s token total, or 31% fewer; it is not a version number. Hosts are reported separately; an OS causal effect was not measured.')
 return '<figure>'+''.join(svg)+mobile+f'<figcaption>{t["ci"]} · 20,000 · seed 359332<br>{explanation}</figcaption></figure>'
def render_block(b,lang):
 k=b['kind']
 if k in ('p','h2','h3'):return f'<{k}>{inline(b["text"])}</{k}>'
 if k=='note':return f'<aside class="callout"><span class="eyebrow">{T[lang]["note"]}</span><p>{inline(b["text"])}</p></aside>'
 if k=='meta':return '<p class="data-label">'+inline(b['text'])+'</p>'
 if k=='table':return '<p class="table-hint">'+('Прокрутите таблицу вправо →' if lang=='ru' else 'Scroll table horizontally →')+'</p><div class="table-wrap" role="region" aria-label="'+T[lang]['tablecaption']+'" tabindex="0"><table><thead><tr>'+''.join('<th scope="col">'+inline(x)+'</th>' for x in b['head'])+'</tr></thead><tbody>'+''.join('<tr>'+''.join('<td'+(' class="numeric"' if re.fullmatch(r'[0-9\s.,/\[\]–−·%]+',str(v)) else '')+'>'+inline(str(v))+'</td>' for v in row)+'</tr>' for row in b['body'])+'</tbody></table></div>'
 if k=='chart':return forest(lang)
 raise ValueError(k)
def nav(lang,c=None,full=False):
 t=T[lang];other='ru' if lang=='en' else 'en';filename=(c['slug']+'.html') if c else ('report.html' if full else 'index.html')
 return f'<a class="skip" href="#main">{t["skip"]}</a><header class="paper-nav"><a class="paper-brand" href="../../index.html" aria-label="{t["home"]}"><img src="../../assets/sky-logo.svg" width="78" height="54" alt="Sky"></a><a class="nav-research" href="index.html">{t["research"]} <span>/ 2026</span></a><nav aria-label="Language"><a href="../en/{filename}" lang="en" hreflang="en" {"aria-current=\"page\"" if lang=="en" else ""}>EN</a><span aria-hidden="true">/</span><a href="../ru/{filename}" lang="ru" hreflang="ru" {"aria-current=\"page\"" if lang=="ru" else ""}>RU</a></nav></header>'
def shell(lang,title,body,c=None,full=False):
 t=T[lang];other='ru' if lang=='en' else 'en';file=c['slug']+'.html' if c else 'report.html' if full else 'index.html'
 return '<!doctype html>\n'+f'<html lang="{lang}"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><meta name="theme-color" content="#06070a"><meta name="description" content="{html.escape(t["abstract"],quote=True)}"><title>{html.escape(title)} — Sky Research</title><link rel="icon" href="../../assets/sky-icon.svg"><link rel="stylesheet" href="../research.css"><link rel="alternate" hreflang="{other}" href="../{other}/{file}"></head><body>'+nav(lang,c,full)+body+f'<footer class="paper-footer"><a href="index.html">SKY / RESEARCH</a><p>{t["foot"]}</p><a href="https://github.com/teo-nex/Sky">GitHub ↗</a></footer></body></html>'
def downloads(lang):
 t=T[lang];history='Ранние архивы · CSV' if lang=='ru' else 'Early archive inventory · CSV';return f'<div class="downloads"><a class="primary-link" href="../downloads/sky-research.{lang}.pdf">{t["pdf"]} ↓</a><a href="report.html">{t["full"]} →</a><a href="../downloads/evidence.json" download>{t["data"]} ↓</a><a href="../downloads/results.csv" download>{t["csv"]} ↓</a><a href="../downloads/historical-index.csv" download>{history} ↓</a></div>'
def main():
 for lang in LANGS:
  t=T[lang];dest=ROOT/'site/research'/lang;dest.mkdir(parents=True,exist_ok=True)
  cards=''.join(f'<a class="chapter-card" href="{c["slug"]}.html"><span class="chapter-no">{i+1:02d}</span><div><h3>{c["title"][lang]}</h3><p>{c["deck"][lang]}</p></div><span class="card-arrow" aria-hidden="true">↗</span></a>' for i,c in enumerate(CHAPTERS))
  intro=f'<main id="main"><section class="paper-hero"><p class="eyebrow">{t["edition"]}</p><h1>{t["title"]}</h1><p class="hero-subtitle">{t["subtitle"]}</p><p class="abstract">{t["abstract"]}</p><p class="scope-line">{t["scope"]}</p>{downloads(lang)}<div class="paper-stats"><div><strong>192</strong><span>{t["stat1"]}</span></div><div><strong>24</strong><span>{t["stat2"]}</span></div><div><strong>1,036</strong><span>{t["stat3"]}</span></div></div></section><section class="overview"><p class="eyebrow">01 / {t["summary"]}</p><h2>{t["reduction"]}</h2>{range_cards(lang)}<p class="overview-note">{t["quality"]}</p><p class="muted">{t["unit"]}</p></section>{comparator_panel(lang)}<section class="contents" id="contents"><p class="eyebrow">03 / {t["guide"]}</p><h2>{t["long"]}</h2><div class="chapter-grid">{cards}</div></section><aside class="publication-note">{t["disclaimer"]}</aside></main>'
  (dest/'index.html').write_text(shell(lang,t['title'],intro))
  sidebar=f'<aside class="paper-rail"><p class="eyebrow"><a href="index.html#contents">{t["toc"]}</a></p><ol>'+''.join(f'<li><a href="{c["slug"]}.html">{c["title"][lang]}</a></li>' for c in CHAPTERS)+'</ol>'+downloads(lang)+'</aside>'
  full_sections=[];md=[f'# {t["title"]}',t['subtitle'],t['edition'],t['abstract'],'']
  for i,c in enumerate(CHAPTERS):
   bb=blocks(c,lang);article=''.join(render_block(b,lang) for b in bb);words=sum(len(str(b).split()) for b in bb)
   header=f'<p class="eyebrow">{t["chapter"]} {i+1:02d} / 14 · {max(2,round(words/190))} {t["minute"]}</p><h1>{c["title"][lang]}</h1><p class="chapter-deck">{c["deck"][lang]}</p>'
   pager='<nav class="chapter-pager" aria-label="'+t['toc']+'">'+(f'<a href="{CHAPTERS[i-1]["slug"]}.html">← {t["prev"]}<span>{CHAPTERS[i-1]["title"][lang]}</span></a>' if i else '<a href="index.html">← '+t['toc']+'</a>')+(f'<a href="{CHAPTERS[i+1]["slug"]}.html">{t["next"]} →<span>{CHAPTERS[i+1]["title"][lang]}</span></a>' if i+1<len(CHAPTERS) else '<a href="index.html">'+t['toc']+' ↗</a>')+'</nav>'
   current=sidebar.replace('href="'+c['slug']+'.html"','aria-current="page" href="'+c['slug']+'.html"')
   body=f'<div class="paper-layout">{current}<main id="main" class="paper-article">{header}{article}{pager}</main></div>'
   (dest/(c['slug']+'.html')).write_text(shell(lang,c['title'][lang],body,c))
   full_sections.append(f'<section class="print-chapter" id="{c["slug"]}">{header}{article}</section>')
   md.extend([f'## {i+1:02d}. {c["title"][lang]}',c['deck'][lang],''])
   for b in bb:
    k=b['kind']
    if k in ('p','note','meta'):md.extend([b['text'],''])
    elif k in ('h2','h3'):md.extend([('### ' if k=='h2' else '#### ')+b['text'],''])
    elif k=='table':md.extend(['| '+' | '.join(b['head'])+' |','| '+' | '.join(['---']*len(b['head']))+' |']+['| '+' | '.join(map(str,row))+' |' for row in b['body']]+[''])
   md.append('')
  (dest/'report.html').write_text(shell(lang,t['fulltitle'],f'<main id="main" class="full-report"><div class="report-cover"><p class="eyebrow">{t["edition"]}</p><h1>{t["title"]}</h1><p>{t["subtitle"]}</p>{downloads(lang)}</div>'+''.join(full_sections)+'</main>',full=True))
  (ROOT/f'docs/research/REPORT.{lang}.md').write_text('\n'.join(md).rstrip()+'\n')
 downloads_dir=ROOT/'site/research/downloads';downloads_dir.mkdir(exist_ok=True)
 (downloads_dir/'comparators.json').write_bytes((ROOT/'research/comparators.json').read_bytes())
 (downloads_dir/'evidence.json').write_bytes((ROOT/'research/evidence.json').read_bytes())
 with (downloads_dir/'results.csv').open('w',newline='') as f:
  writer=csv.writer(f,lineterminator='\n');writer.writerow(['study','host','model','pairs','sky_logical','mini_logical','ratio','ci95_low','ci95_high','sky_functional','mini_functional','sky_strict','mini_strict','unknown_usage'])
  for s in DATA['strata']:
   a=s['arms'];writer.writerow(['v359',s['host'],s['model'],24,a['sky']['logical'],a['mini']['logical'],s['logical_ratio'],*s['logical_ratio_ci95'],a['sky']['functional_passes'],a['mini']['functional_passes'],a['sky']['strict_quality_passes'],a['mini']['strict_quality_passes'],0])
 (downloads_dir/'historical-index.json').write_bytes((ROOT/'research/historical-index.json').read_bytes())
 with (downloads_dir/'historical-index.csv').open('w',newline='') as f:
  fields=['study','date','result_files','grade_files','fresh_full_raw_audit','current_beta_measurement','note_en','note_ru'];writer=csv.DictWriter(f,fieldnames=fields,lineterminator='\n');writer.writeheader();writer.writerows(RECOVERED['studies'])
 print(f'Built {len(CHAPTERS)} chapters × 2 languages; 32 HTML pages; Markdown reports; shared data and recovered archive inventory.')
if __name__=='__main__':main()
