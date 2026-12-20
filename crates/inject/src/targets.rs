//! DevTools target discovery and filtering (getTargetStatus, isValidDebuggerSocket,
//! isMainCodexRendererTarget, nextEndpointLoss).

use std::io::{Read, Write};
use std::net::{Ipv6Addr, SocketAddr, TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

use serde_json::Value;

/// Sustained endpoint loss after which the watch ends (TARGET_ABSENCE_EXIT_MS).
pub const TARGET_ABSENCE_EXIT: Duration = Duration::from_millis(180_000);

/// A `page` target whose URL starts with `app://` and whose socket passed validation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub id: String,
    pub url: String,
    pub ws_url: String,
    /// The DevTools port the socket was validated against.
    pub port: u16,
}

/// Result of one /json/list probe.
#[derive(Debug, Default)]
pub struct TargetStatus {
    pub reachable: bool,
    pub targets: Vec<Target>,
}

/// Host and port of a validated `ws://` debugger URL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WsEndpoint {
    pub host: String,
    pub port: u16,
}

/// isValidDebuggerSocket: `ws:` on a loopback host and exactly `port`, no credentials.
/// Stricter than WHATWG URL parsing on exotic spellings (e.g. `127.1`), never looser.
pub fn valid_debugger_socket(value: &str, port: u16) -> Option<WsEndpoint> {
    let (scheme, rest) = value.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("ws") {
        return None;
    }
    let end = rest.find(['/', '\\', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    let host_port = match authority.rsplit_once('@') {
        Some((userinfo, host_port)) => {
            // Empty username and password (`ws://@h` or `ws://:@h`) are still "no credentials".
            if userinfo.split(':').any(|part| !part.is_empty()) {
                return None;
            }
            host_port
        }
        None => authority,
    };
    let (host, port_text) = if host_port.starts_with('[') {
        let close = host_port.find(']')?;
        let rest = &host_port[close + 1..];
        let port_text = match rest.strip_prefix(':') {
            Some(port_text) => port_text,
            None if rest.is_empty() => "",
            None => return None,
        };
        (&host_port[..=close], port_text)
    } else {
        match host_port.rsplit_once(':') {
            Some((h, p)) => (h, p),
            None => (host_port, ""),
        }
    };
    let host = host.to_ascii_lowercase();
    let host_ok = match host.as_str() {
        "127.0.0.1" | "localhost" => true,
        h if h.starts_with('[') && h.ends_with(']') => h[1..h.len() - 1]
            .parse::<Ipv6Addr>()
            .is_ok_and(|ip| ip == Ipv6Addr::LOCALHOST),
        _ => false,
    };
    if !host_ok || port_text.is_empty() || !port_text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let parsed: u32 = port_text.trim_start_matches('0').parse().unwrap_or(0);
    // URL drops the scheme default port (80), so Number(url.port) is 0 then.
    let effective = if parsed == 80 { 0 } else { parsed };
    if effective != u32::from(port) {
        return None;
    }
    let host = if host.starts_with('[') {
        "[::1]".to_string()
    } else {
        host
    };
    Some(WsEndpoint { host, port })
}

/// isMainCodexRendererTarget: `app:` URL, path `/index.html`, no `initialRoute` query key.
pub fn is_main_codex_renderer_target(url: &str) -> bool {
    let Some((scheme, rest)) = url.split_once(':') else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("app") {
        return false;
    }
    let rest = rest.split('#').next().unwrap_or("");
    let (before_query, query) = rest.split_once('?').unwrap_or((rest, ""));
    let path = match before_query.strip_prefix("//") {
        Some(after) => match after.find('/') {
            Some(i) => &after[i..],
            None => "",
        },
        None => before_query,
    };
    if path != "/index.html" {
        return false;
    }
    !query.split('&').any(|pair| {
        let key = pair.split('=').next().unwrap_or("");
        !pair.is_empty() && form_decode(key) == "initialRoute"
    })
}

fn form_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    let hex = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < bytes.len() => match (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                (Some(hi), Some(lo)) => {
                    out.push(hi << 4 | lo);
                    i += 2;
                }
                _ => out.push(b'%'),
            },
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// nextEndpointLoss: Some(since) while the endpoint is unreachable; exit after `grace`.
pub fn next_endpoint_loss(
    previous: Option<Instant>,
    reachable: bool,
    now: Instant,
    grace: Duration,
) -> (Option<Instant>, bool) {
    let missing_since = if reachable {
        None
    } else {
        Some(previous.unwrap_or(now))
    };
    let should_exit = missing_since.is_some_and(|since| now.duration_since(since) >= grace);
    (missing_since, should_exit)
}

/// Filter a parsed /json/list body like getTargetStatus.
pub fn filter_targets(list: &Value, port: u16) -> Option<Vec<Target>> {
    let items = list.as_array()?;
    Some(
        items
            .iter()
            .filter_map(|item| {
                if item.get("type").and_then(Value::as_str) != Some("page") {
                    return None;
                }
                let url = item.get("url").and_then(Value::as_str)?;
                if !url.starts_with("app://") {
                    return None;
                }
                let ws_url = item.get("webSocketDebuggerUrl").and_then(Value::as_str)?;
                valid_debugger_socket(ws_url, port)?;
                Some(Target {
                    id: item
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    url: url.to_string(),
                    ws_url: ws_url.to_string(),
                    port,
                })
            })
            .collect(),
    )
}

/// getTargetStatus: try 127.0.0.1, [::1], localhost with a 1 s budget each.
pub fn get_target_status(port: u16) -> TargetStatus {
    for host in ["127.0.0.1", "[::1]", "localhost"] {
        let Some(body) = http_get(host, port, "/json/list", Duration::from_millis(1000)) else {
            continue;
        };
        let Ok(list) = serde_json::from_slice::<Value>(&body) else {
            continue;
        };
        if let Some(targets) = filter_targets(&list, port) {
            return TargetStatus {
                reachable: true,
                targets,
            };
        }
    }
    TargetStatus::default()
}

/// Loopback socket addresses for one of the hosts we accept.
pub fn loopback_addrs(host: &str, port: u16) -> Vec<SocketAddr> {
    match host {
        "127.0.0.1" => vec![SocketAddr::from(([127, 0, 0, 1], port))],
        "[::1]" => vec![SocketAddr::from((Ipv6Addr::LOCALHOST, port))],
        _ => (host, port)
            .to_socket_addrs()
            .map(|addrs| addrs.filter(|a| a.ip().is_loopback()).collect())
            .unwrap_or_default(),
    }
}

/// Connect to the first reachable loopback address of `host` before `deadline`.
pub fn connect_loopback(host: &str, port: u16, deadline: Instant) -> std::io::Result<TcpStream> {
    let mut last = std::io::Error::new(std::io::ErrorKind::NotFound, "no loopback address");
    for addr in loopback_addrs(host, port) {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "connect timed out",
            ));
        }
        match TcpStream::connect_timeout(&addr, remaining) {
            Ok(stream) => return Ok(stream),
            Err(e) => last = e,
        }
    }
    Err(last)
}

