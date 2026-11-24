# Sky с мастером подключения

Кандидат **0.1.0-beta.3-rc.3+onboarding.1** для macOS Apple Silicon, Windows x64 и Linux x64. Скачайте архив своей платформы из [успешной сборки ветки](https://github.com/teo-nex/Sky/actions/workflows/sky-guided-onboarding.yml?query=branch%3Afeature%2Fsky-guided-onboarding). В артефакте лежат архив и квитанция INSTALL-CHECK.json с его SHA-256.

## Быстрая установка

1. Распакуйте архив целиком. Запустите **Install Sky.command** на Mac, **Install Sky.cmd** на Windows или **./install-sky.sh** в Linux.
2. Держите запущенным контейнерный движок. На Windows используйте Docker Desktop в режиме Linux. На Mac подойдёт Docker Desktop или существующая VM Podman. Python входит в пакет.
3. В открывшейся странице OpenAI войдите в ChatGPT и подтвердите подключение. Доступные модели и квота зависят от плана, региона и настроек аккаунта. Если рекомендуемой модели нет в каталоге, мастер предложит выбрать доступную. Sky использует [ChatGPT plan usage](https://developers.openai.com/siwc/token-sharing-open-source).
4. В меню выберите **Connect a project**. Укажите папку, MCP-клиент, разрешённые файлы и команду проверки. Для демонстрации можно выбрать **Run a sample task with Sky**. Перед единственным заданием установщик спросит согласие на расход квоты.

Установщик работает в каталоге текущего пользователя. Повторный запуск сверяет файлы и продолжает работу с этой же установкой. Артефакты предварительной сборки не подписаны. Для установки без авторизации и контейнерной проверки передайте установщику **--install-only**, для отдельного входа через браузер — **--login-only**. Если мастер закрылся, запустите установщик снова или добавьте **onboard** к напечатанной команде Sky.

## Подключение и первый запуск

Мастер показывает разрешённые файлы и команду проверки до записи. Для Codex он добавляет проектную MCP-конфигурацию и выставляет флаги отключения штатных субагентов в этом проекте. Если обнаружатся конфликтующие настройки, воспользуйтесь ручным режимом MCP. Для другого stdio-клиента мастер выводит команду и аргументы, которые нужно скопировать в настройки этого клиента. Команда **agent-remove --project ПУТЬ** возвращает исходные проектные файлы при отсутствии конфликтов.

После подключения откройте папку как доверенный проект в своём клиенте. Попросите родителя вызвать **sky_policy** и поручите ему одну задачу в согласованной области. Встроенная проверка мастера подтверждает MCP-соединение с сервером. Вызов **sky_policy** из вашего клиента подтверждает, что подключение видит сам клиент. Воркер возвращает проверенный кандидат для просмотра и явного применения.

## Демо и сравнение

Ниже **sky** обозначает полную команду, которую печатает установщик. Для публичного мини-примера используйте **sky demo --allow-model-calls**. Sky создаст отдельную папку, получит кандидат через MCP, независимо проверит его и сохранит квитанцию **DEMO.json**. Рабочую копию задания он оставит без правок.

Для сравнения нужны Git, Codex CLI и отдельный **CODEX_HOME** со входом через ChatGPT и файловой авторизацией. Добавьте команду ниже после настройки аккаунта.

~~~text
sky benchmark --against codex --codex-home ПУТЬ --model МОДЕЛЬ --allow-model-calls
~~~

Команда запускает два сеанса Codex и допускает одно задание Sky на одинаковом публичном примере. Оба запуска используют заданную родительскую модель, воркер — модель из установки Sky. **BENCHMARK.json** содержит итоги независимой проверки, время, входные и выходные токены и известные кэшированные токены. В проходе Codex + Sky расход родителя и воркера указан отдельно. Разница появляется только при успешной приёмке обоих результатов и полном учёте входа и выхода. Сырые журналы, включая stderr и JSONL Codex, остаются локально. Сравнение одной задачи показывает результат этой пробы.

## Если шаг остановился

Запустите **sky doctor** после исправления указанной причины. Команда **chatgpt-login** повторяет вход. Команда **chatgpt-logout** отключает аккаунт от установки. Текущую квоту можно проверить в [настройках ChatGPT](https://chatgpt.com/settings/usage). При обращении с ошибкой укажите ОС, версию Sky и шаг. Перед отправкой журналов удалите ключи и приватные данные.

## English quick start

Extract the entire archive and run the installer for your platform. Keep Docker running in Linux container mode. On macOS an existing Podman VM also works. Sign in to ChatGPT in your browser. Choose **Connect a project** to confirm the writable scope, check and client, or **Run a sample task with Sky** to test one isolated task with your model quota. Reload the trusted project in Codex or copy the manual stdio settings to your MCP client. The optional **benchmark** command compares one task using a dedicated signed-in Codex home.

The package bundles [Astral standalone CPython 3.12.16](https://github.com/astral-sh/python-build-standalone/releases/tag/20261110) and its accompanying licenses.
