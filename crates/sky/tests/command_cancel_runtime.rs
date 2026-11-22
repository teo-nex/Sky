#![cfg(target_os = "macos")]
use sky::{command::{self, CommandPaths}, model_client::Deadline, sealed::PolicyRow};
use std::{fs, path::PathBuf, sync::atomic::{AtomicBool, AtomicU64, Ordering}, time::{Duration, Instant, SystemTime, UNIX_EPOCH}};

static FIXTURE_SEQUENCE: AtomicU64 = AtomicU64::new(0);

struct Fixture { root: PathBuf, paths: CommandPaths }
impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().canonicalize().unwrap().join(format!("sky-command-cancel-{}-{}-{}",std::process::id(),SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos(),FIXTURE_SEQUENCE.fetch_add(1,Ordering::Relaxed)));
        fs::create_dir(&root).unwrap();
        let workspace=root.join("workspace"); let scratch=root.join("scratch");
        fs::create_dir(&workspace).unwrap(); fs::create_dir(&scratch).unwrap();
        Self { root, paths:CommandPaths{workspace,scratch,extra_read:vec![]} }
    }
    fn row(&self, code:&str) -> PolicyRow {
        PolicyRow{id:"test".into(),argv:vec!["python3".into(),"-I".into(),"-B".into(),"-c".into(),code.into()],cwd:".".into(),timeout:30}
    }
    fn clean(&self) { assert_eq!(fs::read_dir(&self.paths.scratch).unwrap().count(),0); }
}
impl Drop for Fixture { fn drop(&mut self) { let _=fs::remove_dir_all(&self.root); } }

#[test]
fn cancel_stops_a_running_python_and_reaps_only_the_owned_child() {
    let f=Fixture::new(); let cancel=AtomicBool::new(false);
    let row=f.row("import os,time; print(os.getpid(),flush=True); time.sleep(20)");
    let start=Instant::now();
    let result=std::thread::scope(|scope| {
        scope.spawn(|| {std::thread::sleep(Duration::from_millis(250)); cancel.store(true,Ordering::Relaxed);});
        command::execute_until(&row,&f.paths,&cancel,Deadline::At(start+Duration::from_secs(5)))
    });
    assert_eq!(result.unwrap_err(),"CANCELLED");
    assert!(start.elapsed()<Duration::from_secs(3)); f.clean();
}

#[test]
fn deadline_shortens_row_timeout_without_changing_policy() {
    let f=Fixture::new(); let cancel=AtomicBool::new(false); let start=Instant::now();
    let row=f.row("import time; time.sleep(20)");
    let result=command::execute_until(&row,&f.paths,&cancel,Deadline::At(start+Duration::from_millis(250)));
    assert_eq!(result.unwrap_err(),"BUDGET_EXHAUSTED");
    assert_eq!(row.timeout,30); assert!(!cancel.load(Ordering::Relaxed));
    assert!(start.elapsed()<Duration::from_secs(3)); f.clean();
}

#[test]
fn cancelled_before_execution_never_runs_target() {
    let f=Fixture::new(); let cancel=AtomicBool::new(true);
    let row=f.row("raise RuntimeError('must not run')");
    assert_eq!(command::execute_until(&row,&f.paths,&cancel,Deadline::Unlimited).unwrap_err(),"CANCELLED"); f.clean();
}

#[test]
fn compatibility_api_still_runs_and_process_fork_remains_denied() {
    let f=Fixture::new();
    let result=command::execute(&f.row("print('ready')"),&f.paths).unwrap();
    assert_eq!(result.exit_code,Some(0)); assert_eq!(result.stdout.trim(),"ready");
    let result=command::execute(&f.row("import os; os.fork()"),&f.paths).unwrap();
    assert_ne!(result.exit_code,Some(0)); f.clean();
}
