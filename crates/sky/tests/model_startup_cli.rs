// SPDX-License-Identifier: MPL-2.0
use sky::{envelope, json, sealed};
use std::fs;
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

struct Fixture(PathBuf);

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn reports_private_state_failure_without_sending_a_model_request() {
    let parent = std::env::temp_dir().canonicalize().unwrap();
    #[cfg(windows)]
    let parent = PathBuf::from(parent.to_str().unwrap().trim_start_matches(r"\\?\"));
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = parent.join(format!("sky-startup-{}-{nonce}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let fixture = Fixture(root);
    let root = &fixture.0;
    let project = root.join("project");
    let state = root.join("private-state-path-canary");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("input.txt"), b"fixture\n").unwrap();
    fs::create_dir(&state).unwrap();

    let draft = sealed::parse_draft(
        r#"{"schema_version":2,"task_id":"startup-fixture","goal":"Create output.txt","inputs":["input.txt"],"scope":{"write":["output.txt"]},"checks":["check"],"commands":[],"context":{"summary":"Startup diagnostic test"},"requirements":[{"text":"Create output.txt","source":"user","checks":["check"]}],"budgets":{"model_calls":4,"tool_calls":8,"seconds":30,"context_chars":8192}}"#,
    ).unwrap();
    let policy = sealed::parse_policy(
        r#"{"read":["input.txt"],"write":["output.txt"],"checks":[{"id":"check","argv":["python3","-B","check.py"],"cwd":".","timeout":10}],"commands":[],"budgets":{"model_calls":4,"tool_calls":8,"seconds":30,"context_chars":8192}}"#,
    ).unwrap();
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let contract = envelope::seal(&project, &draft, &policy).unwrap();
    fs::write(root.join("task.contract"), json::stringify(&contract)).unwrap();
    fs::write(
        root.join("operator.json"),
        json::stringify(&policy.to_json_value()),
    )
    .unwrap();
    fs::write(
        root.join("config.json"),
        format!(r#"{{"base_url":"http://127.0.0.1:{port}/v1","model":"fixture","api_key_env":"SKY_STARTUP_TEST_KEY","max_output_tokens":128}}"#),
    ).unwrap();
    fs::write(
        root.join("request.json"),
        r#"{"messages":[{"role":"user","content":"Create output.txt"}],"limits":{"max_turns":4,"max_tool_calls":8,"max_context_bytes":8192},"timeout_ms":2000,"cancelled":false}"#,
    ).unwrap();

    let result = Command::new(env!("CARGO_BIN_EXE_sky"))
        .args(["model", "--contract"])
        .arg(root.join("task.contract"))
        .arg("--project")
        .arg(&project)
        .arg("--operator")
        .arg(root.join("operator.json"))
        .arg("--state")
        .arg(&state)
        .arg("--config")
        .arg(root.join("config.json"))
        .arg("--request")
        .arg(root.join("request.json"))
        .env_remove("SKY_UI_PROFILE")
        .env("SKY_STARTUP_TEST_KEY", "fixture-credential-canary")
        .output()
        .unwrap();
    let stderr = std::str::from_utf8(&result.stderr).unwrap().trim();
    assert_eq!(result.status.code(), Some(2), "{stderr}");
    let output = json::parse(std::str::from_utf8(&result.stdout).unwrap()).unwrap();
    assert_eq!(
        output.get("error").and_then(|value| value.as_str()),
        Some("INVALID_INPUT")
    );
    assert!(output.get("turns").unwrap().as_array().unwrap().is_empty());
    let diagnostic = json::parse(stderr).unwrap();
    assert_eq!(
        diagnostic.get("event").and_then(|value| value.as_str()),
        Some("worker_startup_failed")
    );
    assert_eq!(
        diagnostic.get("stage").and_then(|value| value.as_str()),
        Some("create_private_state")
    );
    #[cfg(windows)]
    assert_eq!(
        diagnostic.get("os_error").and_then(|value| value.as_u64()),
        Some(183)
    );
    assert!(!stderr.contains("private-state-path-canary"));
    assert!(!stderr.contains("fixture-credential-canary"));
    assert!(matches!(listener.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock));
}
