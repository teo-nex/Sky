// SPDX-License-Identifier: MPL-2.0
#![cfg(windows)]
use sky::{envelope, json, sealed};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
static COUNTER: AtomicU64 = AtomicU64::new(1);
fn fixture() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    let install = exe.parent().unwrap().parent().unwrap().to_str().unwrap();
    let base = PathBuf::from(install.strip_prefix(r"\\?\").unwrap_or(install)).join("runs");
    let root = base.join(format!(
        "contract-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(root.join("project/sub")).unwrap();
    fs::write(root.join("project/sub/input.txt"), b"BASELINE").unwrap();
    fs::write(root.join("project/AGENTS.md"), b"Public fixture rule").unwrap();
    root
}
fn inputs() -> (sealed::Draft, sealed::Policy) {
    let draft=sealed::parse_draft(r#"{"schema_version":2,"task_id":"windows-native-contract","goal":"Verify native Windows contract custody","inputs":["sub/input.txt"],"scope":{"write":["sub/input.txt","output.txt"]},"checks":["check1"],"commands":[],"context":{"summary":"Synthetic fixture"},"requirements":[{"text":"Preserve contract custody","source":"user","checks":["check1"]}],"budgets":{"model_calls":10,"tool_calls":20,"seconds":60,"context_chars":8000}}"#).unwrap();
    let policy=sealed::parse_policy(r#"{"read":["sub/input.txt"],"write":["sub/input.txt","output.txt"],"checks":[{"id":"check1","argv":["python","test.py"],"cwd":".","timeout":30}],"commands":[],"budgets":{"model_calls":10,"tool_calls":20,"seconds":60,"context_chars":8000}}"#).unwrap();
    (draft, policy)
}
#[test]
fn native_seal_validate_and_source_drift() {
    let root = fixture();
    let project = root.join("project");
    let (draft, policy) = inputs();
    let sealed = envelope::seal(&project, &draft, &policy).unwrap();
    let text = json::stringify(&sealed);
    let validated = envelope::validate(&project, &text, &policy).unwrap();
    assert_eq!(
        validated.snapshot.baseline["sub/input.txt"],
        Some(sky::sha256::hex(b"BASELINE"))
    );
    assert_eq!(validated.snapshot.baseline["output.txt"], None);
    assert_eq!(validated.snapshot.project_rules.len(), 1);
    fs::write(project.join("sub/input.txt"), b"DRIFT").unwrap();
    assert!(envelope::validate(&project, &text, &policy).is_err());
}
#[test]
fn native_seal_rejects_hardlink_and_policy_escalation() {
    let root = fixture();
    let project = root.join("project");
    let (draft, mut policy) = inputs();
    fs::hard_link(
        project.join("sub/input.txt"),
        root.join("outside-alias.txt"),
    )
    .unwrap();
    assert!(envelope::seal(&project, &draft, &policy).is_err());
    fs::remove_file(root.join("outside-alias.txt")).unwrap();
    let text = json::stringify(&envelope::seal(&project, &draft, &policy).unwrap());
    policy.write.push("other.txt".into());
    assert!(envelope::validate(&project, &text, &policy).is_err());
}
#[test]
fn native_contract_cli_seals_and_validates_real_files() {
    let root = fixture();
    let project = root.join("project");
    let (draft, policy) = inputs();
    let draft_path = root.join("draft.json");
    let operator_path = root.join("operator.json");
    let sealed_path = root.join("sealed.json");
    fs::write(&draft_path, json::stringify(&draft.to_json_value())).unwrap();
    fs::write(&operator_path, json::stringify(&policy.to_json_value())).unwrap();
    let result = std::process::Command::new(env!("CARGO_BIN_EXE_sky"))
        .args(["contract", "seal", "--project"])
        .arg(&project)
        .arg("--contract")
        .arg(&draft_path)
        .arg("--operator")
        .arg(&operator_path)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stdout)
    );
    let output = json::parse(std::str::from_utf8(&result.stdout).unwrap()).unwrap();
    assert_eq!(
        output.get("status").and_then(|s| s.as_str()),
        Some("sealed")
    );
    fs::write(
        &sealed_path,
        json::stringify(output.get("contract").unwrap()),
    )
    .unwrap();
    let result = std::process::Command::new(env!("CARGO_BIN_EXE_sky"))
        .args(["contract", "validate", "--project"])
        .arg(&project)
        .arg("--contract")
        .arg(&sealed_path)
        .arg("--operator")
        .arg(&operator_path)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stdout)
    );
}
#[test]
fn native_private_state_is_exclusive_and_disjoint() {
    let root = fixture();
    let source = sky::native_fs::Root::open(&root.join("project")).unwrap();
    let private = root.join("private");
    let allocated = sky::private_state::create(&source, &private).unwrap();
    let created = allocated.create("example.txt", b"PRIVATE", 0o644).unwrap();
    assert_eq!(created.bytes, b"PRIVATE");
    assert!(sky::private_state::create(&source, &private).is_err());
    assert!(sky::private_state::create(&source, &root.join("project/nested-private")).is_err());
    assert!(!root.join("project/nested-private").exists());
}
#[test]
fn native_prepared_workspace_uses_protected_control_and_selected_files() {
    let root = fixture();
    let project = root.join("project");
    let (draft, policy) = inputs();
    let text = json::stringify(&envelope::seal(&project, &draft, &policy).unwrap());
    let prepared =
        sky::workspace::Prepared::open(&project, &text, &policy, &root.join("prepared")).unwrap();
    assert!(prepared.is_ready());
    prepared.verify().unwrap();
    let ws = sky::native_fs::Root::open(prepared.workspace()).unwrap();
    assert_eq!(
        ws.read("sub/input.txt", 4096).unwrap().unwrap().bytes,
        b"BASELINE"
    );
    let control = sky::native_fs::Root::open(prepared.control()).unwrap();
    assert_eq!(
        control.read("contract.json", 256000).unwrap().unwrap().mode,
        0o400
    );
    let before = sky::checks::workspace_revision(&prepared).unwrap();
    let old = ws.read("sub/input.txt", 4096).unwrap().unwrap();
    let changed = ws
        .replace("sub/input.txt", &old.sha256, b"NATIVE_EXCLUSIVE_REPLACE")
        .unwrap();
    assert_eq!(changed.mode, old.mode);
    assert_eq!(changed.inode, old.inode);
    assert_ne!(sky::checks::workspace_revision(&prepared).unwrap(), before);
    assert_eq!(
        fs::read(project.join("sub/input.txt")).unwrap(),
        b"BASELINE"
    );
    assert!(ws.replace("sub/input.txt", &old.sha256, b"STALE").is_err());
    ws.remove("sub/input.txt", &changed.sha256).unwrap();
    assert_eq!(ws.read("sub/input.txt", 4096).unwrap(), None);
}
#[test]
fn native_mode0600_and0400_map_to_owner_only_acl() {
    let root = fixture();
    let source = sky::native_fs::Root::open(&root.join("project")).unwrap();
    let private = sky::private_state::create(&source, &root.join("mode-private")).unwrap();
    assert_eq!(
        private
            .create("private-note.txt", b"SYNTHETIC", 0o600)
            .unwrap()
            .mode,
        0o600
    );
    assert_eq!(
        private
            .create("receipt.txt", b"RECEIPT", 0o400)
            .unwrap()
            .mode,
        0o400
    );
    assert!(
        fs::OpenOptions::new()
            .write(true)
            .open(root.join("mode-private/receipt.txt"))
            .is_err()
    );
}
#[test]
fn native_model_tools_edit_private_workspace_and_leave_source_unchanged() {
    let root = fixture();
    let project = root.join("project");
    let (draft, policy) = inputs();
    let text = json::stringify(&envelope::seal(&project, &draft, &policy).unwrap());
    let prepared =
        sky::workspace::Prepared::open(&project, &text, &policy, &root.join("tools-run")).unwrap();
    let workspace = prepared.workspace().to_path_buf();
    let mut tools = sky::worker_tools::Tools::open(prepared, &root.join("tool-state")).unwrap();
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let read = tools.dispatch(
        r#"{"id":"read1","tool":"code_read","arguments":{"path":"sub/input.txt"}}"#,
        &cancel,
    );
    assert_eq!(
        read.get("ok").and_then(|v| v.as_bool()),
        Some(true),
        "{}",
        json::stringify(&read)
    );
    let changed=tools.dispatch(r#"{"id":"write1","tool":"code_write","arguments":{"path":"sub/input.txt","content":"MODEL_TOOL_WRITE"}}"#,&cancel);
    assert_eq!(
        changed.get("ok").and_then(|v| v.as_bool()),
        Some(true),
        "{}",
        json::stringify(&changed)
    );
    assert_eq!(
        fs::read(workspace.join("sub/input.txt")).unwrap(),
        b"MODEL_TOOL_WRITE"
    );
    assert_eq!(
        fs::read(project.join("sub/input.txt")).unwrap(),
        b"BASELINE"
    );
    let source = sky::native_fs::Root::open(&project).unwrap();
    assert_eq!(
        source
            .replace("sub/input.txt", &sky::sha256::hex(b"BASELINE"), b"DENIED")
            .unwrap_err(),
        "WINDOWS_SOURCE_APPLY_UNSUPPORTED"
    );
    assert_eq!(
        source
            .remove("sub/input.txt", &sky::sha256::hex(b"BASELINE"))
            .unwrap_err(),
        "WINDOWS_SOURCE_APPLY_UNSUPPORTED"
    );
}
#[test]
fn native_cancellation_marker_is_owned_bounded_and_removable() {
    let root = fixture();
    let source = sky::native_fs::Root::open(&root.join("project")).unwrap();
    let scratch = sky::private_state::create(&source, &root.join("scratch")).unwrap();
    let marker = scratch.create("sky-oci-cancel-123-1", b"1", 0o600).unwrap();
    scratch
        .remove("sky-oci-cancel-123-1", &marker.sha256)
        .unwrap();
    assert_eq!(scratch.read("sky-oci-cancel-123-1", 64).unwrap(), None);
}

#[test]
fn native_model_cli_precancel_reaches_runtime_without_credentials_or_network() {
    let root = fixture();
    let project = root.join("project");
    let (draft, policy) = inputs();
    let sealed = json::stringify(&envelope::seal(&project, &draft, &policy).unwrap());
    fs::write(root.join("sealed.json"), sealed).unwrap();
    fs::write(
        root.join("operator.json"),
        json::stringify(&policy.to_json_value()),
    )
    .unwrap();
    fs::write(root.join("config.json"),r#"{"base_url":"http://127.0.0.1:1/v1","model":"synthetic/fixture","api_key_env":"SKY_V351_MISSING_TEST_KEY","max_output_tokens":10}"#).unwrap();
    fs::write(root.join("request.json"),r#"{"messages":[{"role":"user","content":"Synthetic pre-cancel fixture"}],"limits":{"max_turns":1,"max_tool_calls":1,"max_context_bytes":8000},"timeout_ms":60000,"cancelled":true}"#).unwrap();
    let result = std::process::Command::new(env!("CARGO_BIN_EXE_sky"))
        .arg("model")
        .arg("--contract")
        .arg(root.join("sealed.json"))
        .arg("--project")
        .arg(&project)
        .arg("--operator")
        .arg(root.join("operator.json"))
        .arg("--state")
        .arg(root.join("unused-state"))
        .arg("--config")
        .arg(root.join("config.json"))
        .arg("--request")
        .arg(root.join("request.json"))
        .env_remove("SKY_V351_MISSING_TEST_KEY")
        .output()
        .unwrap();
    let value = json::parse(std::str::from_utf8(&result.stdout).unwrap()).unwrap();
    assert_eq!(
        value.get("error").and_then(|v| v.as_str()),
        Some("CANCELLED"),
        "{}",
        json::stringify(&value)
    );
    assert_eq!(value.get("tools_used").and_then(|v| v.as_u64()), Some(0));
    assert_eq!(value.get("terminal").and_then(|v| v.as_bool()), Some(true));
    assert!(!root.join("unused-state").exists());
}
