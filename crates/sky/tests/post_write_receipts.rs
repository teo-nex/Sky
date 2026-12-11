// This legacy session mutates source directly. Windows checks post-write tools
// against an installed private workspace in windows_native_contract.rs.
#![cfg(all(feature = "study-post-write-receipt", unix))]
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
    source: PathBuf,
    session: Session,
    next: u64,
}
impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().canonicalize().unwrap().join(format!(
            "sky-post-write-receipt-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        let source = root.join("source");
        fs::create_dir(&source).unwrap();
        fs::write(source.join("a.txt"), "OLD\n").unwrap();
        fs::write(source.join("protected.txt"), "KEEP\n").unwrap();
        let draft = sealed::parse_draft(
            r#"{
          "schema_version":2,"task_id":"post-write-receipt","goal":"Update selected text.",
          "inputs":["a.txt","protected.txt"],"scope":{"write":["a.txt","new.txt"]},
          "checks":["qa"],"commands":["build"],"context":{"summary":"Offline regression."},
          "requirements":[{"source":"user","text":"Update selected text.","checks":["qa"]}],
          "budgets":{"model_calls":20,"tool_calls":64,"seconds":120,"context_chars":128000}
        }"#,
        )
        .unwrap();
        let policy = sealed::parse_policy(
            r#"{
          "read":["a.txt","new.txt","protected.txt"],"write":["a.txt","new.txt"],
          "checks":[{"id":"qa","argv":["python3","-B","-c","pass"],"cwd":".","timeout":10}],
          "commands":[{"id":"build","argv":["python3","-B","-c","pass"],"cwd":".","timeout":10}],
          "budgets":{"model_calls":20,"tool_calls":64,"seconds":120,"context_chars":128000}
        }"#,
        )
        .unwrap();
        let contract = envelope::seal(&source, &draft, &policy).unwrap();
        let session = Session::open(
            &source,
            &json::stringify(&contract),
            &policy,
            &root.join("private"),
        )
        .unwrap();
        Self {
            source,
            session,
            next: 0,
        }
    }
    fn call(&mut self, tool: &str, fields: &[(&str, &str)]) -> J {
        self.next += 1;
        let args = J::Object(
            fields
                .iter()
                .map(|(k, v)| (k.to_string(), J::String(v.to_string())))
                .collect(),
        );
        let req = J::Object(vec![
            ("id".into(), J::String(format!("r-{}", self.next))),
            ("tool".into(), J::String(tool.into())),
            ("arguments".into(), args),
        ]);
        self.session.dispatch(&json::stringify(&req))
    }
    fn read(&mut self, path: &str) -> J {
        self.call("code_read", &[("path", path)])
    }
    fn write(&mut self, path: &str, text: &str) -> J {
        self.call("code_write", &[("path", path), ("content", text)])
    }
    fn replace(&mut self, path: &str, old: &str, new: &str) -> J {
        self.call(
            "code_change",
            &[
                ("action", "replace"),
                ("path", path),
                ("old", old),
                ("new", new),
            ],
        )
    }
}
fn ok(v: &J) -> bool {
    v.get("ok").and_then(J::as_bool) == Some(true)
}
fn code(v: &J) -> Option<&str> {
    v.get("code").and_then(J::as_str)
}

#[test]
fn own_verified_whole_write_allows_next_write_without_reread() {
    let mut f = Fixture::new();
    assert!(ok(&f.read("a.txt")));
    let first = f.write("a.txt", "FIRST\n");
    assert!(ok(&first));
    assert_eq!(first.get("write_verified"), Some(&J::Bool(true)));
    assert!(ok(&f.write("a.txt", "SECOND\n")));
    assert_eq!(
        fs::read_to_string(f.source.join("a.txt")).unwrap(),
        "SECOND\n"
    );
}
#[test]
fn own_replacement_can_be_followed_by_replacement_and_whole_write() {
    let mut f = Fixture::new();
    assert!(ok(&f.read("a.txt")));
    assert!(ok(&f.replace("a.txt", "OLD", "FIRST")));
    assert!(ok(&f.replace("a.txt", "FIRST", "SECOND")));
    assert!(ok(&f.write("a.txt", "FINAL\n")));
}
#[test]
fn created_file_receipt_covers_exact_unicode_bytes() {
    let mut f = Fixture::new();
    let text = "literal \\n, Unicode Ж🚀\n";
    assert!(ok(&f.write("new.txt", text)));
    assert!(ok(&f.replace("new.txt", "Ж🚀", "完了")));
    assert_eq!(
        fs::read_to_string(f.source.join("new.txt")).unwrap(),
        text.replace("Ж🚀", "完了")
    );
}
#[test]
fn external_change_after_own_write_invalidates_receipt() {
    let mut f = Fixture::new();
    assert!(ok(&f.read("a.txt")));
    assert!(ok(&f.write("a.txt", "MINE\n")));
    fs::write(f.source.join("a.txt"), "EXTERNAL\n").unwrap();
    assert_eq!(code(&f.write("a.txt", "BAD\n")), Some("STALE_READ"));
    assert_eq!(
        fs::read_to_string(f.source.join("a.txt")).unwrap(),
        "EXTERNAL\n"
    );
    assert!(ok(&f.read("a.txt")));
    assert!(ok(&f.write("a.txt", "MERGED\n")));
}
#[test]
fn first_existing_write_and_failed_write_do_not_gain_freshness() {
    let mut f = Fixture::new();
    assert_eq!(code(&f.write("a.txt", "BAD")), Some("STALE_READ"));
    assert_eq!(code(&f.replace("a.txt", "OLD", "BAD")), Some("STALE_READ"));
    assert_eq!(fs::read_to_string(f.source.join("a.txt")).unwrap(), "OLD\n");
}
#[test]
fn failed_replacement_does_not_invent_a_new_revision_or_destroy_prior_receipt() {
    let mut f = Fixture::new();
    assert!(ok(&f.read("a.txt")));
    let write = f.write("a.txt", "MINE\n");
    assert!(ok(&write));
    assert_eq!(
        code(&f.replace("a.txt", "ABSENT", "BAD")),
        Some("PATCH_NOT_UNIQUE")
    );
    assert_eq!(
        fs::read_to_string(f.source.join("a.txt")).unwrap(),
        "MINE\n"
    );
    assert!(ok(&f.replace("a.txt", "MINE", "GOOD")));
}
#[test]
fn receipt_never_extends_scope_or_survives_terminal_session() {
    let mut f = Fixture::new();
    assert!(ok(&f.read("a.txt")));
    assert!(ok(&f.write("a.txt", "MINE\n")));
    assert_eq!(code(&f.write("protected.txt", "BAD")), Some("DENIED"));
    assert_eq!(
        fs::read_to_string(f.source.join("protected.txt")).unwrap(),
        "KEEP\n"
    );
    assert!(ok(&f.call("code_task", &[("action", "finish")])));
    assert_eq!(code(&f.write("a.txt", "BAD")), Some("SESSION_TERMINAL"));
}
