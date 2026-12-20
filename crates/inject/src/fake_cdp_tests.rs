//! End-to-end tests against a scripted fake DevTools endpoint (HTTP /json/list +
//! WebSocket pages on one loopback port), standing in for Codex.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tungstenite::Message;

use super::*;

const UI: &str = "/*UI_SCRIPT_MARKER*/ ({installed: true})";
const SELECT: &str = "// comment line\n(function selectCurrentCodexThread(d) { return d; })";
const THREAD: &str = "aaaaaaaa-1111-2222-3333-444444444444";

#[derive(Default)]
struct PageState {
    /// One line per notable call, in order.
    log: Vec<String>,
    heartbeat: Option<(u32, Instant)>,
    stage: u32,
}

struct FakeCdp {
    port: u16,
    state: Arc<Mutex<PageState>>,
    stop: Arc<AtomicBool>,
    accept: Option<thread::JoinHandle<()>>,
}

impl FakeCdp {
    fn start() -> FakeCdp {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = Arc::new(Mutex::new(PageState::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let (st, sp) = (state.clone(), stop.clone());
        let accept = thread::spawn(move || {
            for stream in listener.incoming() {
                if sp.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(stream) = stream else { continue };
                let (st, sp) = (st.clone(), sp.clone());
                thread::spawn(move || serve(stream, port, st, sp));
            }
        });
        FakeCdp {
            port,
            state,
            stop,
            accept: Some(accept),
        }
    }

    fn log(&self) -> Vec<String> {
        self.state.lock().unwrap().log.clone()
    }

    fn wait_for(&self, what: &str, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if self.log().iter().any(|l| l == what) {
                return true;
            }
            thread::sleep(Duration::from_millis(20));
        }
        false
    }

    fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(("127.0.0.1", self.port)); // wake accept()
        if let Some(handle) = self.accept.take() {
            handle.join().unwrap();
        }
    }
}

impl Drop for FakeCdp {
    fn drop(&mut self) {
        self.stop();
    }
}

fn serve(mut stream: TcpStream, port: u16, state: Arc<Mutex<PageState>>, stop: Arc<AtomicBool>) {
    let mut head = [0u8; 2048];
    let n = loop {
        let n = stream.peek(&mut head).unwrap_or(0);
        if n == 0 || head[..n].windows(4).any(|w| w == b"\r\n\r\n") {
            break n;
        }
        thread::sleep(Duration::from_millis(5));
    };
    let request = String::from_utf8_lossy(&head[..n]).to_string();
    if request.starts_with("GET /json/list ") {
        let _ = stream.read(&mut head);
        let body = json!([
            {"id": "T1", "type": "page", "url": "app://-/index.html", "webSocketDebuggerUrl": format!("ws://127.0.0.1:{port}/devtools/page/T1")},
            {"id": "T2", "type": "page", "url": "app://-/index.html?initialRoute=/settings", "webSocketDebuggerUrl": format!("ws://127.0.0.1:{port}/devtools/page/T2")},
            {"id": "T3", "type": "page", "url": "app://-/index.html", "webSocketDebuggerUrl": "ws://evil.example:80/devtools/page/T3"}
        ])
        .to_string();
        let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json; charset=UTF-8\r\nContent-Length: {}\r\n\r\n{body}", body.len());
        let _ = stream.write_all(reply.as_bytes());
        return;
    }
    let path = request.split_whitespace().nth(1).unwrap_or("").to_string();
    state.lock().unwrap().log.push(format!("connect {path}"));
    let Ok(mut ws) = tungstenite::accept(stream) else {
        return;
    };
    ws.get_ref()
        .set_read_timeout(Some(Duration::from_millis(50)))
        .unwrap();
    loop {
        if stop.load(Ordering::SeqCst) {
            let _ = ws.close(None);
            let _ = ws.flush();
            return;
        }
        let message = match ws.read() {
            Ok(Message::Text(text)) => text.to_string(),
            Ok(Message::Close(_)) => {
                state.lock().unwrap().log.push("client close".into());
                let _ = ws.flush();
                return;
            }
            Ok(_) => continue,
            Err(tungstenite::Error::Io(e))
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                continue
            }
            Err(_) => return,
        };
        let request: Value = serde_json::from_str(&message).unwrap();
        let (reply, events) = respond(&request, &state);
        ws.send(Message::text(
            json!({"id": request["id"], "result": reply}).to_string(),
        ))
        .unwrap();
        for event in events {
            ws.send(Message::text(event.to_string())).unwrap();
        }
    }
}

fn value(v: Value) -> Value {
    json!({"result": {"type": "object", "value": v}})
}

