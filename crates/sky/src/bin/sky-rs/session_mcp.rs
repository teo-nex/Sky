//! Dynamic session scope. Each accepted request gets one immutable fixed
//! policy and one existing MCP job manager. Never delegate to unsandboxed host.
use super::{Opts, agent, selection, unique_id};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::thread;
use std::time::Duration;

const GUIDE: &str = "Delegate one task in the active project, with exact read/write/create paths and acceptance checks. Return the candidate for review; never apply it.";
const MAX_RPC: usize = 131072;

fn read(reader: &mut impl BufRead, max: usize) -> Result<Option<Value>, String> {
    let mut buf = Vec::new();
    reader
        .take(max as u64 + 1)
        .read_until(b'\n', &mut buf)
        .map_err(|_| "MCP read failed")?;
    if buf.is_empty() {
        return Ok(None);
    }
    if buf.len() > max || buf.last() != Some(&b'\n') {
        return Err("MCP framing limit".into());
    }
    serde_json::from_slice(&buf)
        .map(Some)
        .map_err(|_| "Invalid MCP JSON".into())
}

struct Connection {
    child: Child,
    stdin: Option<ChildStdin>,
    reader: BufReader<ChildStdout>,
    seq: u64,
}
impl Connection {
    fn start(reg: &sky::json::JsonValue) -> Result<Self, String> {
        let mut child = Command::new(std::env::current_exe().map_err(|e| e.to_string())?)
            .args([
                "serve",
                "--standalone",
                "--policy",
                super::util::get_str(reg, "policy").ok_or("Missing policy")?,
                "--policy-sha256",
                super::util::get_str(reg, "policy_sha256").ok_or("Missing policy digest")?,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|_| "Cannot start worker server")?;
        let stdin = child.stdin.take();
        let reader = BufReader::new(child.stdout.take().ok_or("Missing MCP pipe")?);
        let mut result = Self {
            child,
            stdin,
            reader,
            seq: 0,
        };
        result.rpc("initialize", json!({"protocolVersion":"2025-11-25"}))?;
        Ok(result)
    }
    fn rpc(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.seq += 1;
        let req = json!({"jsonrpc":"2.0","id":self.seq,"method":method,"params":params});
        let stdin = self.stdin.as_mut().ok_or("Closed MCP pipe")?;
        writeln!(stdin, "{req}")
            .and_then(|_| stdin.flush())
            .map_err(|_| "Lost MCP connection")?;
        let reply = read(&mut self.reader, 1_048_576)?.ok_or("Worker server stopped")?;
        if reply["id"] != self.seq || reply.get("result").is_none() {
            return Err("Invalid worker response".into());
        }
        Ok(reply["result"].clone())
    }
    fn tool(&mut self, name: &str, args: Value) -> Result<Value, String> {
        let msg = self.rpc("tools/call", json!({"name":name,"arguments":args}))?;
        let text = msg["content"][0]["text"]
            .as_str()
            .ok_or("Malformed worker response")?;
        if msg["isError"] != false {
            return Err(text.to_owned());
        }
        serde_json::from_str(text).map_err(|_| "Malformed worker payload".into())
    }
}
impl Drop for Connection {
    fn drop(&mut self) {
        drop(self.stdin.take());
        let _ = self.child.wait();
    }
}

fn tools() -> Value {
    let id = json!({"type":"string","pattern":"^[A-Za-z0-9_-]{1,64}$"});
    let paths = json!({"type":"array","items":{"type":"string"}});
    let mut out = vec![
        json!({"name":"sky_delegate","description":GUIDE,"inputSchema":{"type":"object","additionalProperties":false,
        "properties":{"request_id":id,"task":{"type":"string"},"project":{"type":"string"},"read":paths,"write":paths,
        "create":paths,"check_inputs":paths,"checks":paths},"required":["project","task","request_id","checks"]}}),
    ];
    for (name, description) in [
        ("sky_status", "Read current job state"),
        ("sky_result", "Read candidate and final receipt"),
        ("sky_cancel", "Cancel the job cooperatively"),
    ] {
        out.push(json!({"name":name,"description":description,"inputSchema":{"type":"object","properties":{"request_id":id},"required":["request_id"]}}));
    }
    json!({"tools":out})
}

fn scope(base: &Path, args: &Value) -> Result<Opts, String> {
    let raw = args["project"].as_str().ok_or("Missing project")?;
    let path = Path::new(raw);
    if !path.is_absolute() {
        return Err("Pass an absolute project directory".into());
    }
    let project = path.canonicalize().map_err(|_| "Missing project")?;
    let home =
        std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from);
    if project.parent().is_none()
        || home.and_then(|h| h.canonicalize().ok()) == Some(project.clone())
        || project.starts_with(base)
        || base.starts_with(&project)
    {
        return Err("Choose a dedicated project outside the installation".into());
    }
    let engine = super::engine::resolve(None, super::engine::installed(base).as_deref())?;
    let mut opts = Opts::default();
    opts.flags.insert("scoped".into());
    for (k, v) in [
        ("project", project.to_str().ok_or("Non-Unicode project")?),
        ("engine", engine.name()),
        ("max-jobs", "1"),
        ("max-parallel", "1"),
    ] {
        opts.values.insert(k.into(), vec![v.into()]);
    }
    opts.values
        .insert("session-identity".into(), vec![unique_id()]);
    if args.as_object().is_none_or(|m| {
        m.keys().any(|k| {
            !matches!(
                k.as_str(),
                "project"
                    | "task"
                    | "request_id"
                    | "checks"
                    | "read"
                    | "write"
                    | "create"
                    | "check_inputs"
            )
        })
    }) {
        return Err("Unexpected delegation fields".into());
    }
    for (field, flag, max) in [
        ("checks", "check", 16),
        ("read", "read", 2048),
        ("write", "write", 64),
        ("create", "create", 64),
        ("check_inputs", "check-input", 2048),
    ] {
        if let Some(value) = args.get(field) {
            let rows = value
                .as_array()
                .filter(|a| a.len() <= max)
                .ok_or("Invalid scope list")?;
            let mut names = Vec::new();
            for row in rows {
                let name = row.as_str().ok_or("Invalid scope value")?;
                if matches!(flag, "write" | "create")
                    && name.split('/').any(|p| {
                        matches!(
                            p.to_ascii_lowercase().as_str(),
                            "agents.md" | ".codex" | ".sky-agent"
                        )
                    })
                {
                    return Err("Delegation cannot change agent settings".into());
                }
                names.push(name.into());
            }
            opts.values.insert(flag.into(), names);
        }
    }
    Ok(opts)
}

