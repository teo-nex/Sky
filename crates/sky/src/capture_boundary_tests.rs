// Sky by NEXCORE - Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use super::*;
use crate::{envelope, json, sealed};
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct Fixture {
    parent: PathBuf,
    source: PathBuf,
    prepared: Prepared,
}

impl Fixture {
    fn new() -> Self {
        let temp = fs::canonicalize(std::env::temp_dir()).unwrap();
        let parent = temp.join(format!(
            "sky_capture_boundary_{}_{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&parent).unwrap();
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o700)).unwrap();
        let source = parent.join("source");
        fs::create_dir(&source).unwrap();
        fs::write(source.join("value.py"), "value = 0\n").unwrap();
        fs::write(source.join("readonly.txt"), "unchanged\n").unwrap();
        fs::write(
            source.join("AGENTS.md"),
            "Keep readonly inputs unchanged.\n",
        )
        .unwrap();
        let draft = sealed::parse_draft(
            r#"{
            "schema_version":2,"task_id":"capture-boundary","goal":"Change value.py.",
            "inputs":["value.py","readonly.txt"],"scope":{"write":["value.py","new.txt"]},
            "checks":["qa"],"commands":[],"context":{"summary":"Synthetic capture test."},
            "requirements":[{"source":"user","text":"Change only writable files.","checks":["qa"]}],
            "budgets":{"model_calls":4,"tool_calls":8,"seconds":120,"context_chars":8000}
        }"#,
        )
        .unwrap();
        let policy = sealed::parse_policy(r#"{
            "read":["value.py","readonly.txt"],"write":["value.py","new.txt"],
            "commands":[],"checks":[{"id":"qa","argv":["python3","-c","pass"],"cwd":".","timeout":40}],
            "budgets":{"model_calls":4,"tool_calls":8,"seconds":120,"context_chars":8000}
        }"#).unwrap();
        let contract = envelope::seal(&source, &draft, &policy).unwrap();
        let prepared = Prepared::open(
            &source,
            &json::stringify(&contract),
            &policy,
            &parent.join("prepared"),
        )
        .unwrap();
        Self {
            parent,
            source,
            prepared,
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.parent);
    }
}

#[test]
fn capture_boundary_preserves_full_success_and_output_semantics() {
    let f = Fixture::new();
    let before = capture(&f.prepared).unwrap();
    assert!(before.changes.is_empty());
    fs::write(f.prepared.workspace().join("value.py"), "value = 7\n").unwrap();
    fs::write(f.prepared.workspace().join("new.txt"), "new\n").unwrap();
    fs::set_permissions(
        f.prepared.workspace().join("new.txt"),
        fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    let after = capture(&f.prepared).unwrap();
    assert_eq!(after, capture(&f.prepared).unwrap());
    assert_ne!(before.revision, after.revision);
    assert_eq!(
        after
            .changes
            .iter()
            .map(|change| change.path.as_str())
            .collect::<Vec<_>>(),
        vec!["new.txt", "value.py"]
    );
    assert_eq!(fs::read(f.source.join("value.py")).unwrap(), b"value = 0\n");
    assert!(!f.source.join("new.txt").exists());
}

#[test]
fn capture_boundary_rejects_live_file_tree_authority_and_root_drift() {
    for fault in [
        "readonly-bytes",
        "readonly-missing",
        "writable-mode",
        "symlink",
        "source",
        "extra-file",
        "rule",
        "root-rename",
    ] {
        let f = Fixture::new();
        capture(&f.prepared).unwrap();
        match fault {
            "readonly-bytes" => {
                fs::write(f.prepared.workspace().join("readonly.txt"), "BAD\n").unwrap()
            }
            "readonly-missing" => {
                fs::remove_file(f.prepared.workspace().join("readonly.txt")).unwrap()
            }
            "writable-mode" => fs::set_permissions(
                f.prepared.workspace().join("value.py"),
                fs::Permissions::from_mode(0o755),
            )
            .unwrap(),
            "symlink" => {
                let path = f.prepared.workspace().join("value.py");
                fs::remove_file(&path).unwrap();
                symlink(f.source.join("value.py"), path).unwrap();
            }
            "source" => fs::write(f.source.join("value.py"), "EXTERNAL\n").unwrap(),
            "extra-file" => {
                fs::write(f.prepared.workspace().join("extra.txt"), "unexpected\n").unwrap()
            }
            "rule" => fs::write(f.prepared.workspace().join("AGENTS.md"), "BAD\n").unwrap(),
            "root-rename" => {
                fs::rename(&f.source, f.parent.join("moved-source")).unwrap();
                fs::create_dir(&f.source).unwrap();
            }
            _ => unreachable!(),
        }
        assert!(capture(&f.prepared).is_err(), "{fault}");
        if fault != "root-rename" {
            assert_eq!(
                fs::read(f.source.join("value.py")).unwrap(),
                if fault == "source" {
                    b"EXTERNAL\n".as_slice()
                } else {
                    b"value = 0\n".as_slice()
                },
                "{fault}"
            );
        }
    }
}
