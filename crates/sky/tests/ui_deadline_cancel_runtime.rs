// Sky by NEXCORE - Created by Teo
// SPDX-License-Identifier: MPL-2.0
// Synthetic adapters and loopback transport only; no browser, desktop or model calls.
use sky::{
    json::{self, JsonValue as J},
    model_client::Deadline,
    ui_guard::{self, Adapter, OperatorGrant, Snapshot, UiKind, UiTools},
};
use std::{
    io::{Read, Write},
    net::TcpListener,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}
fn kind_name(kind: UiKind) -> &'static str {
    match kind {
        UiKind::Browser => "browser",
        UiKind::Computer => "computer",
    }
}
fn destination(kind: UiKind) -> &'static str {
    match kind {
        UiKind::Browser => "https://example.test/start",
        UiKind::Computer => "test.window",
    }
}
fn grant(kind: UiKind) -> OperatorGrant {
    OperatorGrant::parse(
        &json::parse(&format!(
            r#"{{
        "kind":"{}","host":"test.host","surface":"test.surface",
        "destinations":["{}"],"actions":["click"],"marker":"done","expires_at":{}
    }}"#,
            kind_name(kind),
            destination(kind),
            now() + 300
        ))
        .unwrap(),
    )
    .unwrap()
}
fn observe_args() -> J {
    json::parse(r#"{"action":"observe","host":"test.host","surface":"test.surface"}"#).unwrap()
}
fn act_args(kind: UiKind) -> J {
    json::parse(&format!(
        r#"{{"action":"click","host":"test.host","surface":"test.surface",
        "revision":1,"ref":"button","destination":"{}"}}"#,
        destination(kind)
    ))
    .unwrap()
}
struct Fake {
    observations: usize,
    actions: Arc<AtomicUsize>,
    cancel_on_preobserve: Option<Arc<AtomicBool>>,
    pause_on_preobserve: Duration,
    cancel_on_act: Option<Arc<AtomicBool>>,
    wrong_postcondition: bool,
}
impl Adapter for Fake {
    fn observe(
        &mut self,
        kind: UiKind,
        host: &str,
        surface: &str,
    ) -> Result<Snapshot, &'static str> {
        self.observations += 1;
        if self.observations == 2 {
            thread::sleep(self.pause_on_preobserve);
            if let Some(cancel) = &self.cancel_on_preobserve {
                cancel.store(true, Ordering::Release);
            }
        }
        let acted = self.actions.load(Ordering::Acquire) != 0;
        Snapshot::new(
            kind,
            host,
            surface,
            destination(kind),
            if acted { 2 } else { 1 },
            if acted && !self.wrong_postcondition {
                "done"
            } else {
                "before"
            },
            &["button"],
        )
    }
    fn act(
        &mut self,
        _: UiKind,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
        _: Option<&str>,
    ) -> Result<bool, &'static str> {
        self.actions.fetch_add(1, Ordering::AcqRel);
        if let Some(cancel) = &self.cancel_on_act {
            cancel.store(true, Ordering::Release);
        }
        Ok(true)
    }
}
fn tools(
    kind: UiKind,
    cancel_on_preobserve: Option<Arc<AtomicBool>>,
    pause: Duration,
    cancel_on_act: Option<Arc<AtomicBool>>,
    wrong_postcondition: bool,
) -> (UiTools, Arc<AtomicUsize>) {
    let actions = Arc::new(AtomicUsize::new(0));
    let mut tools = UiTools::new();
    tools
        .attach(
            kind,
            grant(kind),
            Box::new(Fake {
                observations: 0,
                actions: actions.clone(),
                cancel_on_preobserve,
                pause_on_preobserve: pause,
                cancel_on_act,
                wrong_postcondition,
            }),
        )
        .unwrap();
    let observed = tools.dispatch("observe-1", kind, &observe_args(), now());
    assert_eq!(
        observed.get("code").and_then(J::as_str),
        Some("UI_OBSERVED")
    );
    (tools, actions)
}
fn assert_error(kind: UiKind, args: J, result: J, code: &str) {
    assert_eq!(result.get("code").and_then(J::as_str), Some(code));
    assert_eq!(result.get("ok"), Some(&J::Bool(false)));
    ui_guard::validate_tool_result("act-1", kind, &result).unwrap();
    let call = sky::stream_turn::ToolCall {
        index: 0,
        id: "act-1".into(),
        name: match kind {
            UiKind::Browser => "code_browser",
            UiKind::Computer => "code_computer",
        }
        .into(),
        arguments: args,
    };
    sky::model_tool_result::validate(&call, &result, &[], 128000).unwrap();
    sky::model_tool_result::project(&call, &result, &[], 128000).unwrap();
}

#[test]
fn cancellation_during_preobserve_never_reaches_act() {
    for kind in [UiKind::Browser, UiKind::Computer] {
        let cancel = Arc::new(AtomicBool::new(false));
        let (mut tools, actions) = tools(kind, Some(cancel.clone()), Duration::ZERO, None, false);
        let args = act_args(kind);
        let result =
            tools.dispatch_until("act-1", kind, &args, now(), &cancel, Deadline::Unlimited);
        assert_error(kind, args, result, "CANCELLED");
        assert_eq!(actions.load(Ordering::Acquire), 0);
    }
}

