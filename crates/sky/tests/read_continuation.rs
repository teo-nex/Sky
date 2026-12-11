// SPDX-License-Identifier: MPL-2.0
//! Portable, zero-provider regressions for long-line reads and checkpoint safety.
use sky::{
    envelope,
    json::{self, JsonValue as J},
    model_tool_result, sealed,
    stream_turn::ToolCall,
    tool_text::{ReadCursor, read_page, read_view},
    worker_tools::Tools,
    workspace::Prepared,
};
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};
static NEXT: AtomicU64 = AtomicU64::new(0);

fn reconstruct(input: &str, start: Option<u64>, end: Option<u64>) -> (String, usize) {
    let mut cursor: Option<String> = None;
    let mut lines = std::collections::BTreeMap::<u64, String>::new();
    let mut pages = 0;
    loop {
        let page = read_page(
            input.as_bytes(),
            if cursor.is_none() { start } else { None },
            if cursor.is_none() { end } else { None },
            cursor.as_deref(),
        )
        .unwrap();
        assert!(page.text.chars().count() <= 12000);
        assert_eq!(page.truncated, page.next.is_some());
        if page.truncated {
            assert!(!page.text.is_empty());
        }
        for fragment in page.text.split_inclusive('\n') {
            let (n, body) = fragment.split_once(": ").unwrap();
            lines.entry(n.parse().unwrap()).or_default().push_str(body);
        }
        pages += 1;
        assert!(pages < 100);
        if let Some(next) = &page.next {
            let n = ReadCursor::parse(next).unwrap();
            if let Some(old) = &cursor {
                let old = ReadCursor::parse(old).unwrap();
                assert!((n.line, n.column) > (old.line, old.column));
            }
        }
        cursor = page.next;
        if cursor.is_none() {
            break;
        }
    }
    (lines.into_values().collect(), pages)
}
#[test]
fn full_long_lines_are_recoverable_including_unicode_and_crlf() {
    for n in [0, 1, 11995, 11996, 11997, 11998, 12000, 12158, 36001] {
        for unit in ["a", "界", "🦀", "e\u{301}"] {
            let line = unit.repeat(n);
            let input = format!("first\r\n{line}\r\n\r\nlast");
            let (actual, _) = reconstruct(&input, None, None);
            assert_eq!(actual, input);
            let (actual, _) = reconstruct(&input, Some(2), Some(2));
            assert_eq!(actual, format!("{line}\r\n"));
        }
    }
    // Cap ends exactly on a newline, before a multi-digit prefix, or mid-prefix.
    for len in 11985..12002 {
        let input = format!("{}\n{}", "a".repeat(len), "\nx".repeat(14));
        assert_eq!(reconstruct(&input, None, None).0, input);
    }
    assert_eq!(reconstruct("", None, None).0, "");
}
#[test]
fn cursor_rejects_stale_file_bad_ranges_and_invalid_encodings() {
    let input = "a".repeat(12500);
    let next = read_view(input.as_bytes(), None, None)
        .unwrap()
        .next
        .unwrap();
    assert_eq!(
        read_page(b"changed", None, None, Some(&next)).unwrap_err(),
        "STALE_READ"
    );
    assert!(read_page(input.as_bytes(), Some(1), None, Some(&next)).is_err());
    assert!(read_page(input.as_bytes(), None, Some(1), Some(&next)).is_err());
    for raw in [
        "",
        "x",
        &format!("{}:0:1:1", "a".repeat(64)),
        &format!("{}:1:01:1", "a".repeat(64)),
        &format!("{}:2:1:1", "a".repeat(64)),
        &format!("{}:1:18446744073709551616:1", "a".repeat(64)),
    ] {
        assert!(ReadCursor::parse(raw).is_err());
    }
    let hash = sky::sha256::hex(input.as_bytes());
    for raw in [format!("{hash}:1:12502:1"), format!("{hash}:1:1:2")] {
        assert!(read_page(input.as_bytes(), None, None, Some(&raw)).is_err());
    }
    assert!(read_view(&[255], None, None).is_err());
    assert!(read_view(&vec![b'a'; 4_194_305], None, None).is_err());
}
struct FixtureDirectory(PathBuf);

impl Drop for FixtureDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

