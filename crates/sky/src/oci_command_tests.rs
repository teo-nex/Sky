use crate::{
    beta_runtime::testing::Fixture,
    command::{self, CommandPaths},
    model_client::Deadline,
    sealed::PolicyRow,
};
use std::{
    fs,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

fn paths(fixture: &Fixture) -> CommandPaths {
    let workspace = fixture.runs().join("workspace");
    let scratch = fixture.runs().join("scratch");
    fs::create_dir(&workspace).unwrap();
    fs::create_dir(&scratch).unwrap();
    CommandPaths {
        workspace,
        scratch,
        extra_read: vec![],
    }
}

fn check(code: &str) -> PolicyRow {
    PolicyRow {
        id: "test".into(),
        argv: ["python3", "-I", "-B", "-c", code]
            .into_iter()
            .map(String::from)
            .collect(),
        cwd: ".".into(),
        timeout: 30,
    }
}

fn assert_clean(paths: &CommandPaths) {
    assert_eq!(fs::read_dir(&paths.scratch).unwrap().count(), 0);
}

#[test]
fn cancellation_stops_the_running_oci_helper_and_cleans_scratch() {
    let fixture = Fixture::new();
    let paths = paths(&fixture);
    let cancel = AtomicBool::new(false);
    let row = check("fixture-wait");
    let result = std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_millis(250));
            cancel.store(true, Ordering::Relaxed);
        });
        command::execute_until(&row, &paths, &cancel, Deadline::Unlimited)
    });
    assert_eq!(result.unwrap_err(), "CANCELLED");
    assert_clean(&paths);
}

#[test]
fn request_deadline_shortens_the_row_budget_and_reserves_oci_cleanup() {
    let fixture = Fixture::new();
    let paths = paths(&fixture);
    let row = check("fixture-wait");
    let start = Instant::now();
    let result = command::execute_until(
        &row,
        &paths,
        &AtomicBool::new(false),
        Deadline::At(start + Duration::from_millis(20_500)),
    );
    assert_eq!(result.unwrap_err(), "BUDGET_EXHAUSTED");
    assert_eq!(row.timeout, 30);
    assert!(start.elapsed() < Duration::from_secs(5));
    assert_clean(&paths);
}

#[test]
fn cancelled_before_execution_leaves_scratch_empty() {
    let fixture = Fixture::new();
    let paths = paths(&fixture);
    let result = command::execute_until(
        &check("fixture-wait"),
        &paths,
        &AtomicBool::new(true),
        Deadline::Unlimited,
    );
    assert_eq!(result.unwrap_err(), "CANCELLED");
    assert_clean(&paths);
}

#[test]
fn compatibility_api_preserves_the_oci_receipt_and_nonzero_exit() {
    let fixture = Fixture::new();
    let paths = paths(&fixture);
    let result = command::execute(&check("fixture-success"), &paths).unwrap();
    assert_eq!(result.exit_code, Some(0));
    assert_eq!(result.stdout, "ready");
    let result = command::execute(&check("fixture-fail"), &paths).unwrap();
    assert_eq!(result.exit_code, Some(1));
    assert_clean(&paths);
}
