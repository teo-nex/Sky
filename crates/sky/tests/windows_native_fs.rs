// SPDX-License-Identifier: MPL-2.0
#![cfg(windows)]
use sky::native_fs::Root;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
static COUNTER: AtomicU64 = AtomicU64::new(1);
fn fixture() -> PathBuf {
    let base = PathBuf::from(
        std::env::var_os("SKY_WINDOWS_NATIVE_TEST_ROOT").expect("owned fixture root required"),
    );
    let path = base.join(format!(
        "fs-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&path).unwrap();
    path
}
#[test]
fn native_read_unicode_and_absence() {
    let path = fixture();
    fs::write(path.join("Привет.txt"), "😀 data").unwrap();
    let root = Root::open(&path).unwrap();
    let value = root.read("Привет.txt", 4096).unwrap().unwrap();
    assert_eq!(value.bytes, "😀 data".as_bytes());
    assert_eq!(value.sha256, sky::sha256::hex(&value.bytes));
    assert_eq!(root.read("missing.txt", 64).unwrap(), None);
    assert_eq!(root.read("missing/leaf.txt", 64).unwrap(), None);
}
#[test]
fn native_read_rejects_hardlinks() {
    let path = fixture();
    fs::write(path.join("inside.txt"), b"private").unwrap();
    fs::hard_link(path.join("inside.txt"), path.join("alias.txt")).unwrap();
    let root = Root::open(&path).unwrap();
    assert!(root.read("alias.txt", 64).is_err());
}
#[test]
fn native_read_denies_junction_root_and_parent() {
    let path = fixture();
    let outside = fixture();
    fs::write(outside.join("outside.txt"), b"OUTSIDE").unwrap();
    let link = path.join("junction");
    let result = std::process::Command::new("C:\\Windows\\System32\\cmd.exe")
        .args(["/d", "/c", "mklink", "/J"])
        .arg(&link)
        .arg(&outside)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stdout)
    );
    assert!(Root::open(&link).is_err());
    let root = Root::open(&path).unwrap();
    assert!(root.read("junction/outside.txt", 64).is_err());
}
#[test]
fn pinned_root_and_ancestors_cannot_be_replaced() {
    let path = fixture();
    fs::create_dir(path.join("sub")).unwrap();
    let root = Root::open(&path.join("sub")).unwrap();
    assert!(fs::rename(&path, path.with_extension("renamed")).is_err());
    assert!(fs::rename(path.join("sub"), path.join("replaced")).is_err());
    assert_eq!(root.read("absent", 64).unwrap(), None);
}
#[test]
fn native_read_limits_and_invalid_windows_names() {
    let path = fixture();
    fs::write(path.join("big.txt"), b"12345").unwrap();
    let root = Root::open(&path).unwrap();
    assert!(root.read("big.txt", 4).is_err());
    for bad in [
        "NUL",
        "con.txt",
        "COM1",
        "LPT².log",
        "a:stream",
        "big.txt.",
        "big.txt ",
        "../escape",
        "a\\b",
        "/absolute",
    ] {
        assert!(root.read(bad, 64).is_err(), "accepted {bad}");
    }
    assert!(root.read("big.txt", 0).is_err());
    assert!(root.read("big.txt", 4_194_305).is_err());
}
#[test]
fn native_create_is_exclusive_and_protected() {
    let path = fixture();
    let root = Root::open(&path).unwrap();
    let snap = root.create("created.txt", b"native", 0o644).unwrap();
    assert_eq!(snap.bytes, b"native");
    assert!(root.create("created.txt", b"overwrite", 0o644).is_err());
    assert_eq!(fs::read(path.join("created.txt")).unwrap(), b"native");
    for bad in [
        "AGENTS.md",
        "license",
        "../outside.txt",
        "NUL",
        "file:stream",
        "missing/new.txt",
    ] {
        assert!(root.create(bad, b"x", 0o644).is_err(), "accepted {bad}");
    }
}
#[test]
fn noncanonical_root_paths_are_rejected() {
    let path = fixture();
    assert!(Root::open(&path.join(".")).is_err());
    assert!(Root::open(&PathBuf::from(format!("{}\\", path.display()))).is_err());
    assert!(Root::open(&PathBuf::from(format!("{}\\..\\x", path.display()))).is_err());
    assert!(Root::open(std::path::Path::new("C:\\")).is_err());
}
#[test]
fn protected_execution_remains_fail_closed() {
    let path = fixture();
    let scratch = fixture();
    let row = sky::sealed::PolicyRow {
        id: "denied".into(),
        argv: vec!["cmd.exe".into(), "/c".into(), "echo unsafe".into()],
        cwd: ".".into(),
        timeout: 5,
    };
    let paths = sky::command::CommandPaths {
        workspace: path,
        scratch,
        extra_read: vec![],
    };
    assert_eq!(
        sky::command::execute(&row, &paths).unwrap_err(),
        "INVALID_COMMAND"
    );
}
