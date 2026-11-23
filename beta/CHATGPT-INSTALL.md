# Sky с входом через ChatGPT

Экспериментальная сборка `0.1.0-beta.3-rc.3+chatgpt.1` для macOS на Apple Silicon, Windows x64 и Linux x64.

## Установка

1. Распакуйте архив полностью. На macOS откройте `Install Sky.command`, на Windows — `Install Sky.cmd`. На Linux запустите в распакованной папке `./install-sky.sh`.
2. Sky проверит установленный контейнерный движок и откроет страницу OpenAI в браузере. Войдите в свой аккаунт и разрешите Sky использовать лимиты вашего плана ChatGPT. Установщик вернётся к диагностике и выведет команду для запуска Sky.
3. Откройте проект в своём кодинг-агенте и попросите его подключить Sky через MCP. Передайте ему выведенную команду Sky и укажите, какие файлы можно менять и какие проверки запускать.

Установщик ставит Sky в каталог текущего пользователя и поставляет свой Python. Для входа хватает браузера и доступного плана ChatGPT. Для запуска воркеров нужен включённый Docker либо, на macOS, существующая VM Podman. Ветка использует официальный предварительный режим [ChatGPT plan usage](https://developers.openai.com/siwc/token-sharing-open-source). Доступ и модели определяются вашим аккаунтом, регионом и политикой рабочей области.

Если установка остановилась, исправьте причину и откройте тот же установщик снова. Если хотите подключить аккаунт до настройки контейнера, добавьте `--login-only` к команде установщика. При локальной установке на macOS из Terminal используйте `./"Install Sky.command"`. На Windows можно запускать `& '.\Install Sky.cmd'` в PowerShell. Эти бета-архивы не подписаны.

## Подключение проекта

К выведенной команде Sky добавьте `agent-init --project <путь> --write <файл> --check <проверка>`. Чтобы записать MCP-конфигурацию в проект Codex, добавьте `--codex`. Для других MCP-клиентов используйте опубликованную команду из результата `agent-init`. Затем перезапустите клиент, если он считывает MCP-конфигурацию при открытии проекта.

Sky считает входные, выходные и кэшированные токены воркера по ответам OpenAI. Родительский агент учитывается отдельно. Абонентский расход зависит от лимитов плана. Окно и расход можно посмотреть в [ChatGPT](https://chatgpt.com/settings/usage).

Для повторного входа используйте `chatgpt-login`, для отключения — `chatgpt-logout`.
На Windows для удаления установки запустите `sky.py uninstall --yes` из установленного каталога через `python\python.exe` из распакованного архива. Для удаления журнала заданий тоже сначала сохраните нужные результаты, затем добавьте `--purge`.

## English quick start

Extract the entire archive. Open the installer for your platform. Keep Docker running (an existing Podman VM also works on macOS). Continue with ChatGPT in your browser, then follow the displayed command to configure your project's MCP access. The installer includes Python. Any prerequisites error can be fixed and the same installer rerun. Start it with `--login-only` to connect your account before setting up containers.

The release bundles [Astral standalone CPython 3.12.16](https://github.com/astral-sh/python-build-standalone/releases/tag/20261110). Its accompanying license files are included in the Python directory.