#[test]
fn deadline_during_preobserve_never_reaches_act() {
    for kind in [UiKind::Browser, UiKind::Computer] {
        let (mut tools, actions) = tools(kind, None, Duration::from_millis(35), None, false);
        let args = act_args(kind);
        let result = tools.dispatch_until(
            "act-1",
            kind,
            &args,
            now(),
            &AtomicBool::new(false),
            Deadline::At(Instant::now() + Duration::from_millis(15)),
        );
        assert_error(kind, args, result, "BUDGET_EXHAUSTED");
        assert_eq!(actions.load(Ordering::Acquire), 0);
    }
}

#[test]
fn cancelled_or_expired_entry_does_not_act() {
    for kind in [UiKind::Browser, UiKind::Computer] {
        for cancelled in [true, false] {
            let (mut tools, actions) = tools(kind, None, Duration::ZERO, None, false);
            let args = act_args(kind);
            let result = tools.dispatch_until(
                "act-1",
                kind,
                &args,
                now(),
                &AtomicBool::new(cancelled),
                if cancelled {
                    Deadline::Unlimited
                } else {
                    Deadline::At(Instant::now())
                },
            );
            assert_error(
                kind,
                args,
                result,
                if cancelled {
                    "CANCELLED"
                } else {
                    "BUDGET_EXHAUSTED"
                },
            );
            assert_eq!(actions.load(Ordering::Acquire), 0);
        }
    }
}

#[test]
fn cancellation_after_act_is_never_reported_verified_or_replayed() {
    let kind = UiKind::Browser;
    let cancel = Arc::new(AtomicBool::new(false));
    let (mut tools, actions) = tools(kind, None, Duration::ZERO, Some(cancel.clone()), false);
    let args = act_args(kind);
    let result = tools.dispatch_until("act-1", kind, &args, now(), &cancel, Deadline::Unlimited);
    assert_error(kind, args.clone(), result, "CANCELLED");
    assert_eq!(actions.load(Ordering::Acquire), 1);
    let result = tools.dispatch_until("act-1", kind, &args, now(), &cancel, Deadline::Unlimited);
    assert_error(kind, args, result, "CANCELLED");
    assert_eq!(actions.load(Ordering::Acquire), 1);
}

#[test]
fn active_budget_preserves_allowlist_and_postconditions() {
    for kind in [UiKind::Browser, UiKind::Computer] {
        for wrong_postcondition in [false, true] {
            let (mut tools, actions) = tools(kind, None, Duration::ZERO, None, wrong_postcondition);
            let args = act_args(kind);
            let result = tools.dispatch_until(
                "act-1",
                kind,
                &args,
                now(),
                &AtomicBool::new(false),
                Deadline::At(Instant::now() + Duration::from_secs(5)),
            );
            if wrong_postcondition {
                assert_error(kind, args, result, "UI_POSTCONDITION_UNVERIFIED");
            } else {
                assert_eq!(result.get("code").and_then(J::as_str), Some("UI_VERIFIED"));
                ui_guard::validate_tool_result("act-1", kind, &result).unwrap();
            }
            assert_eq!(actions.load(Ordering::Acquire), 1);
        }
        let (mut tools, actions) = tools(kind, None, Duration::ZERO, None, false);
        let mut args = act_args(kind);
        if let J::Object(fields) = &mut args {
            fields.iter_mut().find(|(key, _)| key == "ref").unwrap().1 =
                J::String("unlisted".into());
        }
        let result = tools.dispatch_until(
            "act-1",
            kind,
            &args,
            now(),
            &AtomicBool::new(false),
            Deadline::Unlimited,
        );
        assert_error(kind, args, result, "UI_DENIED");
        assert_eq!(actions.load(Ordering::Acquire), 0);
    }
}

fn read_request(stream: &mut std::net::TcpStream) -> Vec<u8> {
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut bytes = Vec::new();
    let mut chunk = [0; 1024];
    loop {
        let n = stream.read(&mut chunk).unwrap();
        assert_ne!(n, 0);
        bytes.extend_from_slice(&chunk[..n]);
        if let Some(pos) = bytes.windows(4).position(|part| part == b"\r\n\r\n") {
            let headers = std::str::from_utf8(&bytes[..pos]).unwrap();
            let len: usize = headers
                .lines()
                .find_map(|line| line.strip_prefix("Content-Length: "))
                .unwrap()
                .parse()
                .unwrap();
            if bytes.len() >= pos + 4 + len {
                return bytes;
            }
        }
    }
}

