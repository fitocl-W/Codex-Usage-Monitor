//! CDP over a loopback WebSocket without an async runtime (port of CdpSession).
//!
//! Each session has a reader thread that blocks on the socket and forwards command
//! responses and the few events we use to one shared channel (the `Hub`). Commands
//! are written from the calling thread through a second, write-only WebSocket on a
//! clone of the same TCP socket, so nothing polls.

use std::collections::VecDeque;
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tungstenite::protocol::Role;
use tungstenite::{Message, WebSocket};

use crate::targets::{connect_loopback, valid_debugger_socket, Target};

/// Default per-command timeout (CdpSession commandTimeoutMs in watch mode).
pub const COMMAND_TIMEOUT: Duration = Duration::from_millis(10_000);

/// Events forwarded to the hub; everything else (console, contexts…) is dropped in the reader.
const FORWARDED_EVENTS: [&str; 2] = ["Runtime.bindingCalled", "Page.loadEventFired"];

pub enum Incoming {
    Response {
        id: u64,
        result: Result<Value, String>,
    },
    Event {
        method: String,
        params: Value,
    },
    Closed,
}

/// A CDP event waiting to be handled, tagged with its session key.
pub struct PendingEvent {
    pub key: u64,
    pub method: String,
    pub params: Value,
}

/// The shared inbox of all sessions.
pub struct Hub {
    tx: Sender<(u64, Incoming)>,
    rx: Receiver<(u64, Incoming)>,
    /// Events that arrived while waiting for a command response.
    pub backlog: VecDeque<PendingEvent>,
    keep_events: bool,
    next_key: u64,
}

impl Hub {
    /// `keep_events = false` drops events (one-shot modes).
    pub fn new(keep_events: bool) -> Hub {
        let (tx, rx) = mpsc::channel();
        Hub {
            tx,
            rx,
            backlog: VecDeque::new(),
            keep_events,
            next_key: 1,
        }
    }

    /// Wait up to `timeout` for one message and queue it if it is an event.
    /// Returns false on timeout.
    pub fn pump(&mut self, timeout: Duration) -> bool {
        match self.rx.recv_timeout(timeout) {
            Ok((key, message)) => {
                self.stash(key, message);
                true
            }
            Err(_) => false,
        }
    }

    fn stash(&mut self, key: u64, message: Incoming) {
        if let Incoming::Event { method, params } = message {
            if self.keep_events {
                self.backlog.push_back(PendingEvent {
                    key,
                    method,
                    params,
                });
            }
        }
        // Stale responses (timed-out commands) and Closed notices of other sessions
        // need nothing here: each session also carries its own closed flag.
    }

    /// Open a session to `target` (CdpSession.open: connect, Runtime.enable, Page.enable).
    pub fn open(&mut self, target: &Target, timeout: Duration) -> Result<Session, String> {
        let endpoint = valid_debugger_socket(&target.ws_url, target.port)
            .ok_or_else(|| "Invalid CDP WebSocket URL".to_string())?;
        let deadline = Instant::now() + timeout;
        let open_timeout = || {
            format!(
                "CDP WebSocket open timed out after {} ms",
                timeout.as_millis()
            )
        };
        let stream =
            connect_loopback(&endpoint.host, endpoint.port, deadline).map_err(|e| {
                match e.kind() {
                    std::io::ErrorKind::TimedOut => open_timeout(),
                    _ => format!("CDP WebSocket open failed: {e}"),
                }
            })?;
        let _ = stream.set_nodelay(true);
        let remaining = deadline
            .saturating_duration_since(Instant::now())
            .max(Duration::from_millis(1));
        stream
            .set_read_timeout(Some(remaining))
            .map_err(|e| e.to_string())?;
        stream
            .set_write_timeout(Some(remaining))
            .map_err(|e| e.to_string())?;
        let (reader, _) =
            tungstenite::client::client(target.ws_url.as_str(), stream).map_err(|e| {
                let text = e.to_string();
                if text.contains("timed out") || text.contains("10060") {
                    open_timeout()
                } else {
                    format!("CDP WebSocket open failed: {text}")
                }
            })?;
        let socket = reader.get_ref();
        socket.set_read_timeout(None).map_err(|e| e.to_string())?;
        socket
            .set_write_timeout(Some(timeout))
            .map_err(|e| e.to_string())?;
        let write_socket = socket.try_clone().map_err(|e| e.to_string())?;
        let shutdown_socket = socket.try_clone().map_err(|e| e.to_string())?;
        let writer = WebSocket::from_raw_socket(write_socket, Role::Client, None);

        let key = self.next_key;
        self.next_key += 1;
        let closed = Arc::new(AtomicBool::new(false));
        let reader_done = Arc::new(AtomicBool::new(false));
        let tx = self.tx.clone();
        let (closed_flag, done_flag) = (closed.clone(), reader_done.clone());
        std::thread::Builder::new()
            .name("cdp-reader".into())
            .spawn(move || read_loop(reader, key, tx, closed_flag, done_flag))
            .map_err(|e| e.to_string())?;

        let mut session = Session {
            key,
            target_id: target.id.clone(),
            writer,
            socket: shutdown_socket,
            next_id: 1,
            closed,
            reader_done,
            timeout,
        };
        self.send(&mut session, "Runtime.enable", json!({}))?;
        self.send(&mut session, "Page.enable", json!({}))?;
        Ok(session)
    }

