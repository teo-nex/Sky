"""Presentation derived from accepted aggregates; missing baselines stay missing."""
import json
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
BASELINES = json.loads((ROOT / 'research/comparators.json').read_text())

RANGE_NOTE = {
 'en': 'Observed range across the two tested configurations for each model: minimum and maximum reductions of total logical tokens versus mini. These are not confidence intervals, a pooled estimate, or a guaranteed saving. Configuration-level results and uncertainty remain in the methods.',
 'ru': 'Наблюдаемый диапазон по двум проверенным конфигурациям каждой модели: минимальное и максимальное снижение суммарных логических токенов относительно mini. Это не доверительный интервал, не объединённая оценка и не обещание экономии. Результаты конфигураций и неопределённость сохранены в методике.'}

def model_ranges(data):
 result = []
 for name in dict.fromkeys(s['model'] for s in data['strata']):
  strata = [s for s in data['strata'] if s['model'] == name]
  reductions = [100 * (1 - s['arms']['sky']['logical'] / s['arms']['mini']['logical']) for s in strata]
  result.append({'model':name, 'label':'Luna' if name == 'codex/gpt-6-luna' else 'DeepSeek',
   'low':min(reductions), 'high':max(reductions), 'configurations':len(strata)})
 return result

def percent_range(row, lang='en'):
 text = f"{row['low']:.1f}–{row['high']:.1f}%"
 return text.replace('.', ',') if lang == 'ru' else text

def comparison_rows(lang):
 ru = lang == 'ru'
 return [
  ['Sky / mini-SWE-agent', 'Измерено · v359' if ru else 'Measured · v359', '24 задачи · 192 исполнения · Luna и DeepSeek' if ru else '24 tasks · 192 executions · Luna and DeepSeek'],
  ['Sky / Codex CLI · '+('чистый' if ru else 'clean'), 'Нет сопоставленного результата' if ru else 'No matched result yet', 'Отдельный минимальный профиль; без пользовательских MCP, skills и памяти.' if ru else 'Separate minimal profile; no personal MCP servers, skills or memory.'],
  ['Sky / Codex · '+('повседневный профиль' if ru else 'daily profile'), 'Нет сопоставленного результата' if ru else 'No matched result yet', 'Замороженный повседневный профиль с MCP, skills и инструкциями; все отличия раскрываются.' if ru else 'Frozen daily profile with MCP servers, skills and instructions; all deviations disclosed.']]

HISTORY_NOTE = {
 'en': 'Separate historical evidence: 704 matched Codex-parent pairs on MBPP functions used 180,745,271 known logical tokens with the native worker versus 84,048,526 with Sky (53.5% fewer); strict successes were 597 versus 594. This used the historical configured native worker and Sky v177, not clean Codex or the current daily profile. Parent plus worker totals are counted. The wider programme is partial with 13 unresolved operational usage attempts; the secondary readout did not freshly reparse every raw SSE stream. It is not a result for the v359 tasks or the current beta.',
 'ru': 'Отдельные исторические данные: в 704 сопоставленных парах с родителем Codex на функциях MBPP учтено 180 745 271 известных логических токенов у native-воркера против 84 048 526 у Sky (на 53,5% меньше); строгих успехов — 597 против 594. Это исторический настроенный native-воркер и Sky v177, а не чистый Codex или нынешний повседневный профиль. Учтены родитель и воркер. Более широкая программа неполная, с 13 неразрешёнными инфраструктурными попытками без usage; вторичный разбор не перепроверял заново каждый сырой поток SSE. Это не результат для задач v359 или текущей беты.'}
