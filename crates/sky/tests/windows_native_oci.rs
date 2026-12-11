// SPDX-License-Identifier: MPL-2.0
#![cfg(windows)]
use sky::{
    command::{self, CommandPaths},
    envelope, json,
    native_fs::Root,
    sealed::{self, PolicyRow},
};
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    time::{Duration, Instant},
};
static NEXT: AtomicU64 = AtomicU64::new(1);
fn fixture() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    let install = exe.parent().unwrap().parent().unwrap().to_str().unwrap();
    let base = PathBuf::from(install.strip_prefix(r"\\?\").unwrap_or(install)).join("runs");
    fs::create_dir_all(&base).unwrap();
    // PIDs can be reused across invocations that share the Cargo target.
    let path = loop {
        let candidate = base.join(format!(
            "oci-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        match fs::create_dir(&candidate) {
            Ok(()) => break candidate,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => panic!("cannot reserve OCI test directory: {error}"),
        }
    };
    fs::create_dir(path.join("project")).unwrap();
    for (name, bytes) in [
        (
            "TASK.md",
            b"Synthetic Windows native qualification".as_slice(),
        ),
        ("solution.py", b"BASELINE".as_slice()),
        ("acceptance.py", b"# trusted fixture check".as_slice()),
    ] {
        fs::write(path.join("project").join(name), bytes).unwrap();
    }
    path
}
fn paths(root: &std::path::Path) -> CommandPaths {
    let source = Root::open(&root.join("project")).unwrap();
    let ws = sky::private_state::create(&source, &root.join("workspace")).unwrap();
    let _scratch = sky::private_state::create(&source, &root.join("scratch")).unwrap();
    for name in ["TASK.md", "solution.py", "acceptance.py"] {
        ws.create(
            name,
            &fs::read(root.join("project").join(name)).unwrap(),
            0o644,
        )
        .unwrap();
    }
    CommandPaths {
        workspace: root.join("workspace"),
        scratch: root.join("scratch"),
        extra_read: vec![],
    }
}
fn row(code: &str, timeout: u64) -> PolicyRow {
    PolicyRow {
        id: "check1".into(),
        argv: vec!["python3".into(), "-I".into(), "-c".into(), code.into()],
        cwd: ".".into(),
        timeout,
    }
}
#[test]
fn native_fixed_helper_executes_linux_oci_and_preserves_host() {
    let root = fixture();
    let paths = paths(&root);
    let code = r#"import os,pathlib,socket
assert pathlib.Path.cwd()==pathlib.Path('/work')
assert pathlib.Path('solution.py').read_text()=='BASELINE'
assert not pathlib.Path('/host').exists()
assert 'SKY_OCI_CANCEL_PATH' not in os.environ
try: pathlib.Path('solution.py').write_text('DENIED')
except PermissionError: pass
else: raise AssertionError('workspace writable')
s=socket.socket();s.settimeout(1)
try:s.connect(('1.1.1.1',443))
except OSError:pass
else:raise AssertionError('network available')
pathlib.Path('/scratch/allowed.txt').write_text('scratch')
print('WINDOWS_NATIVE_LINUX_OCI_OK')"#;
    let receipt = command::execute(&row(code, 60), &paths).unwrap();
    assert_eq!(receipt.exit_code, Some(0), "{receipt:?}");
    assert!(!receipt.timed_out);
    assert!(receipt.stdout.contains("WINDOWS_NATIVE_LINUX_OCI_OK"));
    assert_eq!(
        fs::read(paths.workspace.join("solution.py")).unwrap(),
        b"BASELINE"
    );
    assert_eq!(
        fs::read(root.join("project/solution.py")).unwrap(),
        b"BASELINE"
    );
}
#[test]
fn native_fixed_helper_row_timeout_cleans_up() {
    let root = fixture();
    let paths = paths(&root);
    let started = Instant::now();
    let receipt = command::execute(&row("import time;time.sleep(60)", 2), &paths).unwrap();
    assert!(receipt.timed_out, "{receipt:?}");
    assert!(
        !receipt.stderr.contains("CancellationRequested"),
        "{receipt:?}"
    );
    assert!(started.elapsed() < Duration::from_secs(22));
    assert!(fs::read_dir(&paths.scratch).unwrap().all(|e| {
        !e.unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with("sky-oci-cancel-")
    }));
}
#[test]
fn native_fixed_helper_cancel_waits_for_cleanup_receipt() {
    let root = fixture();
    let paths = paths(&root);
    let cancel = AtomicBool::new(false);
    let started = Instant::now();
    let result = std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_secs(4));
            cancel.store(true, Ordering::Release);
        });
        command::execute_until(
            &row("import time;time.sleep(60)", 60),
            &paths,
            &cancel,
            sky::model_client::Deadline::Unlimited,
        )
    });
    assert_eq!(result.unwrap_err(), "CANCELLED");
    assert!(started.elapsed() < Duration::from_secs(24));
    assert!(fs::read_dir(&paths.scratch).unwrap().all(|e| {
        !e.unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with("sky-oci-cancel-")
    }));
}
#[test]
fn native_tools_package_and_independent_review_use_real_oci_checks() {
    let root = fixture();
    let project = root.join("project");
    let draft=sealed::parse_draft(r#"{"schema_version":2,"task_id":"windows-native-oci","goal":"Qualify native tool and review path","inputs":["TASK.md","solution.py","acceptance.py"],"scope":{"write":["solution.py"]},"checks":["check1"],"commands":[],"context":{"summary":"Synthetic qualification fixture"},"requirements":[{"text":"Edit selected workspace only","source":"user","checks":["check1"]}],"budgets":{"model_calls":10,"tool_calls":20,"seconds":120,"context_chars":8000}}"#).unwrap();
    let policy = sealed::Policy {
        read: vec![
            "TASK.md".into(),
            "solution.py".into(),
            "acceptance.py".into(),
        ],
        write: vec!["solution.py".into()],
        checks: vec![row(
            "import pathlib;assert pathlib.Path('solution.py').read_text()=='MODEL_TOOL_WRITE';print('CHECK_OK')",
            60,
        )],
        commands: vec![],
        budgets: draft.budgets.clone(),
        raw_json: json::JsonValue::Null,
    };
    let policy = sealed::parse_policy(&json::stringify(&policy.to_json_value())).unwrap();
    let text = json::stringify(&envelope::seal(&project, &draft, &policy).unwrap());
    let prepared =
        sky::workspace::Prepared::open(&project, &text, &policy, &root.join("prepared")).unwrap();
    let mut tools = sky::worker_tools::Tools::open(prepared, &root.join("tools")).unwrap();
    let read = tools.dispatch(
        r#"{"id":"read1","tool":"code_read","arguments":{"path":"solution.py"}}"#,
        &AtomicBool::new(false),
    );
    assert_eq!(
        read.get("ok").and_then(|v| v.as_bool()),
        Some(true),
        "{}",
        json::stringify(&read)
    );
    let changed=tools.dispatch(r#"{"id":"write1","tool":"code_write","arguments":{"path":"solution.py","content":"MODEL_TOOL_WRITE"}}"#,&AtomicBool::new(false));
    assert_eq!(
        changed.get("ok").and_then(|v| v.as_bool()),
        Some(true),
        "{}",
        json::stringify(&changed)
    );
    let package = sky::artifacts::Package::collect(tools.prepared()).unwrap();
    package.verify(tools.prepared()).unwrap();
    let review =
        sky::independent_review::Review::run(tools.prepared(), &package, &root.join("review"))
            .unwrap();
    review.verify(tools.prepared(), &package).unwrap();
    assert_eq!(
        fs::read(review.workspace().join("solution.py")).unwrap(),
        b"MODEL_TOOL_WRITE"
    );
    assert_eq!(fs::read(project.join("solution.py")).unwrap(), b"BASELINE");
}
