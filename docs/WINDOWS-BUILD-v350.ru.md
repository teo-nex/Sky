# Windows x86_64: техническая сборка v350

Основа — исследуемый снимок `c4cbb58db03fa20c83d2fb923451ab41df5db4ea`.
Исходный снимок и действующие исследования не изменяются.

Это первый нативный Windows executable, **не рабочий Windows агент**.
В исходной версии rooted filesystem, атомарные файловые операции, sandbox,
native delivery и computer host реализованы для macOS. Windows реализации
этих механизмов пока нет. Наличие `.exe` не означает готовность перенести
исследование или выполнять защищённые задания на Windows.

Исправлены платформенные границы компиляции. macOS реализации сохранены.
На остальных платформах отсутствующие native механизмы возвращают ошибку;
команды агента не заменяются обычным shell и не получают файловую власть.
`sky capabilities` показывает OS, архитектуру и `native_agent_execution=false`.
`--help` и `--version` работают нативно. Сохранены JSON, SHA256, контракты и
остальное переносимое ядро. Ключи и модельные запросы для проверки не нужны.

Сборка установленным Rust/MSVC, без установки пакетов:

```powershell
cargo build --manifest-path crates/sky/Cargo.toml --release --locked --offline --target x86_64-pc-windows-msvc --features study-batch-complete,study-denied-read-recovery,study-fused-verify,study-input-prefill,study-input-prefill-many,study-input-prefill-wide,study-prefill-references,study-source-prefill-core,study-stream-budget
cargo test --manifest-path crates/sky/Cargo.toml --release --locked --offline --target x86_64-pc-windows-msvc --test windows_core --features study-batch-complete,study-denied-read-recovery,study-fused-verify,study-input-prefill,study-input-prefill-many,study-input-prefill-wide,study-prefill-references,study-source-prefill-core,study-stream-budget
```

`windows_core` — отдельные проверки переносимого ядра и отказа неподдержанных
операций. Это не полный macOS suite и не live приемка Windows агента.
Для рабочего Windows агента нужны отдельные реализации защищённого filesystem
и executor, затем их проверки изоляции и фактического исполнения.