const MAX_BODY: usize = 8 << 20;

/// Minimal HTTP/1.1 GET. Only 2xx bodies are returned; redirects count as failure
/// (fetch with `redirect: "error"`).
fn http_get(host: &str, port: u16, path: &str, budget: Duration) -> Option<Vec<u8>> {
    let deadline = Instant::now() + budget;
    let mut stream = connect_loopback(host, port, deadline).ok()?;
    let _ = stream.set_nodelay(true);
    stream.set_write_timeout(Some(remaining(deadline)?)).ok()?;
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: {host}:{port}\r\nAccept: application/json\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).ok()?;
    let mut data = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    loop {
        stream.set_read_timeout(Some(remaining(deadline)?)).ok()?;
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            break;
        }
        data.extend_from_slice(&chunk[..n]);
        if data.len() > MAX_BODY {
            return None;
        }
        if let Some(body) = complete_body(&data) {
            return body;
        }
    }
    complete_body(&data)
        .flatten()
        .or_else(|| parse_response(&data, true).flatten())
}

fn remaining(deadline: Instant) -> Option<Duration> {
    Some(deadline.saturating_duration_since(Instant::now())).filter(|d| !d.is_zero())
}

/// Some(result) once the response is complete (by Content-Length or chunked terminator).
fn complete_body(data: &[u8]) -> Option<Option<Vec<u8>>> {
    parse_response(data, false)
}

