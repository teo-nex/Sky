// SPDX-License-Identifier: MPL-2.0
//! Exercise a fixed policy and a real worker without an installed sky.py.
#![cfg(all(unix, feature = "study-fused-verify"))]

use sky::json::{self, JsonValue};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const BIN: &str = env!("CARGO_BIN_EXE_sky-rs");
const CHECK: &str =
    r#"python3 -I -B -c "from pathlib import Path; assert Path('answer.md').read_text() == 'OK'""#;

struct Project(PathBuf);

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn cli(base: &Path, command: &str, args: &[&str]) -> JsonValue {
    let output = Command::new(BIN)
        .arg(command)
        .arg("--base")
        .arg(base)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    json::parse(std::str::from_utf8(&output.stdout).unwrap()).unwrap()
}

fn answer_turn(mut stream: TcpStream, turn: usize) {
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut input = BufReader::new(&stream);
    let mut length = None;
    let mut line = String::new();
    loop {
        line.clear();
        assert_ne!(input.read_line(&mut line).unwrap(), 0);
        if line == "\r\n" {
            break;
        }
        if let Some((key, value)) = line.split_once(':') {
            if key.eq_ignore_ascii_case("content-length") {
                length = Some(value.trim().parse::<usize>().unwrap());
            }
        }
    }
    let length = length.unwrap();
    assert!(length < 256_000);
    let mut body = vec![0; length];
    input.read_exact(&mut body).unwrap();
    let request = json::parse(std::str::from_utf8(&body).unwrap()).unwrap();
    let tools = request.get("tools").unwrap().as_array().unwrap();
    let names: Vec<_> = tools
        .iter()
        .filter_map(|tool| tool.get("function")?.get("name")?.as_str())
        .collect();
    let (name, arguments) = if turn == 0 {
        let write = if names.contains(&"write") {
            "write"
        } else {
            "code_write"
        };
        (write, r#"{"path":"answer.md","content":"OK"}"#)
    } else {
        ("code_verify", r#"{"complete":true}"#)
    };
    assert!(names.contains(&name));
    let quoted_args = json::stringify(&JsonValue::String(arguments.into()));
    let call = format!(
        r#"{{"index":0,"id":"t{turn}","type":"function","function":{{"name":"{name}","arguments":{quoted_args}}}}}"#
    );
    let frame = format!(
        r#"{{"choices":[{{"index":0,"delta":{{"role":"assistant","tool_calls":[{call}]}},"finish_reason":"tool_calls"}}]}}"#
    );
    let usage = r#"{"choices":[],"usage":{"prompt_tokens":40,"completion_tokens":12}}"#;
    let sse = format!("data: {frame}\n\ndata: {usage}\n\ndata: [DONE]\n\n");
    write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}", sse.len()).unwrap();
}

fn delegate_raw(entry: &JsonValue, id: &str) -> (JsonValue, String) {
    let args = entry.get("args").unwrap().as_array().unwrap();
    let mut child = Command::new(BIN)
        .args(args.iter().map(|arg| arg.as_str().unwrap()))
        .env("SKY_API_KEY", "synthetic-fixture-token")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    writeln!(
        input,
        r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{}}}}"#
    )
    .unwrap();
    writeln!(input, r#"{{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{{"name":"sky_run","arguments":{{"request_id":"{id}","task":"Create answer.md containing OK"}}}}}}"#).unwrap();
    drop(input);
    let result = child.wait_with_output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let line = std::str::from_utf8(&result.stdout)
        .unwrap()
        .lines()
        .last()
        .unwrap();
    let reply = json::parse(line).unwrap();
    let result = reply.get("result").unwrap().clone();
    (result, line.to_string())
}

fn delegate(entry: &JsonValue, id: &str) -> JsonValue {
    let (result, line) = delegate_raw(entry, id);
    assert_eq!(
        result.get("isError").unwrap().as_bool(),
        Some(false),
        "{}",
        line
    );
    let text = &result.get("content").unwrap().as_array().unwrap()[0];
    json::parse(text.get("text").unwrap().as_str().unwrap()).unwrap()
}

