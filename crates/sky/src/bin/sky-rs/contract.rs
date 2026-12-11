// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

//! Draft/operator construction, sealing, and the model request.
//!
//! Checks are sealed as the operator's raw argv. Any sandbox translation is
//! the execution engine's job, never the contract's.

use std::{collections::BTreeMap, path::Path};

pub use sky::admission::{Documents, TaskSpec, VERIFY_CANDIDATE, inline_goal};
use sky::json::JsonValue;

use super::selection::Selection;
use super::util::{n, obj, s, strings};

#[cfg(test)]
pub fn build(
    files: &[String],
    writable: &[String],
    commands: &[Vec<String>],
    timeout: u64,
    requirement: &str,
    requirement_source: &str,
    goal: &str,
) -> Result<Documents, String> {
    TaskSpec {
        files,
        writable,
        commands,
        timeout,
        requirement,
        requirement_source,
        goal,
        context_bytes: sky::sealed::DEFAULT_CONTEXT_BUDGET,
    }
    .build()
}

pub fn seal(
    public_project: &Path,
    docs: &Documents,
    expected_baselines: &BTreeMap<String, String>,
) -> Result<String, String> {
    let value = sky::envelope::seal(public_project, &docs.draft, &docs.policy)?;
    // Sealing already hashes the copied bytes. Compare that result with the
    // selected inputs before starting a worker.
    let baselines = value
        .get("baseline")
        .ok_or("Sealed contract has no baseline")?;
    for (name, expected) in expected_baselines {
        if baselines.get(name).and_then(JsonValue::as_str) != Some(expected.as_str()) {
            return Err(format!("Source file changed during snapshot: {name}"));
        }
    }
    Ok(sky::json::stringify(&value))
}

pub fn request_with_context(task_text: &str, max_context_bytes: u64) -> JsonValue {
    let budget = sky::admission::budgets(max_context_bytes);
    obj(vec![
        (
            "messages",
            JsonValue::Array(vec![obj(vec![
                ("role", s("user")),
                ("content", s(task_text)),
            ])]),
        ),
        (
            "limits",
            obj(vec![
                ("max_turns", n(budget.model_calls)),
                ("max_tool_calls", n(budget.tool_calls)),
                ("max_context_bytes", n(max_context_bytes)),
            ]),
        ),
        ("timeout_ms", n(budget.seconds * 1000)),
        ("cancelled", JsonValue::Bool(false)),
    ])
}

pub fn task_file_text<'a>(
    name: &str,
    selection: &'a Selection,
    writable: &[String],
) -> Result<&'a str, String> {
    if !selection.files.contains_key(name) || writable.iter().any(|w| w == name) {
        return Err("--task-file must name a selected read-only project file".into());
    }
    let snapshot = &selection.files[name];
    if snapshot.bytes.is_empty() || snapshot.bytes.len() > 16_000 || snapshot.bytes.contains(&0) {
        return Err("--task-file must contain 1-16000 bytes of UTF-8 task text".into());
    }
    let text = std::str::from_utf8(&snapshot.bytes)
        .map_err(|_| "--task-file must contain 1-16000 bytes of UTF-8 task text")?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if text.trim().is_empty() {
        return Err("--task-file must contain 1-16000 bytes of UTF-8 task text".into());
    }
    Ok(text)
}

pub fn task_input_document(name: &str, sha: &str) -> JsonValue {
    obj(vec![("path", s(name)), ("sha256", s(sha))])
}

pub fn selection_document(
    source: &Path,
    baselines: &[(String, String)],
    snapshot_scope: &str,
    commands: &[Vec<String>],
    engine: super::engine::Engine,
) -> JsonValue {
    let selected = obj(baselines
        .iter()
        .map(|(name, sha)| (name.as_str(), s(sha.clone())))
        .collect());
    let checks = JsonValue::Array(commands.iter().map(|argv| strings(argv)).collect());
    use super::engine::Engine;
    let dependencies = match engine {
        Engine::Host => "local host toolchain",
        Engine::NativeMacos => "local macOS toolchain",
        Engine::Docker | Engine::Podman => "operator-pinned image; offline at runtime",
    };
    obj(vec![
        ("source", s(source.display().to_string())),
        ("selected_files", selected),
        ("snapshot_scope", s(snapshot_scope)),
        ("checks", checks),
        ("execution_engine", s(engine.name())),
        ("dependency_source", s(dependencies)),
        (
            "build_workspace",
            s("private scratch or disposable workspace copy"),
        ),
        ("preload_sources", JsonValue::Bool(false)),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sealing_requires_the_selected_snapshot_digest() {
        let root = std::env::temp_dir().canonicalize().unwrap().join(format!(
            "sky-seal-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ));
        std::fs::create_dir(&root).unwrap();
        let name = "answer.md";
        std::fs::write(root.join(name), b"original").unwrap();
        let docs = build(
            &[name.into()],
            &[name.into()],
            &[vec![
                "sky-file-check".into(),
                "markdown".into(),
                name.into(),
            ]],
            20,
            "write OK",
            "user",
            "write OK",
        )
        .unwrap();
        let baseline = BTreeMap::from([(name.into(), sky::sha256::hex(b"original"))]);
        assert!(seal(&root, &docs, &baseline).is_ok());
        std::fs::write(root.join(name), b"modified").unwrap();
        assert_eq!(
            seal(&root, &docs, &baseline).unwrap_err(),
            "Source file changed during snapshot: answer.md",
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn checks_are_sealed_as_raw_argv() {
        let command = vec![
            "python3".to_string(),
            "-I".to_string(),
            "-B".to_string(),
            "-c".to_string(),
            "print('raw')".to_string(),
        ];
        let docs = build(
            &["answer.md".into()],
            &["answer.md".into()],
            std::slice::from_ref(&command),
            30,
            "write OK",
            "user",
            "write OK",
        )
        .unwrap();
        assert_eq!(docs.policy.checks[0].argv, command);
        assert!(
            !docs.policy.checks[0]
                .argv
                .iter()
                .any(|a| a.contains("check_runner"))
        );
    }

    #[test]
    fn multiple_checks_get_stable_ids() {
        let docs = build(
            &["a.txt".into()],
            &["a.txt".into()],
            &[
                vec!["python3".into(), "-c".into(), "print(1)".into()],
                vec!["python3".into(), "-c".into(), "print(2)".into()],
            ],
            20,
            "r",
            "user",
            "g",
        )
        .unwrap();
        assert_eq!(docs.draft.checks, ["check1", "check2"]);
        assert_eq!(docs.draft.commands, ["run_check1", "run_check2"]);
    }
}