/// Parse a response. With `eof`, a body without length runs to the end of the data.
/// Returns None while incomplete, Some(None) for non-2xx or malformed responses.
fn parse_response(data: &[u8], eof: bool) -> Option<Option<Vec<u8>>> {
    let head_end = data.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(&data[..head_end]);
    let body = &data[head_end + 4..];
    let mut lines = head.split("\r\n");
    let status: u16 = lines
        .next()?
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    if !(200..300).contains(&status) {
        return Some(None);
    }
    let mut length = None;
    let mut chunked = false;
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        if name.trim().eq_ignore_ascii_case("content-length") {
            length = value.parse::<usize>().ok();
        } else if name.trim().eq_ignore_ascii_case("transfer-encoding") {
            chunked = value.to_ascii_lowercase().contains("chunked");
        }
    }
    if chunked {
        return dechunk(body)
            .map(Some)
            .or(if eof { Some(None) } else { None });
    }
    match length {
        Some(n) if body.len() >= n => Some(Some(body[..n].to_vec())),
        Some(_) => eof.then_some(None),
        None => eof.then(|| Some(body.to_vec())),
    }
}

/// Decode a complete chunked body; None while incomplete or malformed.
fn dechunk(mut body: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let line_end = body.windows(2).position(|w| w == b"\r\n")?;
        let size_text = String::from_utf8_lossy(&body[..line_end]);
        let size = usize::from_str_radix(size_text.split(';').next()?.trim(), 16).ok()?;
        body = &body[line_end + 2..];
        if size == 0 {
            return Some(out);
        }
        if body.len() < size + 2 {
            return None;
        }
        out.extend_from_slice(&body[..size]);
        body = &body[size + 2..];
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn debugger_socket_validation() {
        let ok = |s: &str| valid_debugger_socket(s, 9335).is_some();
        assert!(ok("ws://127.0.0.1:9335/devtools/page/ABC"));
        assert!(ok("WS://LOCALHOST:9335/devtools/page/ABC"));
        assert!(ok("ws://[::1]:9335/devtools/page/ABC"));
        assert!(ok("ws://[0:0::1]:9335/x"));
        assert!(ok("ws://@127.0.0.1:9335/x"));
        assert!(ok("ws://127.0.0.1:09335/x"));
        assert!(!ok("wss://127.0.0.1:9335/x"));
        assert!(!ok("http://127.0.0.1:9335/x"));
        assert!(!ok("ws://127.0.0.1:9336/x"));
        assert!(!ok("ws://127.0.0.1/x"));
        assert!(!ok("ws://10.0.0.1:9335/x"));
        assert!(!ok("ws://evil.com:9335/x"));
        assert!(!ok("ws://user@127.0.0.1:9335/x"));
        assert!(!ok("ws://:pw@127.0.0.1:9335/x"));
        assert!(!ok("ws://127.0.0.1.evil.com:9335/x"));
        assert!(!ok("ws://[::2]:9335/x"));
        assert!(!ok("not a url"));
        assert!(valid_debugger_socket("ws://127.0.0.1:80/x", 80).is_none());
        assert_eq!(
            valid_debugger_socket("ws://[0::1]:9335/p", 9335).unwrap(),
            WsEndpoint {
                host: "[::1]".into(),
                port: 9335
            }
        );
    }

    #[test]
    fn main_renderer_target() {
        assert!(is_main_codex_renderer_target("app://-/index.html"));
        assert!(is_main_codex_renderer_target(
            "app://-/index.html?foo=1#frag"
        ));
        assert!(is_main_codex_renderer_target("APP://-/index.html"));
        assert!(!is_main_codex_renderer_target(
            "app://-/index.html?initialRoute=/settings"
        ));
        assert!(!is_main_codex_renderer_target(
            "app://-/index.html?a=1&initialRoute"
        ));
        assert!(!is_main_codex_renderer_target(
            "app://-/index.html?initial%52oute=x"
        ));
        assert!(is_main_codex_renderer_target(
            "app://-/index.html?initialRouteX=1"
        ));
        assert!(!is_main_codex_renderer_target("app://-/other.html"));
        assert!(!is_main_codex_renderer_target("https://-/index.html"));
        assert!(!is_main_codex_renderer_target(""));
    }

    #[test]
    fn target_filtering() {
        let list = json!([
            {"id": "a", "type": "page", "url": "app://-/index.html", "webSocketDebuggerUrl": "ws://127.0.0.1:9335/devtools/page/a"},
            {"id": "b", "type": "page", "url": "app://-/index.html", "webSocketDebuggerUrl": "ws://127.0.0.1:9999/devtools/page/b"},
            {"id": "c", "type": "worker", "url": "app://-/index.html", "webSocketDebuggerUrl": "ws://127.0.0.1:9335/devtools/page/c"},
            {"id": "d", "type": "page", "url": "https://chatgpt.com/", "webSocketDebuggerUrl": "ws://127.0.0.1:9335/devtools/page/d"},
            {"id": "e", "type": "page", "url": "app://-/index.html"},
            null,
            {"id": "f", "type": "page", "url": "app://-/index.html?initialRoute=x", "webSocketDebuggerUrl": "ws://localhost:9335/devtools/page/f"}
        ]);
        let ids: Vec<_> = filter_targets(&list, 9335)
            .unwrap()
            .into_iter()
            .map(|t| t.id)
            .collect();
        assert_eq!(ids, ["a", "f"]);
        assert!(filter_targets(&json!({"x": 1}), 9335).is_none());
    }

    #[test]
    fn endpoint_loss_rule() {
        let t0 = Instant::now();
        let grace = Duration::from_secs(180);
        assert_eq!(next_endpoint_loss(None, true, t0, grace), (None, false));
        let (since, exit) = next_endpoint_loss(None, false, t0, grace);
        assert_eq!((since, exit), (Some(t0), false));
        let t1 = t0 + Duration::from_secs(179);
        assert_eq!(
            next_endpoint_loss(since, false, t1, grace),
            (Some(t0), false)
        );
        let t2 = t0 + Duration::from_secs(180);
        assert_eq!(
            next_endpoint_loss(since, false, t2, grace),
            (Some(t0), true)
        );
        assert_eq!(next_endpoint_loss(since, true, t2, grace), (None, false));
    }

    #[test]
    fn http_parsing() {
        let r = b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\n[1,2";
        assert_eq!(parse_response(r, false), Some(Some(b"[1,2".to_vec())));
        let partial = b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\n[1";
        assert_eq!(parse_response(partial, false), None);
        assert_eq!(parse_response(partial, true), Some(None));
        let redirect = b"HTTP/1.1 302 Found\r\nLocation: x\r\n\r\n";
        assert_eq!(parse_response(redirect, false), Some(None));
        let chunked =
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\n[1\r\n1\r\n]\r\n0\r\n\r\n";
        assert_eq!(parse_response(chunked, false), Some(Some(b"[1]".to_vec())));
        let no_len = b"HTTP/1.0 200 OK\r\n\r\n[]";
        assert_eq!(parse_response(no_len, false), None);
        assert_eq!(parse_response(no_len, true), Some(Some(b"[]".to_vec())));
    }

    #[test]
    fn http_get_against_local_server() {
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let body = format!(
            r#"[{{"id":"T1","type":"page","url":"app://-/index.html","webSocketDebuggerUrl":"ws://127.0.0.1:{port}/devtools/page/T1"}}]"#
        );
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = [0u8; 1024];
            let _ = s.read(&mut buf).unwrap();
            let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len());
            s.write_all(reply.as_bytes()).unwrap();
        });
        let status = get_target_status(port);
        server.join().unwrap();
        assert!(status.reachable);
        assert_eq!(status.targets.len(), 1);
        assert_eq!(status.targets[0].id, "T1");
    }
}