#[test]
fn registered_worker_verifies_a_candidate_and_rejects_changed_pins() {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir()
        .canonicalize()
        .unwrap()
        .join(format!("sky-mcp-{nonce}-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let root = Project(root);
    let project = root.0.join("project");
    let base = root.0.join("install");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("requirements.md"), "Make answer.md").unwrap();
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let engine = if cfg!(target_os = "macos") {
        "native"
    } else {
        "host"
    };
    cli(
        &base,
        "setup",
        &["--model", "fixture", "--base-url", &url, "--engine", engine],
    );
    let registration = cli(
        &base,
        "agent-init",
        &[
            "--project",
            project.to_str().unwrap(),
            "--engine",
            engine,
            "--scoped",
            "--check-input",
            "requirements.md",
            "--create",
            "answer.md",
            "--check",
            CHECK,
        ],
    );
    let path = registration.get("policy").unwrap().as_str().unwrap();
    let hash = registration.get("policy_sha256").unwrap().as_str().unwrap();
    let connection = cli(&base, "connect", &["--policy", path, "--policy-sha256", hash]);
    assert_eq!(connection.get("mcp_stdio").unwrap().as_str(), Some("verified"));
    assert_eq!(connection.get("model_calls").unwrap().as_u64(), Some(0));
    let entry = connection.get("mcp").unwrap();
    let model = thread::spawn(move || {
        for turn in 0..2 {
            let (stream, _) = listener.accept().unwrap();
            answer_turn(stream, turn);
        }
        // Refuse further requests; the changed acceptance input must fail before inference.
    });
    let start = Instant::now();
    let reply = delegate(entry, "first");
    let final_record = reply.get("final").unwrap();
    assert_eq!(
        final_record.get("state").unwrap().as_str(),
        Some("SUCCEEDED"),
        "{final_record:?}"
    );
    model.join().unwrap();
    let receipt = final_record.get("result").unwrap();
    assert_eq!(receipt.get("applied").unwrap().as_bool(), Some(false));
    let candidate = Path::new(receipt.get("candidate").unwrap().as_str().unwrap());
    assert_eq!(fs::read(candidate.join("answer.md")).unwrap(), b"OK");
    assert!(!project.join("answer.md").exists());
    eprintln!("standalone MCP accepted task: {:?}", start.elapsed());

    fs::write(project.join("requirements.md"), "changed").unwrap();
    // Python preflight contract: a changed pinned acceptance input fails the
    // submission itself before any job is registered or inference is spent.
    let (result, line) = delegate_raw(entry, "second");
    assert_eq!(
        result.get("isError").unwrap().as_bool(),
        Some(true),
        "{}",
        line
    );
    let text = &result.get("content").unwrap().as_array().unwrap()[0];
    let error = text.get("text").unwrap().as_str().unwrap();
    assert!(
        error.contains("Pinned acceptance inputs"),
        "{error:?}"
    );
    cli(&base, "agent-remove", &["--yes", "--policy-sha256", hash]);
    assert!(!Path::new(path).exists());
    assert!(candidate.is_dir(), "revocation must retain candidate evidence");
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[cfg_attr(target_os = "linux", ignore = "requires the pinned Sky Docker image")]
fn session_delegation_returns_summary_and_keeps_full_result_available() {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = Project(std::env::temp_dir().canonicalize().unwrap().join(format!(
        "sky-session-mcp-{nonce}-{}",
        std::process::id()
    )));
    let project = root.0.join("project");
    let base = root.0.join("install");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("requirements.md"), "Make answer.md").unwrap();
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let mut setup = vec!["--model", "fixture", "--base-url", &url];
    if cfg!(target_os = "macos") {
        setup.extend(["--engine", "native"]);
    } else {
        setup.extend([
            "--engine",
            "docker",
            "--image",
            "sha256:7ff4111a89e61a65f2246d5687bbba5c735c6d9e0ba7d488cf9b404154fec262",
        ]);
    }
    cli(&base, "setup", &setup);
    let model = thread::spawn(move || {
        for turn in 0..2 {
            answer_turn(listener.accept().unwrap().0, turn);
        }
    });
    let mut child = Command::new(BIN)
        .args(["serve", "--session-projects", "--base"])
        .arg(&base)
        .env("SKY_API_KEY", "synthetic-fixture-token")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let mut rpc = |id, method, params: &str| {
        writeln!(
            input,
            r#"{{"jsonrpc":"2.0","id":{id},"method":"{method}","params":{params}}}"#,
        )
        .unwrap();
        let mut line = String::new();
        assert_ne!(output.read_line(&mut line).unwrap(), 0);
        let reply = json::parse(&line).unwrap();
        assert_eq!(reply.get("id").and_then(JsonValue::as_u64), Some(id));
        reply.get("result").unwrap().clone()
    };
    let payload = |reply: JsonValue| {
        assert_eq!(
            reply.get("isError").and_then(JsonValue::as_bool),
            Some(false),
            "{reply:?}"
        );
        let content = &reply.get("content").unwrap().as_array().unwrap()[0];
        json::parse(content.get("text").unwrap().as_str().unwrap()).unwrap()
    };
    rpc(1, "initialize", "{}");
    let project_json = json::stringify(&JsonValue::String(project.to_str().unwrap().into()));
    let check_json = json::stringify(&JsonValue::String(CHECK.into()));
    let delegation = format!(
        r#"{{"name":"sky_delegate","arguments":{{"request_id":"first","task":"Create answer.md containing OK","project":{project_json},"create":["answer.md"],"check_inputs":["requirements.md"],"checks":[{check_json}]}}}}"#,
    );
    let summary = payload(rpc(2, "tools/call", &delegation));
    assert_eq!(
        summary.get("state").and_then(JsonValue::as_str),
        Some("SUCCEEDED"),
        "{summary:?}"
    );
    assert!(summary.get("final").is_none());
    assert!(summary.get("live_status").is_none());
    let candidate = Path::new(summary.get("candidate").unwrap().as_str().unwrap());
    assert_eq!(fs::read(candidate.join("answer.md")).unwrap(), b"OK");
    assert!(!project.join("answer.md").exists());
    let policy_dir = fs::read_dir(base.join("runs"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            path.file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("agent-"))
        })
        .expect("session policy run directory");
    {
        let guard = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(policy_dir.join("SERVER.guard"))
            .unwrap();
        guard
            .try_lock()
            .expect("fixed-policy server must release its lock before returning the result");
    }
    assert_eq!(payload(rpc(3, "tools/call", &delegation)), summary);
    let result_query = r#"{"name":"sky_result","arguments":{"request_id":"first"}}"#;
    let full = payload(rpc(4, "tools/call", result_query));
    let verified = full.get("final").unwrap().get("result").unwrap();
    for key in [
        "candidate",
        "candidate_revision",
        "candidate_receipt_sha256",
        "checks",
        "usage",
    ] {
        assert!(verified.get(key).is_some(), "missing {key}");
        assert_eq!(summary.get(key), verified.get(key), "different {key}");
    }

    fs::write(candidate.join("answer.md"), "Tampered").unwrap();
    let failure = payload(rpc(5, "tools/call", &delegation));
    assert_eq!(
        failure.get("state").and_then(JsonValue::as_str),
        Some("FAILED")
    );
    assert!(
        failure.get("error").unwrap().as_str().unwrap().contains("CANDIDATE_INVALIDATED")
    );
    assert!(failure.get("candidate").is_none());
    drop(input);
    assert!(child.wait().unwrap().success());
    model.join().unwrap();
}