// Fields are dropped in declaration order. Windows must close the worker's
// directory handles before the fixture attempts to remove its files.
struct Fixture {
    session: Tools<'static, 'static>,
    _directory: FixtureDirectory,
}
impl Fixture {
    fn new() -> Self {
        Self::with_files(&[("long.txt", &"🦀".repeat(26000))])
    }

    fn with_files(files: &[(&str, &str)]) -> Self {
        #[cfg(not(windows))]
        let base = std::env::temp_dir().canonicalize().unwrap();
        // Match the Windows workspace authority used by the installed CLI.
        // Arbitrary TEMP workspaces are deliberately denied mutation.
        #[cfg(windows)]
        let base = {
            let exe = std::env::current_exe().unwrap();
            let install = exe.parent().unwrap().parent().unwrap().to_str().unwrap();
            let install = PathBuf::from(install.strip_prefix(r"\\?\").unwrap_or(install));
            let runs = install.join("runs");
            fs::create_dir_all(&runs).unwrap();
            runs
        };
        let directory = loop {
            let path = base.join(format!(
                "sky-read-page-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&path) {
                Ok(()) => break FixtureDirectory(path),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("cannot create read fixture: {error}"),
            }
        };
        let root = &directory.0;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let source = root.join("source");
        fs::create_dir(&source).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&source, fs::Permissions::from_mode(0o700)).unwrap();
        }
        for &(name, text) in files {
            fs::write(source.join(name), text).unwrap();
        }
        let paths = J::Array(
            files
                .iter()
                .map(|(name, _)| J::String((*name).into()))
                .collect(),
        );
        let paths = json::stringify(&paths);

        let draft=sealed::parse_draft(&r#"{"schema_version":2,"task_id":"read-pages","goal":"Read long text","inputs":SELECTED_PATHS,"scope":{"write":["long.txt"]},"checks":["qa"],"commands":[],"context":{"summary":"Offline test"},"requirements":[{"source":"user","text":"Read all text","checks":["qa"]}],"budgets":{"model_calls":20,"tool_calls":64,"seconds":120,"context_chars":128000}}"#.replace("SELECTED_PATHS", &paths)).unwrap();
        let policy=sealed::parse_policy(&r#"{"read":SELECTED_PATHS,"write":["long.txt"],"checks":[{"id":"qa","argv":["python","-c","pass"],"cwd":".","timeout":10}],"commands":[],"budgets":{"model_calls":20,"tool_calls":64,"seconds":120,"context_chars":128000}}"#.replace("SELECTED_PATHS", &paths)).unwrap();
        let contract = envelope::seal(&source, &draft, &policy).unwrap();
        let prepared = Prepared::open(
            &source,
            &json::stringify(&contract),
            &policy,
            &root.join("run"),
        )
        .unwrap();
        let session = Tools::open(prepared, &root.join("private")).unwrap();
        Self {
            session,
            _directory: directory,
        }
    }
    fn read(&mut self, args: J, id: &str) -> (ToolCall, J) {
        self.call("code_read", args, id)
    }

    fn call(&mut self, name: &str, args: J, id: &str) -> (ToolCall, J) {
        let call = ToolCall {
            index: 0,
            id: id.into(),
            name: name.into(),
            arguments: args.clone(),
        };
        let req = J::Object(vec![
            ("id".into(), J::String(id.into())),
            ("tool".into(), J::String(name.into())),
            ("arguments".into(), args),
        ]);
        (
            call,
            self.session
                .dispatch(&json::stringify(&req), &AtomicBool::new(false)),
        )
    }
}
#[test]
fn releases_read_fixture_after_session_closes() {
    let fixture = Fixture::new();
    let path = fixture._directory.0.clone();
    drop(fixture);
    assert!(!path.exists());
}
#[test]
fn binary_input_is_visible_to_the_worker_without_write_access() {
    let mut fixture = Fixture::with_files(&[("long.txt", "editable"), ("sample.dat", "X\0\x01")]);
    let (call, result) = fixture.read(json::parse(r#"{"path":"sample.dat"}"#).unwrap(), "inspect");
    let public = model_tool_result::project(&call, &result, &["qa".into()], 128000).unwrap();
    model_tool_result::ph_public_result(&call, &public, &["qa".into()], 128000).unwrap();
    assert_eq!(
        public.get("text").and_then(J::as_str),
        Some("1: hex@00000000 58 00 01\n")
    );
    assert_eq!(
        public.get("sha256").and_then(J::as_str),
        Some(sky::sha256::hex(b"X\0\x01").as_str())
    );
    let edit = json::parse(r#"{"path":"sample.dat","content":"overwritten"}"#).unwrap();
    let (_, denied) = fixture.call("code_write", edit, "attempt-write");
    assert_eq!(denied.get("code").and_then(J::as_str), Some("DENIED"));
}

#[test]
fn session_dispatch_projects_full_pages_and_preserves_scope() {
    let mut f = Fixture::new();
    let mut args = json::parse(r#"{"path":"long.txt"}"#).unwrap();
    for id in ["page1", "page2", "page3"] {
        let (call, result) = f.read(args, id);
        assert_eq!(result.get("ok"), Some(&J::Bool(true)), "{result:?}");
        let projected = model_tool_result::project(&call, &result, &["qa".into()], 128000).unwrap();
        model_tool_result::ph_public_result(&call, &projected, &["qa".into()], 128000).unwrap();
        sky::model_history::validate_resume_arguments(
            "code_read",
            &json::stringify(&call.arguments),
            128000,
        )
        .unwrap();
        if let Some(next) = result.get("next") {
            args = J::Object(vec![
                ("cursor".into(), next.clone()),
                ("path".into(), J::String("long.txt".into())),
            ]);
        } else {
            assert_eq!(id, "page3");
            break;
        }
    }
    let (_, denied) = f.read(json::parse(r#"{"path":"outside.txt"}"#).unwrap(), "denied");
    assert_eq!(denied.get("code").and_then(J::as_str), Some("DENIED"));
    let (_, bad) = f.read(
        json::parse(r#"{"cursor":"bad","path":"long.txt"}"#).unwrap(),
        "bad",
    );
    assert_eq!(
        bad.get("code").and_then(J::as_str),
        Some("INVALID_ARGUMENTS")
    );
}
#[test]
fn checkpoint_rejects_cursor_line_range_combinations() {
    let cursor = format!("{}:1:12000:1", "a".repeat(64));
    for args in [
        format!(r#"{{"cursor":"{cursor}","path":"long.txt","start":1}}"#),
        r#"{"cursor":"bad","path":"long.txt"}"#.into(),
        r#"{"end":0,"path":"long.txt"}"#.into(),
    ] {
        assert!(sky::model_history::validate_resume_arguments("code_read", &args, 128000).is_err());
    }
    for args in [
        r#"{"path":"long.txt"}"#,
        r#"{"end":2,"path":"long.txt","start":1}"#,
    ] {
        sky::model_history::validate_resume_arguments("code_read", args, 128000).unwrap();
    }
}

#[test]
fn session_rejects_stale_cursor_after_a_verified_write() {
    let mut f = Fixture::new();
    let (_, first) = f.read(json::parse(r#"{"path":"long.txt"}"#).unwrap(), "first");
    let cursor = first.get("next").unwrap().clone();
    let write = f.session.dispatch(r#"{"id":"write","tool":"code_write","arguments":{"path":"long.txt","content":"changed\n"}}"#, &AtomicBool::new(false));
    assert_eq!(write.get("ok"), Some(&J::Bool(true)), "{write:?}");
    let args = J::Object(vec![
        ("cursor".into(), cursor),
        ("path".into(), J::String("long.txt".into())),
    ]);
    let (_, stale) = f.read(args, "stale");
    assert_eq!(stale.get("code").and_then(J::as_str), Some("STALE_READ"));
    let (_, fresh) = f.read(json::parse(r#"{"path":"long.txt"}"#).unwrap(), "fresh");
    assert_eq!(fresh.get("text").and_then(J::as_str), Some("1: changed\n"));
}
#[test]
fn result_validator_rejects_forged_continuations_and_preserves_legacy_receipts() {
    let mut f = Fixture::new();
    let (call, good) = f.read(json::parse(r#"{"path":"long.txt"}"#).unwrap(), "page");
    for (key, value) in [
        ("truncated", J::Bool(false)),
        ("next", J::Null),
        ("next", J::String(format!("{}:1:1:1", "a".repeat(64)))),
        (
            "next",
            J::String(format!(
                "{}:1:1:1",
                good.get("sha256").unwrap().as_str().unwrap()
            )),
        ),
    ] {
        let mut bad = good.clone();
        let J::Object(fields) = &mut bad else {
            unreachable!()
        };
        fields.iter_mut().find(|(k, _)| k == key).unwrap().1 = value;
        assert!(model_tool_result::validate(&call, &bad, &["qa".into()], 128000).is_err());
    }
    let mut legacy = good;
    let J::Object(fields) = &mut legacy else {
        unreachable!()
    };
    fields.retain(|(k, _)| k != "next");
    model_tool_result::validate(&call, &legacy, &["qa".into()], 128000).unwrap();
}

#[test]
fn keyed_search_reads_one_line_while_exhaustive_reads_cover_every_selected_file() {
    let make_archive = |prefix: &str, count: usize| -> String {
        (1..=count)
            .map(|row| format!("record {prefix}-{row:04} {}\n", "archived ".repeat(9)))
            .collect()
    };
    let archive = make_archive("north", 1500);
    let annex = make_archive("south", 200);
    let mut f = Fixture::with_files(&[("long.txt", &archive), ("annex.txt", &annex)]);
    let search = |f: &mut Fixture, key: &str, id: &str| {
        let (call, raw) = f.call(
            "code_search",
            J::Object(vec![("query".into(), J::String(key.into()))]),
            id,
        );
        let result = model_tool_result::project(&call, &raw, &["qa".into()], 128000).unwrap();
        assert_eq!(result.get("ok").and_then(J::as_bool), Some(true));
        result
    };

    let hit = search(&mut f, "north-1207", "locate");
    assert_eq!(hit.get("truncated").and_then(J::as_bool), Some(false));
    let mut parts = hit
        .get("text")
        .unwrap()
        .as_str()
        .unwrap()
        .trim_end()
        .splitn(3, ':');
    let path = parts.next().unwrap();
    let line: u64 = parts.next().unwrap().parse().unwrap();
    assert_eq!((path, line), ("long.txt", 1207));

    let replace = json::parse(
        r#"{"path":"long.txt","action":"replace","old":"north-1207","new":"amended-key"}"#,
    )
    .unwrap();
    let (_, premature) = f.call("code_change", replace.clone(), "before-read");
    assert_eq!(
        premature.get("code").and_then(J::as_str),
        Some("STALE_READ")
    );
    let range = J::Object(vec![
        ("path".into(), J::String(path.into())),
        ("start".into(), J::Number(line.to_string())),
        ("end".into(), J::Number(line.to_string())),
    ]);
    let (call, raw) = f.read(range, "read-match");
    let page = model_tool_result::project(&call, &raw, &["qa".into()], 128000).unwrap();
    let text = page.get("text").unwrap().as_str().unwrap();
    assert_eq!(
        text,
        format!("1207: {}\n", archive.lines().nth(1206).unwrap())
    );
    assert_eq!(page.get("truncated").and_then(J::as_bool), Some(false));
    let (_, edited) = f.call("code_change", replace, "replace-match");
    assert_eq!(edited.get("ok").and_then(J::as_bool), Some(true));

    let common = search(&mut f, "record", "all-matches");
    assert_eq!(common.get("truncated").and_then(J::as_bool), Some(true));
    for (name, expected) in [
        ("long.txt", archive.replace("north-1207", "amended-key")),
        ("annex.txt", annex),
    ] {
        let mut args = J::Object(vec![("path".into(), J::String(name.into()))]);
        let mut reconstructed = String::new();
        let mut pages = 0;
        loop {
            let (call, raw) = f.read(args, &format!("full-{name}-{pages}"));
            let page = model_tool_result::project(&call, &raw, &["qa".into()], 128000).unwrap();
            let text = page.get("text").unwrap().as_str().unwrap();
            for fragment in text.split_inclusive('\n') {
                reconstructed.push_str(fragment.split_once(": ").unwrap().1);
            }
            pages += 1;
            let Some(cursor) = page.get("next") else {
                break;
            };
            assert!(pages < 40);
            args = J::Object(vec![
                ("path".into(), J::String(name.into())),
                ("cursor".into(), cursor.clone()),
            ]);
        }
        assert!(pages > 1);
        assert_eq!(reconstructed, expected);
    }
}
