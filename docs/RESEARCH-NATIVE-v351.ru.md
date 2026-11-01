# Исследуемый native source v351: windows

Ветка `research/sky-windows-native-v351` содержит exact source/support bytes квалифицированного платформенного snapshot, основанного на `c4cbb58db03fa20c83d2fb923451ab41df5db4ea`. Все 142 файлов исходного manifest сохранены без изменений; добавлены только эти два файла описания публикации. SHA source inventory, исходного qualification manifest, проверенного binary и test evidence находятся в соседнем JSON. Binary и первичные evidence в Git не включены.

Sky является Windows x86_64 MSVC executable, версияr13. Rooted filesystem, contracts и model/tools loop работают нативно на Windows. Python-проверки выполняются в Linux OCI container через fixed native Python313 helper. Это Windows-native агент с Linux executor; Windows-native isolation произвольных программ не заявляется. Original-source Apply запрещён, workspace rewrite не объявляется crash-atomic. Native evidence содержит30 пройденных tests и142 совпавших source/support файла; подробные границы в WINDOWS-NATIVE-v351.ru.md.

Сборка на соответствующей native платформе с Rust1.93.1:

```text
cargo build --manifest-path crates/sky/Cargo.toml --release --locked --offline --target x86_64-pc-windows-msvc --features study-batch-complete,study-denied-read-recovery,study-fused-verify,study-input-prefill,study-input-prefill-many,study-input-prefill-wide,study-prefill-references,study-source-prefill-core,study-stream-budget --bin sky
```

Девять feature flags совпадают с квалифицированной сборкой. Runtime policy по-прежнему выбирается отдельно; наличие feature в сборке не означает предварительную загрузку task source.

Отдельные фиксированные OCI helper/profile, Docker image, host identity и runtime pins нужны для model execution; этот source snapshot их не устанавливает и не заменяет. Унаследованный `research/v348-oci-support` является историческим helper snapshot v348, а не заявлением эквивалентности native v351 runtime. Полная модельная приёмка и сравнения Sky/mini требуют отдельных registered receipts. Эта публикация не содержит model outputs, задач, private graders, credentials или результатов исследования и не объединяет cohorts разных платформ.