struct Job {
    args: Value,
    connection: Arc<Mutex<Connection>>,
    active: Arc<AtomicBool>,
}
fn send(id: &Value, result: Value) {
    let mut out = io::stdout().lock();
    let _ = writeln!(out, "{}", json!({"jsonrpc":"2.0","id":id,"result":result}));
    let _ = out.flush();
}
fn content(result: Result<Value, String>) -> Value {
    match result {
        Ok(v) => json!({"content":[{"type":"text","text":v.to_string()}],"isError":false}),
        Err(e) => json!({"content":[{"type":"text","text":e}],"isError":true}),
    }
}
pub fn serve(base: &Path) -> Result<i32, String> {
    let base = base.canonicalize().map_err(|_| "Missing installation")?;
    let mut reader = io::stdin().lock();
    let mut initialized = false;
    let mut jobs = BTreeMap::<String, Job>::new();
    let mut waiters = Vec::new();
    let closed = Arc::new(AtomicBool::new(false));
    let outcome = (|| -> Result<(), String> {
        while let Some(req) = read(&mut reader, MAX_RPC)? {
            let Some(id) = req.get("id") else { continue };
            let params = &req["params"];
            match req["method"].as_str() {
                Some("initialize") => {
                    initialized = true;
                    send(
                        id,
                        json!({"serverInfo":{"name":"sky","version":super::VERSION},"protocolVersion":"2025-11-25","capabilities":{"tools":{}},"instructions":GUIDE}),
                    );
                }
                Some("ping") if initialized => send(id, json!({})),
                Some("tools/list") if initialized => send(id, tools()),
                Some("tools/call") if initialized => {
                    let action = (|| -> Result<Option<Value>, String> {
                        let name = params["name"].as_str().ok_or("Missing tool name")?;
                        let args = &params["arguments"];
                        let ident = args["request_id"]
                            .as_str()
                            .filter(|s| {
                                !s.is_empty()
                                    && s.len() <= 64
                                    && s.bytes()
                                        .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
                            })
                            .ok_or("Invalid request ID")?;
                        if name != "sky_delegate" {
                            if !matches!(name, "sky_result" | "sky_status" | "sky_cancel") {
                                return Err("Unknown tool".into());
                            }
                            let job = jobs.get(ident).ok_or("Unknown request ID")?;
                            return job
                                .connection
                                .lock()
                                .map_err(|_| "Worker stopped")?
                                .tool(name, args.clone())
                                .map(Some);
                        }
                        let task = args["task"].as_str().ok_or("Missing task")?;
                        selection::validate_task(task)?;
                        if let Some(job) = jobs.get(ident) {
                            if job.args != *args {
                                return Err("Request ID reused with different scope or task".into());
                            }
                            return job
                                .connection
                                .lock()
                                .map_err(|_| "Worker stopped")?
                                .tool("sky_result", json!({"request_id":ident}))
                                .map(Some);
                        }
                        if jobs.len() >= 64
                            || jobs.values().any(|j| j.active.load(Ordering::Acquire))
                        {
                            return Err("Session job budget exhausted".into());
                        }
                        let reg = agent::init(&base, &scope(&base, args)?)?;
                        let mut conn = Connection::start(&reg)?;
                        conn.tool("sky_submit", json!({"request_id":ident,"task":task}))?;
                        let conn = Arc::new(Mutex::new(conn));
                        let active = Arc::new(AtomicBool::new(true));
                        jobs.insert(
                            ident.into(),
                            Job {
                                args: args.clone(),
                                connection: conn.clone(),
                                active: active.clone(),
                            },
                        );
                        let (id, ident, closed) = (id.clone(), ident.to_owned(), closed.clone());
                        waiters.push(thread::spawn(move || {
                            let result = loop {
                                let result = conn
                                    .lock()
                                    .map_err(|_| "Worker stopped".to_owned())
                                    .and_then(|mut c| {
                                        c.tool("sky_result", json!({"request_id":ident}))
                                    });
                                match result {
                                    Ok(r)
                                        if r["state"] == "RUNNING"
                                            && !closed.load(Ordering::Acquire) =>
                                    {
                                        thread::sleep(Duration::from_millis(250))
                                    }
                                    other => break other,
                                }
                            };
                            active.store(false, Ordering::Release);
                            send(&id, content(result));
                        }));
                        Ok(None)
                    })();
                    match action {
                        Ok(None) => {}
                        Ok(Some(v)) => send(id, content(Ok(v))),
                        Err(e) => send(id, content(Err(e))),
                    }
                }
                _ => {
                    let mut out = io::stdout().lock();
                    let _ = writeln!(
                        out,
                        "{}",
                        json!({"jsonrpc":"2.0","id":id,"error":{"code":-32600,"message":"Invalid request or missing initialization"}})
                    );
                }
            }
        }
        Ok(())
    })();
    closed.store(true, Ordering::Release);
    for (ident, job) in &jobs {
        if job.active.load(Ordering::Acquire) {
            if let Ok(mut conn) = job.connection.lock() {
                let _ = conn.tool("sky_cancel", json!({"request_id":ident}));
            }
        }
    }
    for thread in waiters {
        let _ = thread.join();
    }
    outcome.map(|_| 0)
}