    /// CdpSession.send with the session's default timeout.
    pub fn send(
        &mut self,
        session: &mut Session,
        method: &str,
        params: Value,
    ) -> Result<Value, String> {
        let timeout = session.timeout;
        self.send_with_timeout(session, method, params, timeout)
    }

    pub fn send_with_timeout(
        &mut self,
        session: &mut Session,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, String> {
        if session.is_closed() {
            return Err("CDP session is closed".into());
        }
        let id = session.next_id;
        session.next_id += 1;
        let text = json!({"id": id, "method": method, "params": params}).to_string();
        if let Err(e) = session.writer.send(Message::text(text)) {
            // A failed or partial write leaves the stream unusable.
            session.mark_closed();
            return Err(e.to_string());
        }
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(format!(
                    "{method} timed out after {} ms",
                    timeout.as_millis()
                ));
            }
            match self.rx.recv_timeout(remaining) {
                Ok((key, Incoming::Response { id: got, result }))
                    if key == session.key && got == id =>
                {
                    return result
                }
                Ok((key, Incoming::Closed)) if key == session.key => {
                    return Err("CDP socket closed".into())
                }
                Ok((key, message)) => self.stash(key, message),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Err("CDP socket closed".into()),
            }
        }
    }

    /// CdpSession.evaluate: awaitPromise + returnByValue; exceptions become errors.
    pub fn evaluate(&mut self, session: &mut Session, expression: &str) -> Result<Value, String> {
        let timeout = session.timeout;
        self.evaluate_with_timeout(session, expression, timeout)
    }

    pub fn evaluate_with_timeout(
        &mut self,
        session: &mut Session,
        expression: &str,
        timeout: Duration,
    ) -> Result<Value, String> {
        let params = json!({
            "expression": expression,
            "awaitPromise": true,
            "returnByValue": true,
            "userGesture": false,
        });
        let result = self.send_with_timeout(session, "Runtime.evaluate", params, timeout)?;
        evaluation_value(result)
    }
}

/// Extract `result.value`, or the renderer exception as an error.
pub fn evaluation_value(mut result: Value) -> Result<Value, String> {
    if let Some(details) = result.get("exceptionDetails").filter(|d| !d.is_null()) {
        let detail = details
            .pointer("/exception/description")
            .filter(|v| !v.is_null())
            .or_else(|| details.get("text"))
            .map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_string))
            .unwrap_or_else(|| "undefined".into());
        return Err(format!("Renderer evaluation failed: {detail}"));
    }
    Ok(result
        .pointer_mut("/result/value")
        .map(Value::take)
        .unwrap_or(Value::Null))
}

/// One CDP connection. Dropping it closes the socket.
pub struct Session {
    pub key: u64,
    pub target_id: String,
    writer: WebSocket<TcpStream>,
    socket: TcpStream,
    next_id: u64,
    closed: Arc<AtomicBool>,
    reader_done: Arc<AtomicBool>,
    timeout: Duration,
}

impl Session {
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    fn mark_closed(&self) {
        self.closed.store(true, Ordering::SeqCst);
    }

