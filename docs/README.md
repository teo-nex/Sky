# Sky documentation · Beta 4.9.2

[Sky](../README.md) · [Downloads](https://github.com/teo-nex/Sky/releases/tag/v0.1.0-beta.4.9.2) · [Supported platforms](PLATFORMS.md) · [Report a problem](https://github.com/teo-nex/Sky/issues/new?template=beta-bug.md)

## Start here

| I want to… | Guide |
| --- | --- |
| Install a native package | [Verify the archive and install](sky-rs-port.md#build-and-install) → [choose a check engine and model](sky-rs-port.md#configure-a-check-engine-and-model) |
| Try Sky without opening my own repository | [One file, three tests and a proposed change](FIRST-TASK.md) |
| Connect an MCP client | [Register a session, delegate and retrieve the result](sky-rs-port.md#delegate-a-task-through-mcp) |
| Limit which files a worker can change | [Task arguments](sky-rs-port.md#delegate-a-task-through-mcp) and [fixed project policies](sky-rs-port.md#other-native-commands) |
| Troubleshoot a run | [Check image tools](sky-rs-port.md#verifying-that-a-check-image-has-the-tools-a-project-needs) · [Output limits](sky-rs-port.md#output-budget-and-output_limit) · [Recover a result](FIRST-TASK.md#if-the-connection-drops) |

## На русском

| Задача | С чего начать |
| --- | --- |
| Установить или обновить Sky | [Установка и первый запуск](QUICKSTART.ru.md) · [Переход с предыдущей версии](QUICKSTART.ru.md#обновление) |
| Подключить агента | [Codex и другие клиенты](CLIENTS.ru.md) · [Мост WebSocket](CLIENTS.ru.md#мост-websocket) |
| Узнать, чем закончилась задача | [Восстановление после разрыва связи](QUICKSTART.ru.md#как-получить-результат-и-избежать-повторного-запуска) · [Журналы, ошибки и расход токенов](RUN-DIAGNOSTICS.ru.md) |
| Понять устройство Sky | [Путь задания](ARCHITECTURE.ru.md#путь-одного-задания) · [Границы ответственности](ARCHITECTURE.ru.md#границы-ответственности) |
| Собрать и проверить Sky | [Разработка](DEVELOPMENT.ru.md) · [Сборки на трёх ОС](ci.md) |

## Choose how to run a task

| Entry point | Who chooses the scope | How you get the result |
| --- | --- | --- |
| `sky_delegate` via `agent-config` | The parent supplies the project, paths and checks per request | Inspect `candidate` and `checks`. Save `request_id` for recovery. |
| `sky_run` via `agent-init` | The operator pins a project policy in advance | Read the tool reply or retrieve the saved result using the fixed policy. |
| `sky-rs run` | The caller passes the task and file arguments. Add `--scoped` to snapshot just the declared files. | Review the candidate. On macOS and Linux, `--apply` opts into changing the source during that run. |

A **candidate** is the proposed set of files. A **receipt** records what happened, including checks and available usage. The **request ID** belongs to the MCP request. The **run ID** identifies the worker execution and its local logs. A request can be rejected before any worker starts.

## Releases and research

- [Platform qualification](PLATFORMS.md) records the package tests for each OS. [CI](ci.md) describes how the builds are produced.
- [Benchmark history](BENCHMARKS.md) keeps measurements tied to their versions. [Research methods](RESEARCH.md) explains the datasets and their limits.
- [Research edition in English](research/REPORT.en.md) · [Исследование на русском](research/REPORT.ru.md) · [Historical native build](RESEARCH-NATIVE-v351.ru.md) · [Source snapshot](RESEARCH-BUILD-v348.ru.md)
- [Local site prototype](../site/) · [Design assets](DESIGN.md). From the repository root, run `python3 -m http.server 8080 --bind 127.0.0.1 --directory site` and open `http://127.0.0.1:8080/`.
