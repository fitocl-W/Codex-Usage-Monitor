//! Probing Codex's loopback DevTools endpoint.

use crate::{codex, state, Context, Result};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::time::{Duration, Instant};

/// GET /json/list on loopback. The DevTools HTTP server answers with a
/// Content-Length body and closes the connection, so plain TCP suffices.
fn targets(port: u16) -> Option<serde_json::Value> {
    for host in ["127.0.0.1", "[::1]"] {
        let Ok(address) = format!("{host}:{port}").parse::<SocketAddr>() else { continue };
        let Ok(mut stream) = TcpStream::connect_timeout(&address, Duration::from_millis(1000)) else { continue };
        let _ = stream.set_read_timeout(Some(Duration::from_millis(1500)));
        let request = format!("GET /json/list HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
        if stream.write_all(request.as_bytes()).is_err() {
            continue;
        }
        let mut response = Vec::new();
        let _ = stream.read_to_end(&mut response);
        let text = String::from_utf8_lossy(&response);
        if let Some((_, body)) = text.split_once("\r\n\r\n") {
            if let Ok(value) = serde_json::from_str(body) {
                return Some(value);
            }
        }
    }
    None
}

/// True once a Codex renderer page (app://...) is reachable on `port`.
pub fn has_app_page(port: u16) -> bool {
    targets(port)
        .and_then(|list| list.as_array().cloned())
        .is_some_and(|list| {
            list.iter().any(|t| {
                t["type"] == "page" && t["url"].as_str().is_some_and(|url| url.starts_with("app://"))
            })
        })
}

pub fn wait_for_app_page(port: u16, timeout_seconds: u64) -> bool {
    let deadline = Instant::now() + Duration::from_secs(timeout_seconds);
    loop {
        if has_app_page(port) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(400));
    }
}

/// The CDP port of an already running Codex: ports on ChatGPT.exe command
/// lines, Codex's DevToolsActivePort file, the last saved port, then defaults.
pub fn resolve_port(context: &Context, preferred: u16) -> Option<u16> {
    let mut candidates: Vec<u16> = codex::process_cdp_ports();
    if let Some(appdata) = std::env::var_os("APPDATA") {
        let file = std::path::Path::new(&appdata).join("Codex").join("DevToolsActivePort");
        if let Some(port) = std::fs::read_to_string(file).ok().and_then(|t| t.lines().next()?.trim().parse().ok()) {
            candidates.push(port);
        }
    }
    if let Some(port) = state::read(context).and_then(|s| s["port"].as_u64()) {
        candidates.push(port as u16);
    }
    candidates.extend([preferred, 9229, crate::DEFAULT_PORT]);
    let mut seen = Vec::new();
    for port in candidates.into_iter().filter(|p| *p >= 1024) {
        if seen.contains(&port) {
            continue;
        }
        seen.push(port);
        if has_app_page(port) {
            return Some(port);
        }
    }
    None
}

pub fn available_port(preferred: u16, search: u16) -> Result<u16> {
    (0..search)
        .filter_map(|offset| preferred.checked_add(offset))
        .find(|port| TcpListener::bind(("127.0.0.1", *port)).is_ok())
        .ok_or_else(|| format!("从端口 {preferred} 开始的 {search} 个本机端口均不可用。"))
}
