# Как подключить Sky 4.9 к своему агенту

Sky устанавливается один раз. Вы открываете привычную папку проекта в агенте и поручаете Sky конкретную задачу. Воркер готовит изменения в отдельной копии и возвращает результат проверок. Перенос изменений в проект подтверждаете вы.

Sky распространяется через GitHub Releases. В сравнении 4.8.9 на 19 задачах Linux родитель и воркер вместе использовали на 30,9% меньше токенов, чем чистый Codex. При пересчёте по тарифам API экономия составила 55,6–55,8%. Результат конкретной задачи зависит от объёма контекста, модели и числа попыток. [Методика и результаты](RESEARCH.md)

## 1. Скачать и установить

Скачайте архив для своей системы и файл `SHA256SUMS` со страницы публичного релиза. Скачать их можно без аккаунта GitHub. Сохраните оба в пустой папке и откройте в ней терминал. В архиве находится готовый клиент. Для установки понадобится новая папка в домашнем каталоге, для запуска задач — не менее 5 ГиБ свободного места на диске установки. [Скачать Sky 4.9](https://github.com/teo-nex/Sky/releases/tag/v0.1.0-beta.4.9)

Выберите блок для своей ОС. Он сверяет архив с опубликованной контрольной суммой, распаковывает его и проверяет установленный бинарник. Команды следующих разделов выполняйте в том же терминале.

### macOS на Apple Silicon

```sh
ARCHIVE=sky-native-0.1.0-beta.4.9-macos-arm64.tar.gz
SKY="$HOME/.sky-native-4.9/bin/sky-rs"
awk -v f="$ARCHIVE" '$2 == f {print}' SHA256SUMS | shasum -a 256 -c - &&
  mkdir -p sky-package && tar -xzf "$ARCHIVE" -C sky-package &&
  ./sky-package/sky-rs install --prefix "$HOME/.sky-native-4.9" &&
  "$SKY" verify
```

### Windows x64, PowerShell

```powershell
$archive = 'sky-native-0.1.0-beta.4.9-windows-x86_64.tar.gz'
$sum = (Get-FileHash -Algorithm SHA256 $archive).Hash.ToLowerInvariant()
if ((Get-Content .\SHA256SUMS) -cnotcontains "$sum  $archive") { throw 'SHA-256 архива не совпал' }
New-Item -ItemType Directory -Force .\sky-package -ErrorAction Stop | Out-Null
tar -xzf $archive -C .\sky-package
if ($LASTEXITCODE -ne 0) { throw 'Не удалось распаковать архив' }
$prefix = Join-Path $env:USERPROFILE '.sky-native-4.9'
$sky = Join-Path $prefix 'bin\sky-rs.exe'
.\sky-package\sky-rs.exe install --prefix $prefix
if ($LASTEXITCODE -eq 0) { & $sky verify }
```

### Linux x64

```sh
ARCHIVE=sky-native-0.1.0-beta.4.9-linux-x86_64.tar.gz
SKY="$HOME/.sky-native-4.9/bin/sky-rs"
awk -v f="$ARCHIVE" '$2 == f {print}' SHA256SUMS | sha256sum -c - &&
  mkdir -p sky-package && tar -xzf "$ARCHIVE" -C sky-package &&
  ./sky-package/sky-rs install --prefix "$HOME/.sky-native-4.9" &&
  "$SKY" verify
```

Продолжайте после `"ok": true` от `verify`. Если вы обновляетесь с другой беты, используйте отдельную папку установки. Когда в профиле уже зарегистрирована старая версия Sky, порядок переключения описан ниже.

## 2. Войти в ChatGPT и проверить готовность

`setup --chatgpt` откроет вход в браузере, если у этой установки ещё нет сессии. Подтвердите вход в своём аккаунте и вернитесь в терминал. Sky выбирает для воркера Luna, если она доступна аккаунту, затем пробует Terra. Выбранная модель указана в поле `model`. Подключение через API или свой шлюз описано в справочнике. [Настройка провайдера](sky-rs-port.md#configure-a-check-engine-and-model)

**macOS.** Проверки выполняет встроенная песочница macOS.

```sh
"$SKY" setup --native-sandbox --chatgpt && "$SKY" doctor
```

**Windows и Linux.** Запустите Docker с локальным Linux-движком. Команда `docker info` должна показать сведения о сервере. Если движка ещё нет, у Sky есть отдельная команда `prepare-engine --install-engine`. На Windows она может запросить установку WSL 2 и перезагрузку. На Debian и Ubuntu установка Docker может запросить `sudo`. После установки дождитесь готовности движка. Для существующего Podman укажите его локальный сокет по инструкции. [Параметры движка](sky-rs-port.md#configure-a-check-engine-and-model)

Пример ниже загружает закреплённый Linux-образ Python 3.13 для x64. Он подходит для проверок на стандартной библиотеке Python. Если проекту нужны Node, Rust, сторонние библиотеки или другие инструменты, при первом `setup` укажите образ проекта с этими зависимостями. Уже загруженный образ можно передать как `sha256:…` без `--pull-image`.

На Windows в PowerShell выполните

```powershell
$image = 'docker.io/library/python@sha256:e123d49d13f666b842ae2b925bf30703910481c67c89edc0a6b42e09d2b2168d'
docker image inspect $image *> $null
if ($LASTEXITCODE -ne 0) {
    docker pull $image
    if ($LASTEXITCODE -ne 0) { throw 'Сначала загрузите образ из сеанса Windows с доступом к Docker Desktop' }
}
& $sky setup --engine docker --image $image --chatgpt
if ($LASTEXITCODE -eq 0) { & $sky doctor }
```

При удалённом запуске Windows команда `docker pull` может вернуть `A specified logon session does not exist`. Откройте PowerShell в сеансе пользователя Docker Desktop, выполните `docker pull` для того же образа и повторите блок. Для уже загруженного образа Sky использует локальную копию.

На Linux выполните

```sh
IMAGE='docker.io/library/python@sha256:e123d49d13f666b842ae2b925bf30703910481c67c89edc0a6b42e09d2b2168d'
"$SKY" setup --engine docker --image "$IMAGE" --pull-image --chatgpt && "$SKY" doctor
```

При входе через ChatGPT успешный `doctor` возвращает `"ok": true` и `"model_route": "catalog_verified"`. Он проверяет доступность модели в каталоге, свободное место и работу изоляции. Для этой проверки не расходуются токены генерации.

## 3. Подключить MCP и открыть свой проект

Для Codex выполните одну команду в терминале вашей системы.

| macOS или Linux | Windows PowerShell |
| --- | --- |
| `"$SKY" agent-config --codex` | `& $sky agent-config --codex` |

Откройте новую сессию Codex в папке проекта. В списке MCP-инструментов должен появиться `sky_delegate`.

Для стороннего клиента выполните `sky-rs agent-config --client pi`, подставив нужное имя из таблицы. Команда печатает фрагмент конфигурации. Добавьте запись `sky` к существующим настройкам и откройте сессию. Для одного проекта передайте тот же флаг в `agent-init` вместе с областью записи и командой проверки. Такой сервер привязан к хешу политики и предоставляет `sky_run`.

| Клиент | Имя для `--client` | Куда добавить результат |
| --- | --- | --- |
| Pi | `pi` | `~/.pi/agent/mcp.json` |
| Oh My Pi | `omp` | `~/.omp/agent/mcp.json` |
| Hermes, включая профиль Codex | `hermes` | секция `mcp_servers` в `config.yaml` профиля |
| DeepSeek Harness | `dsh` | отдельный файл патча для `dsh --patch <файл>` |
| OpenCode | `opencode` | секция `mcp` в `opencode.json` |
| Command Code | `command-code` | `.mcp.json` проекта |

Запускайте клиент в окружении, где доступны переменные, указанные в регистрации. Sky сохраняет порядок и описания инструментов в рамках соединения. Для проверки кэша используйте одну сессию, модель и маршрут. На втором и следующих запросах разделите сумму прочитанных из кэша токенов на сумму входных токенов тех же запросов. Если провайдер пропустил счётчик, отметьте этот ход отдельно. Клиент и провайдер определяют фактический cache hit.


При обновлении можно получить `Existing Sky registration differs; merge manually`. Выполните `agent-config` из новой установки. Обновите только таблицу `[mcp_servers.sky]` в профиле Codex по полю `codex_toml` из ответа, затем повторите `agent-config --codex`. Проверьте путь к новому бинарнику в `command` и папку после `--base`. Новая сессия загрузит обновлённую запись.

Сформулируйте свою первую задачу, например так, подставив реальные пути и проверку проекта.

> Используй Sky в текущем проекте. Исправь обработку пустого фильтра в `search.py`. Можно менять только `search.py`. Передай `test_search.py` как файл проверки. Запусти `python3 -B -m unittest test_search`. Покажи результат и предложенные изменения перед переносом в проект.

На Windows просмотрите и перенесите изменения из проверенного кандидата вручную. У 4.8.9 есть известное ограничение Windows для длинных имён файлов и проектов с большим числом вложенных каталогов. [Платформы и ограничения](PLATFORMS.md)

## Как получить результат и избежать повторного запуска

При обычном подключении через `agent-config` агент передаёт в `sky_delegate` абсолютный путь к открытой папке и точный список файлов. Переносить проект в папку Sky или выполнять `agent-init` для каждого репозитория не требуется. Включите исходники, импорты проекта и файлы проверок, от которых зависит выбранная команда. В большой кодовой базе это позволяет взять для задачи несколько файлов. [Поля запроса и лимиты](sky-rs-port.md#delegate-a-task-through-mcp)

Сохраните `request_id`. Если клиент потерял связь после запуска воркера, откройте новую сессию с той же установкой и попросите вызвать `sky_result` с прежними `project` и `request_id`. Состояние покажет `sky_status`. Для намеренной остановки используйте `sky_cancel`.

После `SUCCEEDED` путь к проверенным файлам находится в поле `candidate` прямого ответа `sky_delegate`. В полном ответе `sky_result` тот же путь находится в `final.result.candidate`, а результаты проверок — в `final.result.checks`. Сравните файлы с рабочей копией перед переносом.

Если установка остановилась, для отчёта достаточно версии Sky, ОС, команды, кода выхода и текста ошибки. Из вывода удалите ключи, данные входа и приватные пути. Если ошибка возникла во время задачи, сохраните квитанцию воркера. [Как разобрать ошибку и расход токенов](RUN-DIAGNOSTICS.ru.md) · [Сообщить об ошибке](https://github.com/teo-nex/Sky/issues/new?template=beta-bug.md)
