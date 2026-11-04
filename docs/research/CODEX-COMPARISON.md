# Codex comparison: two distinct baselines

**Historical protocol record (v359).** A later, separately registered [published-release study](BETA2-MIRRORED.en.md) is now complete: it measures clean official Codex CLI 0.166.0 in common Linux OCI, rather than native CLI on each OS. It does not measure the frozen daily profile. The draft status and zero-result statements below refer only to this historical protocol.

**Исторический протокол v359.** Новое [исследование опубликованной сборки](BETA2-MIRRORED.ru.md) завершено отдельно: чистый официальный Codex CLI 0.166.0 работает в Linux OCI на всех хостах. Повседневный профиль не измерен. Указания ниже об отсутствии результатов относятся к прежнему протоколу.

Status: **protocol draft; not registered, qualified or launched. No new model results.**

The requested comparison includes both a clean native Codex CLI and a frozen copy of the operator's daily configuration. Neither currently has a matched result on the v359 engineering tasks. The historical configured native-worker study is separate. [Machine-readable coverage](../../research/comparators.json).

1. **Clean CLI:** pin one native Codex binary and its built-in instructions. Use an isolated profile without personal MCP servers, skills, memory or operator instructions. Do not strip the CLI's own task-solving instructions to improve its score.
2. **Daily profile:** use the same binary with a frozen copy of the daily configuration, instructions and enabled integrations. Record which definitions were actually loaded and which tools were actually used. This is a configuration comparison, not a measurement of Codex defaults. Private profile contents stay local.
3. **Sky and mini:** run new matched arms from pinned source snapshots in the same new cohort. Historical v359 observations cannot serve as contemporaneous control arms for a later beta or CLI version.

Before registration, qualify effective configuration and permissions without inference. Loading a file does not prove that the client loaded its instructions or tools. If an instruction requires delegation through Sky, a daily-profile run using that delegation must be labelled **daily profile with Sky**; silently removing the rule does not preserve the profile. Any adapted profile is an additional, explicitly labelled condition.

Use the same task IDs, initial public files, acceptance tests, output limits and task-level deadlines. All agents read files themselves; no solution/source preload, gold patch or private-test access. Keep fixed task-level resource caps and count every request, including native children and tool-triggered model calls. A CLI request that is incompatible with the exact route is a qualification failure, not permission to substitute a different model. Start with `codex/gpt-6-luna`; a DeepSeek-through-Codex cell is eligible only after separate protocol qualification with the exact authorized route.

The daily profile may expose personal-data integrations or remote mutable services. Inventory these before a run and qualify the evaluation boundary. Do not grant an experiment permission to read private accounts or change live services. A blocked or adapted cell stays visibly blocked or adapted; it is not passed off as a faithful daily profile.

Register the task allocation, balanced arm order, repetitions, source/profile hashes, limits, stopping rules and analysis before model calls. Retain all quality, scope, budget and infrastructure outcomes, with no quality retries. Meter actual upstream raw usage and terminal events; unknown usage stays unknown. Report parent, children and combined input, cached/uncached input, output, logical tokens, latency, functional quality, strict quality and operational attrition. Analyse by model and configuration, clustering by task across repetitions. Agree the quality criterion and power before making a quality-equivalence claim. Keep the display range separate from confidence intervals.

## Русская версия

Статус: **проект протокола; не зарегистрирован, не квалифицирован и не запущен. Новых модельных результатов нет.**

Сравниваем два разных Codex: чистый CLI со штатными инструкциями и отдельную замороженную копию повседневного профиля с его MCP, skills, памятью и правилами. Бинарник одинаковый, личные настройки пользователя не меняются. Содержимое личного профиля остаётся локальным. Проверяем фактически загруженные инструкции и инструменты, а не только наличие файлов.

Sky и mini нужны как новые сопоставленные стороны той же серии. Старые цифры v359 не заменяют контроль для новой версии CLI или текущей беты. Если повседневное правило требует делегировать через Sky, такой прогон называется «повседневный профиль со Sky». Нельзя незаметно удалить правило и продолжать называть профиль исходным. Доступ к личным аккаунтам и изменения действующих сервисов эксперименту не предоставляются; недоступная или адаптированная конфигурация отмечается явно.

Одинаковые задания, публичные исходные файлы, тесты и лимиты; самостоятельное чтение, без предзагрузки решения, эталонных правок и приватных тестов. Считаем все вызовы, включая дочерние модели, и отдельно показываем родителя, детей и общий расход. Начальная модель — `codex/gpt-6-luna`; DeepSeek через Codex допустим только после отдельной проверки протокола с точным разрешённым маршрутом, без подмены модели.

До вызовов регистрируем задачи, сбалансированный порядок, повторения, хэши кода и профилей, лимиты, остановки и анализ. Не повторяем неудачные решения ради качества. Неизвестный расход не равен нулю. Сохраняем функциональное и строгое качество, инфраструктурные потери, время, ввод, кэш, вывод и общие логические токены. Анализ — отдельно по моделям и конфигурациям с кластеризацией по задаче. Критерий допустимого изменения качества и мощность задаём заранее. Диапазон на главной странице не является доверительным интервалом.

Configuration semantics: [official OpenAI documentation](https://developers.openai.com/codex/config-basic).
