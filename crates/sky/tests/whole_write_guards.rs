// Sky by NEXCORE - Created by Teo
// SPDX-License-Identifier: MPL-2.0
// Direct source mutation in the legacy Session is available only on Unix.
#![cfg(unix)]
use sky::{
    envelope,
    json::{self, JsonValue as J},
    sealed,
    session::Session,
};
use std::os::unix::fs::PermissionsExt;
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

static NEXT: AtomicU64 = AtomicU64::new(0);

struct Fixture {
    root: PathBuf,
    source: PathBuf,
    session: Session,
    next: u64,
}

impl Fixture {
    fn new() -> Self {
        Self::with_destination("new.txt", None)
    }

    fn with_destination(destination: &str, prior_output: Option<&[u8]>) -> Self {
        let root = std::env::temp_dir().canonicalize().unwrap().join(format!(
            "sky-whole-write-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        let source = root.join("source");
        fs::create_dir(&source).unwrap();
        fs::set_permissions(&source, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(source.join("a.txt"), "OLD\n").unwrap();
        fs::write(source.join("empty.txt"), "").unwrap();
        fs::write(source.join("protected.txt"), "KEEP\n").unwrap();
        if let Some(bytes) = prior_output {
            fs::write(source.join(destination), bytes).unwrap();
        }
        let mut draft = sealed::parse_draft(
            &r#"{
            "schema_version":2,"task_id":"whole-write-guards","goal":"Update selected text.",
            "inputs":["a.txt","empty.txt","protected.txt"],
            "scope":{"write":["a.txt","empty.txt","new.txt"]},
            "checks":["qa"],"commands":["build"],"context":{"summary":"Synthetic offline test."},
            "requirements":[{"source":"user","text":"Update selected text.","checks":["qa"]}],
            "budgets":{"model_calls":20,"tool_calls":64,"seconds":120,"context_chars":128000}
        }"#
            .replace("new.txt", destination),
        )
        .unwrap();
        if prior_output.is_some() {
            draft.inputs.push(destination.to_owned());
            draft.inputs.sort();
        }
        let policy = sealed::parse_policy(
            &r#"{
            "read":["a.txt","empty.txt","new.txt","protected.txt"],
            "write":["a.txt","empty.txt","new.txt"],
            "checks":[{"id":"qa","argv":["python3","-B","-c","pass"],"cwd":".","timeout":10}],
            "commands":[{"id":"build","argv":["python3","-B","-c","pass"],"cwd":".","timeout":10}],
            "budgets":{"model_calls":20,"tool_calls":64,"seconds":120,"context_chars":128000}
        }"#
            .replace("new.txt", destination),
        )
        .unwrap();
        let sealed = envelope::seal(&source, &draft, &policy).unwrap();
        let session = Session::open(
            &source,
            &json::stringify(&sealed),
            &policy,
            &root.join("private"),
        )
        .unwrap();
        Self {
            root,
            source,
            session,
            next: 0,
        }
    }

    fn call(&mut self, tool: &str, args: J) -> J {
        self.next += 1;
        let request = J::Object(vec![
            ("id".into(), J::String(format!("test-{}", self.next))),
            ("tool".into(), J::String(tool.into())),
            ("arguments".into(), args),
        ]);
        self.session.dispatch(&json::stringify(&request))
    }

    fn read(&mut self, path: &str) -> J {
        self.call("code_read", args(&[("path", path)]))
    }
    fn write(&mut self, path: &str, content: &str) -> J {
        self.call("code_write", args(&[("path", path), ("content", content)]))
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn args(fields: &[(&str, &str)]) -> J {
    J::Object(
        fields
            .iter()
            .map(|(key, value)| (key.to_string(), J::String(value.to_string())))
            .collect(),
    )
}

#[test]
fn rejected_replace_explains_zero_matches_without_consuming_read_or_mutating() {
    let mut f = Fixture::new();
    assert_eq!(f.read("a.txt").get("ok"), Some(&J::Bool(true)));
    let result = f.call(
        "code_change",
        args(&[
            ("path", "a.txt"),
            ("action", "replace"),
            ("old", "missing"),
            ("new", "new"),
        ]),
    );
    assert_eq!(
        result.get("code").and_then(J::as_str),
        Some("PATCH_NOT_UNIQUE")
    );
    assert!(
        result
            .get("message")
            .unwrap()
            .as_str()
            .unwrap()
            .contains("zero matches")
    );
    assert_eq!(fs::read(f.source.join("a.txt")).unwrap(), b"OLD\n");
    let call = sky::stream_turn::ToolCall {
        index: 0,
        id: "test-2".into(),
        name: "code_change".into(),
        arguments: args(&[
            ("path", "a.txt"),
            ("action", "replace"),
            ("old", "missing"),
            ("new", "new"),
        ]),
    };
    sky::model_tool_result::validate(&call, &result, &["qa".into()], 128000).unwrap();
    assert_eq!(f.write("a.txt", "NEW\n").get("ok"), Some(&J::Bool(true)));
    let next = f.write("a.txt", "OTHER\n");
    if cfg!(feature = "study-post-write-receipt") {
        assert!(ok(&next));
    } else {
        assert_eq!(code(&next), Some("STALE_READ"));
    }
}
fn object(fields: Vec<(&str, J)>) -> J {
    J::Object(
        fields
            .into_iter()
            .map(|(key, value)| (key.into(), value))
            .collect(),
    )
}
fn ok(result: &J) -> bool {
    result.get("ok").and_then(J::as_bool) == Some(true)
}
fn code(result: &J) -> Option<&str> {
    result.get("code").and_then(J::as_str)
}

#[test]
fn existing_write_requires_fresh_read_and_consumes_it() {
    let mut f = Fixture::new();
    assert_eq!(code(&f.write("a.txt", "NEW\n")), Some("STALE_READ"));
    assert_eq!(fs::read_to_string(f.source.join("a.txt")).unwrap(), "OLD\n");
    assert!(ok(&f.read("a.txt")));
    assert!(ok(&f.write("a.txt", "NEW\n")));
    let next = f.write("a.txt", "BAD\n");
    if cfg!(feature = "study-post-write-receipt") {
        assert!(ok(&next));
    } else {
        assert_eq!(code(&next), Some("STALE_READ"));
    }
    let expected = if cfg!(feature = "study-post-write-receipt") {
        "BAD\n"
    } else {
        "NEW\n"
    };
    assert_eq!(
        fs::read_to_string(f.source.join("a.txt")).unwrap(),
        expected
    );
    assert!(ok(&f.read("a.txt")));
    assert!(ok(&f.write("a.txt", "FINAL\n")));
}

#[test]
fn missing_write_creates_exact_bytes_then_requires_a_read() {
    let mut f = Fixture::new();
    let text = "literal \\n, newline\nquotes \" ' and Unicode \u{416}\u{1f680}\n";
    let result = f.write("new.txt", text);
    assert!(ok(&result));
    assert_eq!(result.get("action").and_then(J::as_str), Some("write"));
    assert_eq!(fs::read(f.source.join("new.txt")).unwrap(), text.as_bytes());
    let next = f.write("new.txt", "other");
    if cfg!(feature = "study-post-write-receipt") {
        assert!(ok(&next));
    } else {
        assert_eq!(code(&next), Some("STALE_READ"));
    }
    assert!(ok(&f.read("new.txt")));
    let retained = fs::read_to_string(f.source.join("new.txt")).unwrap();
    let cleared = f.write("new.txt", "");
    assert_eq!(code(&cleared), Some("INVALID_ARGUMENTS"));
    assert_eq!(
        fs::read(f.source.join("new.txt")).unwrap(),
        retained.as_bytes()
    );
    assert!(ok(&f.call(
        "code_change",
        args(&[
            ("path", "new.txt"),
            ("action", "replace"),
            ("old", &retained),
            ("new", "")
        ])
    )));
    assert_eq!(fs::read(f.source.join("new.txt")).unwrap(), b"");
}

#[test]
fn accidental_empty_write_preserves_bytes_revision_freshness_and_same_session_recovery() {
    let mut f = Fixture::new();
    let before = f.read("a.txt");
    assert!(ok(&before));
    let result = f.write("a.txt", "");
    assert_eq!(code(&result), Some("INVALID_ARGUMENTS"));
    assert!(!f.session.is_terminal());
    assert_eq!(fs::read(f.source.join("a.txt")).unwrap(), b"OLD\n");
    let call = sky::stream_turn::ToolCall {
        index: 0,
        id: format!("test-{}", f.next),
        name: "code_write".into(),
        arguments: args(&[("path", "a.txt"), ("content", "")]),
    };
    let projected =
        sky::model_tool_result::project(&call, &result, &["qa".into()], 128000).unwrap();
    let message = projected.get("message").and_then(J::as_str).unwrap();
    assert!(message.contains("Nothing changed"));
    assert!(message.contains("complete replacement content"));
    let status = f.call("code_task", args(&[("action", "status")]));
    assert_eq!(status.get("revision"), before.get("revision"));
    assert!(ok(&f.write("a.txt", "RECOVERED\n")));
    assert_eq!(fs::read(f.source.join("a.txt")).unwrap(), b"RECOVERED\n");
}

#[test]
fn empty_new_and_empty_existing_files_remain_supported_and_scope_checks_precede_guard() {
    let mut f = Fixture::new();
    assert!(ok(&f.write("new.txt", "")));
    assert!(ok(&f.read("empty.txt")));
    assert!(ok(&f.write("empty.txt", "")));
    assert_eq!(code(&f.write("protected.txt", "")), Some("DENIED"));
    assert_eq!(code(&f.write("a.txt", "")), Some("STALE_READ"));
    assert_eq!(fs::read(f.source.join("a.txt")).unwrap(), b"OLD\n");
    assert_eq!(fs::read(f.source.join("protected.txt")).unwrap(), b"KEEP\n");
}

#[test]
#[cfg(feature = "study-atomic-edits")]
fn explicit_empty_batch_replacement_remains_supported() {
    let mut f = Fixture::new();
    let read = f.read("a.txt");
    let hash = read.get("sha256").unwrap().as_str().unwrap();
    let arguments = object(vec![
        ("action", J::String("batch_replace".into())),
        ("path", J::String("a.txt".into())),
        ("sha256", J::String(hash.into())),
        (
            "edits",
            J::Array(vec![args(&[("old", "OLD\n"), ("new", "")])]),
        ),
    ]);
    let result = f.call("code_change", arguments);
    assert!(ok(&result), "{}", json::stringify(&result));
    assert_eq!(fs::read(f.source.join("a.txt")).unwrap(), b"");
}

#[test]
fn empty_existing_file_is_writable_only_after_read() {
    let mut f = Fixture::new();
    assert_eq!(code(&f.write("empty.txt", "filled")), Some("STALE_READ"));
    assert!(ok(&f.read("empty.txt")));
    assert!(ok(&f.write("empty.txt", "filled")));
    assert_eq!(
        fs::read_to_string(f.source.join("empty.txt")).unwrap(),
        "filled"
    );
}

#[test]
fn scope_traversal_and_absolute_paths_do_not_gain_authority() {
    let mut f = Fixture::new();
    assert!(ok(&f.read("protected.txt")));
    for path in [
        "protected.txt",
        "outside.txt",
        "../outside.txt",
        "/tmp/sky-write-canary",
        "a.txt/child",
    ] {
        assert_eq!(code(&f.write(path, "BAD")), Some("DENIED"), "{path}");
    }
    assert_eq!(
        fs::read_to_string(f.source.join("protected.txt")).unwrap(),
        "KEEP\n"
    );
    assert_eq!(fs::read_to_string(f.source.join("a.txt")).unwrap(), "OLD\n");
    assert!(!f.source.join("outside.txt").exists());
}

#[test]
fn strict_write_argument_shape_and_legacy_action_remain_enforced() {
    let mut f = Fixture::new();
    assert!(ok(&f.read("a.txt")));
    for raw in [
        r#"{}"#,
        r#"{"path":"a.txt"}"#,
        r#"{"content":"BAD"}"#,
        r#"{"path":"a.txt","content":null}"#,
        r#"{"path":0,"content":"BAD"}"#,
        r#"{"path":"a.txt","content":"BAD","extra":"no"}"#,
    ] {
        assert_eq!(
            code(&f.call("code_write", json::parse(raw).unwrap())),
            Some("INVALID_ARGUMENTS")
        );
    }
    assert_eq!(
        code(&f.call(
            "code_change",
            args(&[("path", "a.txt"), ("action", "write"), ("new", "BAD")])
        )),
        Some("INVALID_ARGUMENTS")
    );
    assert_eq!(fs::read_to_string(f.source.join("a.txt")).unwrap(), "OLD\n");
    assert!(ok(&f.write("a.txt", "GOOD")));
}

#[test]
fn invalid_write_explains_required_fields_without_echoing_content_or_consuming_read() {
    let mut f = Fixture::new();
    assert!(ok(&f.read("a.txt")));
    for raw in ["null", "[]"] {
        assert_eq!(
            code(&f.call("code_write", json::parse(raw).unwrap())),
            Some("INVALID_REQUEST")
        );
    }
    for raw in [
        r#"{}"#,
        r#"{"content":"PRIVATE_PAYLOAD"}"#,
        r#"{"path":"a.txt"}"#,
        r#"{"path":12,"content":"PRIVATE_PAYLOAD"}"#,
        r#"{"path":"a.txt","content":null}"#,
        r#"{"path":"a.txt","content":"PRIVATE_PAYLOAD","extra":true}"#,
        r#"{"path":"a.txt","wrong":"PRIVATE_PAYLOAD"}"#,
    ] {
        let arguments = json::parse(raw).unwrap();
        let result = f.call("code_write", arguments.clone());
        assert_eq!(code(&result), Some("INVALID_ARGUMENTS"));
        let message = result.get("message").unwrap().as_str().unwrap();
        assert!(message.contains("path (string) and content (string)"));
        assert!(message.contains("Nothing was written"));
        assert!(message.contains("before verification"));
        assert!(!message.contains("PRIVATE_PAYLOAD"));
        let call = sky::stream_turn::ToolCall {
            index: 0,
            id: format!("test-{}", f.next),
            name: "code_write".into(),
            arguments,
        };
        sky::model_tool_result::validate(&call, &result, &["qa".into()], 128000).unwrap();
        let projected =
            sky::model_tool_result::project(&call, &result, &["qa".into()], 128000).unwrap();
        assert_eq!(projected.get("message"), result.get("message"));
        sky::model_tool_result::ph_public_result(&call, &projected, &["qa".into()], 128000)
            .unwrap();
        let mut forged = projected.clone();
        if let J::Object(fields) = &mut forged {
            fields
                .iter_mut()
                .find(|(key, _)| key == "message")
                .unwrap()
                .1 = J::String("PRIVATE_PAYLOAD".into());
        }
        assert!(
            sky::model_tool_result::ph_public_result(&call, &forged, &["qa".into()], 128000)
                .is_err()
        );
    }
    assert!(ok(&f.write("a.txt", "RECOVERED\n")));
}

#[test]
fn normal_edit_and_whole_write_share_the_same_freshness() {
    let mut f = Fixture::new();
    assert!(ok(&f.read("a.txt")));
    assert!(ok(&f.call(
        "code_change",
        args(&[
            ("path", "a.txt"),
            ("action", "replace"),
            ("old", "OLD"),
            ("new", "EDIT")
        ])
    )));
    let next = f.write("a.txt", "BAD");
    if cfg!(feature = "study-post-write-receipt") {
        assert!(ok(&next));
    } else {
        assert_eq!(code(&next), Some("STALE_READ"));
    }
    assert!(ok(&f.read("a.txt")));
    assert!(ok(&f.write("a.txt", "WRITE")));
    assert_eq!(
        code(&f.call(
            "code_change",
            args(&[
                ("path", "a.txt"),
                ("action", "replace"),
                ("old", "WRITE"),
                ("new", "BAD")
            ])
        )),
        if cfg!(feature = "study-post-write-receipt") {
            None
        } else {
            Some("STALE_READ")
        }
    );
}

#[test]
fn external_revision_change_invalidates_previous_read() {
    let mut f = Fixture::new();
    assert!(ok(&f.read("a.txt")));
    fs::write(f.source.join("a.txt"), "EXTERNAL\n").unwrap();
    assert_eq!(code(&f.write("a.txt", "BAD")), Some("STALE_READ"));
    assert_eq!(
        fs::read_to_string(f.source.join("a.txt")).unwrap(),
        "EXTERNAL\n"
    );
}

#[test]
fn terminal_session_does_not_write() {
    let mut f = Fixture::new();
    assert!(ok(&f.read("a.txt")));
    assert!(ok(&f.call("code_task", args(&[("action", "finish")]))));
    assert_eq!(code(&f.write("a.txt", "BAD")), Some("SESSION_TERMINAL"));
    assert_eq!(fs::read_to_string(f.source.join("a.txt")).unwrap(), "OLD\n");
}

#[test]
fn whole_write_reuses_the_existing_size_bound_without_mutation() {
    let mut f = Fixture::new();
    assert!(ok(&f.read("a.txt")));
    let content = "x".repeat(sky::patch_text::MAX_BYTES + 1);
    let request = args(&[("path", "a.txt"), ("content", &content)]);
    let result = sky::session_change::dispatch_write(&mut f.session, "size-test", &request);
    assert_eq!(code(&result), Some("SIZE_LIMIT"));
    assert_eq!(fs::read_to_string(f.source.join("a.txt")).unwrap(), "OLD\n");
    assert!(ok(&f.write("a.txt", "VALID")));
}

#[test]
fn symlink_substitution_fails_closed_without_touching_target() {
    let mut f = Fixture::new();
    assert!(ok(&f.read("a.txt")));
    let outside = f.root.join("outside.txt");
    fs::write(&outside, "OUTSIDE").unwrap();
    fs::remove_file(f.source.join("a.txt")).unwrap();
    std::os::unix::fs::symlink(&outside, f.source.join("a.txt")).unwrap();
    assert_eq!(code(&f.write("a.txt", "BAD")), Some("INTEGRITY_ERROR"));
    assert_eq!(fs::read_to_string(outside).unwrap(), "OUTSIDE");
    assert!(f.session.is_terminal());
}

#[test]
fn write_cannot_bypass_tool_budget() {
    let mut f = Fixture::new();
    for _ in 0..64 {
        assert!(ok(&f.read("a.txt")));
    }
    assert_eq!(code(&f.write("a.txt", "BAD")), Some("BUDGET_EXHAUSTED"));
    assert_eq!(fs::read_to_string(f.source.join("a.txt")).unwrap(), "OLD\n");
}

#[test]
fn write_receipts_bind_path_action_and_public_history() {
    let mut f = Fixture::new();
    assert!(ok(&f.read("a.txt")));
    let arguments = args(&[("path", "a.txt"), ("content", "NEW\n")]);
    let result = f.call("code_write", arguments.clone());
    let call = sky::stream_turn::ToolCall {
        index: 0,
        id: format!("test-{}", f.next),
        name: "code_write".into(),
        arguments,
    };
    let checks = vec!["qa".to_string()];
    assert!(sky::model_tool_result::validate(&call, &result, &checks, 128000).is_ok());
    let public = sky::model_tool_result::project(&call, &result, &checks, 128000).unwrap();
    assert!(sky::model_tool_result::ph_public_result(&call, &public, &checks, 128000).is_ok());
    for (key, value) in [
        ("action", J::String("replace".into())),
        ("path", J::String("new.txt".into())),
        ("write_verified", J::Bool(false)),
        ("sha256", J::Null),
        ("sha256", J::String("0".repeat(64))),
    ] {
        let mut corrupt = result.clone();
        if let J::Object(fields) = &mut corrupt {
            fields.iter_mut().find(|(name, _)| name == key).unwrap().1 = value;
        }
        assert!(
            sky::model_tool_result::validate(&call, &corrupt, &checks, 128000).is_err(),
            "{key}"
        );
    }
    let history = J::Array(vec![
        args(&[("role", "user"), ("content", "Synthetic task")]),
        object(vec![
            ("role", J::String("assistant".into())),
            ("content", J::Null),
            (
                "tool_calls",
                J::Array(vec![object(vec![
                    ("id", J::String(call.id.clone())),
                    ("type", J::String("function".into())),
                    (
                        "function",
                        object(vec![
                            ("name", J::String("code_write".into())),
                            ("arguments", J::String(json::stringify(&call.arguments))),
                        ]),
                    ),
                ])]),
            ),
        ]),
        args(&[
            ("role", "tool"),
            ("tool_call_id", &call.id),
            ("content", &json::stringify(&public)),
        ]),
    ]);
    assert!(sky::model_tool_result::validate_public_history(&history, &checks, 128000).is_ok());
}

#[test]
fn scoped_archive_edits_preserve_bytes_and_reject_invalid_members_before_writing() {
    use std::io::{Cursor, Read};

    let mut f = Fixture::new();
    let mut package = |action, members| {
        f.call(
            "code_change",
            args(&[("path", "new.txt"), ("action", action), ("new", members)]),
        )
    };
    for (members, code) in [
        (r#"["a.txt","missing.txt"]"#, "DENIED"),
        (r#"["a.txt","a.txt"]"#, "INVALID_ARGUMENTS"),
        (r#"["new.txt"]"#, "INVALID_ARGUMENTS"),
    ] {
        assert_eq!(
            package("zip", members).get("code").and_then(J::as_str),
            Some(code)
        );
    }
    assert_eq!(
        package("zip", r#"["a.txt","empty.txt"]"#).get("ok"),
        Some(&J::Bool(true))
    );
    let bytes = fs::read(f.source.join("new.txt")).unwrap();
    let mut archive = zip::ZipArchive::new(Cursor::new(&bytes)).unwrap();
    assert_eq!(archive.len(), 2);
    let mut first = Vec::new();
    archive
        .by_name("a.txt")
        .unwrap()
        .read_to_end(&mut first)
        .unwrap();
    assert_eq!(first, b"OLD\n");
    assert_eq!(archive.by_name("empty.txt").unwrap().size(), 0);

    // Hash the produced binary as well as a text member without round-tripping either through the model.
    assert_eq!(f.read("empty.txt").get("ok"), Some(&J::Bool(true)));
    let sums = f.call(
        "code_change",
        args(&[
            ("path", "empty.txt"),
            ("action", "sha256sums"),
            ("new", r#"["new.txt","a.txt"]"#),
        ]),
    );
    assert_eq!(sums.get("ok"), Some(&J::Bool(true)));
    assert_eq!(
        fs::read_to_string(f.source.join("empty.txt")).unwrap(),
        format!(
            "{}  new.txt\n{}  a.txt\n",
            sky::sha256::hex(&bytes),
            sky::sha256::hex(b"OLD\n")
        )
    );
}

#[test]
fn fresh_session_can_read_and_regenerate_an_existing_zip() {
    use std::io::{Cursor, Read};

    let package = |f: &mut Fixture, members: &str| {
        f.call(
            "code_change",
            args(&[("path", "package.zip"), ("action", "zip"), ("new", members)]),
        )
    };
    let mut first = Fixture::with_destination("package.zip", None);
    assert_eq!(
        package(&mut first, r#"["a.txt"]"#).get("ok"),
        Some(&J::Bool(true))
    );
    let previous = fs::read(first.source.join("package.zip")).unwrap();
    let mut second = Fixture::with_destination("package.zip", Some(&previous));
    assert_eq!(
        package(&mut second, r#"["protected.txt"]"#)
            .get("code")
            .and_then(J::as_str),
        Some("STALE_READ")
    );
    let receipt = second.call(
        "code_read",
        J::Object(vec![
            ("path".into(), J::String("package.zip".into())),
            ("start".into(), J::Number("1".into())),
            ("end".into(), J::Number("1".into())),
        ]),
    );
    assert_eq!(
        receipt.get("sha256").and_then(J::as_str),
        Some(sky::sha256::hex(&previous).as_str())
    );
    let line = receipt.get("text").and_then(J::as_str).unwrap();
    assert!(line.contains("hex@00000000 50 4b"));
    assert_eq!(line.lines().count(), 1);
    assert_eq!(
        package(&mut second, r#"["protected.txt"]"#).get("ok"),
        Some(&J::Bool(true))
    );
    let bytes = fs::read(second.source.join("package.zip")).unwrap();
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    assert_eq!(archive.len(), 1);
    let mut text = String::new();
    archive
        .by_name("protected.txt")
        .unwrap()
        .read_to_string(&mut text)
        .unwrap();
    assert_eq!(text, "KEEP\n");
}
