# Sky Study 2 в Codex

Возьмите [пререлиз v0.1.0-beta.3-rc.2+study.2](https://github.com/teo-nex/Sky/releases/tag/v0.1.0-beta.3-rc.2%2Bstudy.2) с коммитом `6cc473174936bbee3c41e28972f7db38a56e2156`. Сверьте архив с приложенным `SHA256SUMS`.

| Система | Архив | Среда для проверок |
| --- | --- | --- |
| Windows x64 | `windows-x86_64.zip` | Docker Desktop в режиме Linux containers |
| macOS Apple Silicon | `macos-arm64.tar.gz` | Одна запущенная Podman VM |
| Linux x64 | `linux-x86_64.tar.gz` | Docker |

Нужны Python 3.11+, 5 ГиБ свободного места на диске установки и локальный OpenAI-совместимый шлюз. Для проверки по умолчанию используется образ Python. Для проекта с Node.js или другими зависимостями сначала подготовьте отдельный образ и передайте его SHA-256 в `setup --image`.

Из распакованного архива выполните команды ниже. Подставьте новый абсолютный путь вместо `<sky>`, а вместо `<project>` — абсолютный путь к репозиторию с `src/example.py` и `tests.py`. Используйте `python3` на macOS и Linux и `python` на Windows.

```text
python -I -B install.py --prefix "<sky>"
python -I -B "<sky>/sky.py" setup --model codex/gpt-6.1-terra --pull-image
python -I -B "<sky>/sky.py" doctor
python -I -B "<sky>/sky.py" agent-init --project "<project>" --write src/example.py --check "python3 -B tests.py" --max-jobs 1 --max-parallel 1 --codex
python -I -B "<sky>/sky.py" agent-doctor --project "<project>"
```

Шлюз по умолчанию слушает `http://127.0.0.1:20128/v1`. Если порт другой, укажите `setup --base-url`. Передайте ключ `SKY_API_KEY` через окружение, доступное Codex. Родительская модель настраивается в Codex отдельно.

Откройте доверенный проект в новом сеансе Codex. Попросите агент вызвать `sky_policy`, затем передать воркеру небольшую задачу одним вызовом `sky_run`. Проверьте статус `SUCCEEDED`, путь к кандидату и прохождение указанной команды. Перенесите принятые правки из кандидата в проект после просмотра. Расход воркера по ответам шлюза хранится в `runs/run-*/stdout.json` внутри каталога установки.

[Проверка релизных архивов на Windows и macOS](https://github.com/teo-nex/Sky/actions/runs/44970838190).