    /// CdpSession.close: send a close frame, give the peer up to 500 ms, then drop the socket.
    pub fn close(&mut self) {
        if !self.reader_done.load(Ordering::SeqCst) {
            if !self.is_closed()
                && self
                    .writer
                    .close(None)
                    .and_then(|_| self.writer.flush())
                    .is_ok()
            {
                let _ = self.socket.shutdown(Shutdown::Write);
                let deadline = Instant::now() + Duration::from_millis(500);
                while !self.reader_done.load(Ordering::SeqCst) && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
            let _ = self.socket.shutdown(Shutdown::Both);
        }
        self.mark_closed();
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if !self.reader_done.load(Ordering::SeqCst) {
            let _ = self.socket.shutdown(Shutdown::Both);
        }
        self.mark_closed();
    }
}

fn read_loop(
    mut socket: WebSocket<TcpStream>,
    key: u64,
    tx: Sender<(u64, Incoming)>,
    closed: Arc<AtomicBool>,
    done: Arc<AtomicBool>,
) {
    loop {
        let message = match socket.read() {
            Ok(message) => message,
            Err(_) => break,
        };
        let text = match &message {
            Message::Text(text) => text.as_str(),
            Message::Binary(bytes) => match std::str::from_utf8(bytes) {
                Ok(text) => text,
                Err(_) => continue,
            },
            _ => continue,
        };
        let Some(incoming) = parse_incoming(text) else {
            continue;
        };
        if tx.send((key, incoming)).is_err() {
            break;
        }
    }
    closed.store(true, Ordering::SeqCst);
    let _ = tx.send((key, Incoming::Closed));
    done.store(true, Ordering::SeqCst);
}

/// CdpSession.onMessage: responses by `id`, otherwise events by `method`.
pub fn parse_incoming(text: &str) -> Option<Incoming> {
    let mut message: Value = serde_json::from_str(text).ok()?;
    let id = message
        .get("id")
        .and_then(Value::as_u64)
        .filter(|id| *id != 0);
    if let Some(id) = id {
        let result = match message.get("error").filter(|e| !e.is_null()) {
            Some(error) => {
                let text = |v: Option<&Value>| match v {
                    Some(Value::String(s)) => s.clone(),
                    Some(other) => other.to_string(),
                    None => "undefined".into(),
                };
                Err(format!(
                    "{} ({})",
                    text(error.get("message")),
                    text(error.get("code"))
                ))
            }
            None => Ok(message
                .get_mut("result")
                .map(Value::take)
                .unwrap_or(Value::Null)),
        };
        return Some(Incoming::Response { id, result });
    }
    let method = message.get("method")?.as_str()?.to_string();
    if !FORWARDED_EVENTS.contains(&method.as_str()) {
        return None;
    }
    let params = message
        .get_mut("params")
        .map(Value::take)
        .filter(|p| !p.is_null())
        .unwrap_or_else(|| json!({}));
    Some(Incoming::Event { method, params })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incoming_parsing() {
        match parse_incoming(r#"{"id":3,"result":{"x":1}}"#) {
            Some(Incoming::Response {
                id: 3,
                result: Ok(v),
            }) => assert_eq!(v, json!({"x": 1})),
            _ => panic!(),
        }
        match parse_incoming(r#"{"id":4,"error":{"code":-32000,"message":"No target"}}"#) {
            Some(Incoming::Response {
                id: 4,
                result: Err(e),
            }) => assert_eq!(e, "No target (-32000)"),
            _ => panic!(),
        }
        match parse_incoming(
            r#"{"method":"Runtime.bindingCalled","params":{"name":"n","payload":"p"}}"#,
        ) {
            Some(Incoming::Event { method, params }) => {
                assert_eq!(method, "Runtime.bindingCalled");
                assert_eq!(params["payload"], "p");
            }
            _ => panic!(),
        }
        assert!(parse_incoming(r#"{"method":"Runtime.consoleAPICalled","params":{}}"#).is_none());
        assert!(parse_incoming("not json").is_none());
    }

    #[test]
    fn evaluation_results() {
        assert_eq!(
            evaluation_value(json!({"result": {"type": "number", "value": 5}})).unwrap(),
            json!(5)
        );
        assert_eq!(
            evaluation_value(json!({"result": {"type": "undefined"}})).unwrap(),
            Value::Null
        );
        let err = evaluation_value(
            json!({"result": {}, "exceptionDetails": {"text": "Uncaught", "exception": {"description": "TypeError: x"}}}),
        );
        assert_eq!(err.unwrap_err(), "Renderer evaluation failed: TypeError: x");
        let err = evaluation_value(json!({"result": {}, "exceptionDetails": {"text": "Uncaught"}}));
        assert_eq!(err.unwrap_err(), "Renderer evaluation failed: Uncaught");
    }
}