/// Script one CDP command; returns the result plus events to emit afterwards.
fn respond(request: &Value, state: &Mutex<PageState>) -> (Value, Vec<Value>) {
    let mut s = state.lock().unwrap();
    let method = request["method"].as_str().unwrap();
    if method != "Runtime.evaluate" {
        let name = request["params"]["name"]
            .as_str()
            .map(|n| format!(" {n}"))
            .unwrap_or_default();
        s.log.push(format!("{method}{name}"));
        return (json!({}), vec![]);
    }
    let expression = request["params"]["expression"].as_str().unwrap();
    if let Some(settings) =
        expression.strip_prefix(r#"window["__CODEX_USAGE_MONITOR_PERSISTED_SETTINGS__"]="#)
    {
        s.log.push(format!("persisted {settings}"));
        return (json!({"result": {"type": "undefined"}}), vec![]);
    }
    if expression == UI {
        s.log.push("ui".into());
        return (
            value(json!({"installed": true, "mode": "local-session"})),
            vec![],
        );
    }
    if expression.contains("selectCurrentCodexThread(document)") {
        assert!(
            expression.contains(SELECT),
            "selector script must be embedded verbatim"
        );
        s.log.push("select".into());
        return (
            value(json!({"threadId": THREAD, "auxiliaryConversationPresent": false})),
            vec![],
        );
    }
    if expression.contains("__CODEX_USAGE_MONITOR_BACKENDS__ ||=") {
        let pid: u32 = expression
            .split("pid: ")
            .nth(1)
            .unwrap()
            .split(',')
            .next()
            .unwrap()
            .parse()
            .unwrap();
        s.heartbeat = Some((pid, Instant::now()));
        if !s.log.iter().any(|l| l == "heartbeat") {
            s.log.push("heartbeat".into());
        }
        return (value(json!({"pid": pid, "phase": "connected"})), vec![]);
    }
    if expression.contains("backendRunning") {
        let expected = expression
            .split("const expectedPid = ")
            .nth(1)
            .unwrap()
            .split(';')
            .next()
            .unwrap();
        let running = s.heartbeat.is_some_and(|(pid, at)| {
            (expected == "null" || expected == pid.to_string())
                && at.elapsed() <= Duration::from_secs(15)
        });
        s.log.push(format!("verify {expected} {running}"));
        return (
            value(json!({"backendRunning": running, "installed": true})),
            vec![],
        );
    }
    if expression.contains("?.cleanup?.()") {
        s.log.push("cleanup".into());
        return (value(json!(true)), vec![]);
    }
    if let Some(rest) = expression
        .strip_prefix(r#"(()=>window["__CODEX_USAGE_MONITOR_STATE__"]?.updateSettings?.("#)
    {
        s.log.push(format!(
            "updateSettings {}",
            rest.trim_end_matches("||false)()").trim_end_matches(')')
        ));
        let events = if s.stage == 1 {
            s.stage = 2;
            vec![
                json!({"method": "Runtime.bindingCalled", "params": {"name": "__codexUsageMonitorRefreshNow", "payload": "send", "executionContextId": 1}}),
                json!({"method": "Runtime.consoleAPICalled", "params": {"type": "log"}}),
                json!({"method": "Page.loadEventFired", "params": {"timestamp": 1.0}}),
            ]
        } else {
            vec![]
        };
        return (value(json!(true)), events);
    }
    if let Some(rest) =
        expression.strip_prefix(r#"window["__CODEX_USAGE_MONITOR_STATE__"]?.updateUsage?.("#)
    {
        let view: Value = serde_json::from_str(rest.strip_suffix(')').unwrap()).unwrap();
        s.log.push(format!(
            "updateUsage {}",
            view["currentThreadId"].as_str().unwrap_or("null")
        ));
        let events = if s.stage == 0 {
            s.stage = 1;
            vec![
                // Oversized and malformed payloads are ignored; the valid one is saved.
                json!({"method": "Runtime.bindingCalled", "params": {"name": "__codexUsageMonitorSaveSettings", "payload": "x".repeat(5000)}}),
                json!({"method": "Runtime.bindingCalled", "params": {"name": "__codexUsageMonitorSaveSettings", "payload": "{bad"}}),
                json!({"method": "Runtime.bindingCalled", "params": {"name": "__codexUsageMonitorSaveSettings", "payload": "{\"layout\":\"terminal\",\"theme\":\"olive\"}"}}),
            ]
        } else {
            vec![]
        };
        return (value(json!(true)), events);
    }
    s.log.push(format!("unexpected {expression}"));
    (value(Value::Null), vec![])
}

#[derive(Default)]
struct FakeUsage {
    calls: Arc<Mutex<Vec<String>>>,
}

impl UsageSource for FakeUsage {
    fn set_visible_thread_ids(&mut self, ids: &[String]) {
        self.calls
            .lock()
            .unwrap()
            .push(format!("visible {}", ids.join(",")));
    }
    fn request_immediate_scan(&mut self) {
        self.calls.lock().unwrap().push("immediate".into());
    }
    fn refresh(&mut self) -> bool {
        self.calls.lock().unwrap().push("refresh".into());
        true
    }
    fn thread_view(&self, thread_id: Option<&str>) -> Value {
        json!({"currentThreadId": thread_id, "tokenDetails": null, "status": "idle"})
    }
    fn next_scan_delay(&self) -> Duration {
        Duration::from_millis(750)
    }
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("cum-inject-fake-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir.join("ui-settings.json")
}

#[test]
fn watch_attaches_injects_syncs_and_handles_events() {
    let mut fake = FakeCdp::start();
    let port = fake.port;
    let settings = scratch("watch");
    let calls = Arc::new(Mutex::new(Vec::new()));
    let usage_calls = calls.clone();
    let settings_for_daemon = settings.clone();
    let started = Instant::now();
    let daemon = thread::spawn(move || {
        let mut usage = FakeUsage { calls: usage_calls };
        let payload = Payload {
            ui_script: UI,
            select_thread_script: SELECT,
        };
        watch_with_grace(
            port,
            &payload,
            &mut usage,
            &settings_for_daemon,
            Duration::from_millis(1500),
        )
    });

    // Reload re-injection is the last scripted step.
    let reinjected = (0..400).any(|_| {
        thread::sleep(Duration::from_millis(25));
        fake.log().iter().filter(|l| *l == "ui").count() >= 2
    });
    assert!(reinjected, "log: {:#?}", fake.log());
    assert!(verify(
        port,
        Some(std::process::id()),
        Duration::from_secs(5)
    ));
    assert!(!verify(
        port,
        Some(std::process::id() + 1),
        Duration::from_millis(700)
    ));
    assert!(fake.wait_for(
        &format!("verify {} true", std::process::id()),
        Duration::from_secs(1)
    ));

    fake.stop();
    let result = daemon.join().unwrap();
    assert_eq!(result, Ok(()));
    let elapsed = started.elapsed();
    let log = fake.log();
    let calls = calls.lock().unwrap().clone();
    eprintln!("fake log: {log:#?}\nusage calls: {calls:?}\nwatch ran {elapsed:?}");

    // Only the main target is attached (the initialRoute and foreign-socket ones are skipped).
    assert!(log.iter().all(|l| !l.contains("/T2") && !l.contains("/T3")));
    let expected_prefix = [
        "connect /devtools/page/T1",
        "Runtime.enable",
        "Page.enable",
        "Runtime.addBinding __codexUsageMonitorSaveSettings",
        "Runtime.addBinding __codexUsageMonitorRefreshNow",
        "persisted null",
        "ui",
        "select",
    ];
    assert_eq!(&log[..expected_prefix.len()], &expected_prefix);
    let pos = |what: &str| {
        log.iter()
            .position(|l| l == what)
            .unwrap_or_else(|| panic!("missing {what}: {log:#?}"))
    };
    assert!(pos("heartbeat") > pos("select"));
    assert!(pos(&format!("updateUsage {THREAD}")) > pos("select"));
    // Settings binding: saved once and broadcast with the normalized value.
    let olive = r#"{"schemaVersion":2,"layout":"terminal","theme":"olive"}"#;
    assert_eq!(
        log.iter()
            .filter(|l| l.starts_with("updateSettings"))
            .count(),
        1
    );
    assert_eq!(
        log[pos(&format!("updateSettings {olive}"))],
        format!("updateSettings {olive}")
    );
    assert_eq!(
        std::fs::read_to_string(&settings).unwrap(),
        format!("{olive}\n")
    );
    // Reload: persisted settings now carry the saved theme, then the UI again.
    let reload = pos(&format!("persisted {olive}"));
    assert_eq!(log[reload + 1], "ui");
    assert!(!log.iter().any(|l| l.starts_with("unexpected")));
    // Usage: initial refresh, visible thread set, immediate scan after the first selection.
    assert_eq!(calls.first().map(String::as_str), Some("refresh"));
    assert!(calls.contains(&format!("visible {THREAD}")));
    assert!(
        calls.iter().filter(|c| *c == "immediate").count() >= 2,
        "thread change + refresh hint"
    );
    // Exit after the endpoint vanished (1.5 s grace in this test).
    assert!(elapsed < Duration::from_secs(30));
    let _ = std::fs::remove_dir_all(settings.parent().unwrap());
}

#[test]
fn one_shot_modes() {
    let fake = FakeCdp::start();
    let payload = Payload {
        ui_script: UI,
        select_thread_script: SELECT,
    };
    let settings = scratch("once");
    assert_eq!(inject_once(fake.port, &payload, &settings), Ok(1));
    assert_eq!(remove(fake.port), Ok(1));
    // No heartbeat was ever written.
    assert!(!verify(fake.port, None, Duration::from_millis(400)));
    let log = fake.log();
    assert!(log.contains(&"persisted null".to_string()));
    assert!(log.contains(&"ui".to_string()));
    assert!(log.contains(&"cleanup".to_string()));
    assert!(log.contains(&"verify null false".to_string()));
    assert!(
        log.contains(&"client close".to_string()),
        "sessions close politely: {log:#?}"
    );
}

#[test]
fn unreachable_endpoint() {
    // Bind then drop to get a port nothing listens on.
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let started = Instant::now();
    assert!(!verify(port, None, Duration::from_millis(500)));
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(remove(port).is_err());
}