#[test]
fn stalled_loopback_read_stops_on_cancellation_and_closes_the_socket() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let cancel = Arc::new(AtomicBool::new(false));
    let server_cancel = cancel.clone();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        read_request(&mut stream);
        server_cancel.store(true, Ordering::Release);
        let mut one = [0];
        assert_eq!(stream.read(&mut one).unwrap(), 0);
    });
    let started = Instant::now();
    let result = ui_guard::local_ui_exchange_until(
        port,
        "synthetic_token_123",
        "{}",
        10000,
        now() + 300,
        &cancel,
        Deadline::Unlimited,
    );
    assert_eq!(result, Err("CANCELLED"));
    assert!(started.elapsed() < Duration::from_secs(1));
    server.join().unwrap();
}

#[test]
fn stalled_loopback_read_stops_on_original_deadline() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        read_request(&mut stream);
        let mut one = [0];
        assert_eq!(stream.read(&mut one).unwrap(), 0);
    });
    let started = Instant::now();
    let result = ui_guard::local_ui_exchange_until(
        port,
        "synthetic_token_123",
        "{}",
        10000,
        now() + 300,
        &AtomicBool::new(false),
        Deadline::At(started + Duration::from_millis(80)),
    );
    assert_eq!(result, Err("BUDGET_EXHAUSTED"));
    assert!(started.elapsed() < Duration::from_secs(1));
    server.join().unwrap();
}

#[test]
fn loopback_polling_accepts_delayed_success_without_resending_the_request() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        read_request(&mut stream);
        thread::sleep(Duration::from_millis(70));
        stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}").unwrap();
    });
    let result = ui_guard::local_ui_exchange_until(
        port,
        "synthetic_token_123",
        "{}",
        500,
        now() + 300,
        &AtomicBool::new(false),
        Deadline::At(Instant::now() + Duration::from_secs(2)),
    );
    assert_eq!(result, Ok(J::Object(vec![])));
    server.join().unwrap();
}

#[test]
fn bridge_dispatch_cancellation_during_preobserve_never_sends_act() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let cancel = Arc::new(AtomicBool::new(false));
    let server_cancel = cancel.clone();
    let server = thread::spawn(move || {
        let (mut first, _) = listener.accept().unwrap();
        let request = read_request(&mut first);
        assert!(
            std::str::from_utf8(&request)
                .unwrap()
                .contains("\"action\":\"observe\"")
        );
        let snapshot = r#"{"kind":"browser","host":"test.host","surface":"test.surface","destination":"https://example.test/start","revision":1,"marker":"before","refs":["button"]}"#;
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            snapshot.len(),
            snapshot
        );
        first.write_all(response.as_bytes()).unwrap();
        drop(first);
        let (mut preobserve, _) = listener.accept().unwrap();
        let request = read_request(&mut preobserve);
        assert!(
            std::str::from_utf8(&request)
                .unwrap()
                .contains("\"action\":\"observe\"")
        );
        server_cancel.store(true, Ordering::Release);
        let mut one = [0];
        assert_eq!(preobserve.read(&mut one).unwrap(), 0);
        listener.set_nonblocking(true).unwrap();
        assert!(
            matches!(listener.accept(), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock)
        );
    });
    let profile = ui_guard::UiBridgeProfile::parse(&json::parse(&format!(r#"{{
        "kind":"browser","host":"test.host","surface":"test.surface",
        "endpoint":"http://127.0.0.1:{port}/sky-ui","timeout_ms":10000,"auth_env":"SKY_UI_TOKEN",
        "grant":{{"kind":"browser","host":"test.host","surface":"test.surface",
        "destinations":["https://example.test/start"],"actions":["click"],"marker":"done","expires_at":{}}}
    }}"#, now() + 300)).unwrap()).unwrap();
    let (kind, grant, adapter) = profile.attach("synthetic_token_123").unwrap();
    let mut tools = UiTools::new();
    tools.attach(kind, grant, adapter).unwrap();
    assert_eq!(
        tools
            .dispatch_until(
                "observe-1",
                kind,
                &observe_args(),
                now(),
                &cancel,
                Deadline::Unlimited
            )
            .get("code")
            .and_then(J::as_str),
        Some("UI_OBSERVED")
    );
    let args = act_args(kind);
    let result = tools.dispatch_until(
        "act-1",
        kind,
        &args,
        now(),
        &cancel,
        Deadline::At(Instant::now() + Duration::from_secs(5)),
    );
    assert_error(kind, args, result, "CANCELLED");
    server.join().unwrap();
}

#[test]
fn profile_io_timeout_remains_a_ceiling_when_task_deadline_is_later() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        read_request(&mut stream);
        let mut one = [0];
        assert_eq!(stream.read(&mut one).unwrap(), 0);
    });
    let started = Instant::now();
    let result = ui_guard::local_ui_exchange_until(
        port,
        "synthetic_token_123",
        "{}",
        100,
        now() + 300,
        &AtomicBool::new(false),
        Deadline::At(started + Duration::from_secs(5)),
    );
    assert_eq!(result, Err("UI_BACKEND_UNAVAILABLE"));
    assert!(started.elapsed() < Duration::from_secs(1));
    server.join().unwrap();
}
