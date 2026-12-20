//! Starting and supervising the monitor daemon: this same exe run as
//! `--daemon --port N`. Port of start-monitor.ps1 with the same reuse rules
//! and state.json fields.

use crate::process::{self, NamedMutex};
use crate::{state, Context, Result};
use serde_json::json;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// A running daemon: ours (`codex-usage-monitor.exe --daemon`) or a 1.x
/// Node daemon (`node.exe ...\scripts\injector.mjs --watch`).
pub struct Daemon {
    pub pid: u32,
    /// The exe, or for 1.x the injector.mjs path.
    pub path: String,
    pub port: u16,
    pub legacy: bool,
}

fn same_path(a: &str, b: &str) -> bool {
    a.replace('/', "\\").eq_ignore_ascii_case(&b.replace('/', "\\"))
}

/// The program path at the start of a command line.
fn program(line: &str) -> &str {
    let line = line.trim_start();
    match line.strip_prefix('"') {
        Some(rest) => rest.split('"').next().unwrap_or(""),
        None => line.split(' ').next().unwrap_or(""),
    }
}

fn port_argument(line: &str) -> u16 {
    let mut tokens = line.split_whitespace();
    while let Some(token) = tokens.next() {
        if token == "--port" {
            return tokens.next().and_then(|p| p.parse().ok()).unwrap_or(0);
        }
    }
    0
}

fn has_flag(line: &str, flag: &str) -> bool {
    line.split_whitespace().any(|t| t.eq_ignore_ascii_case(flag))
}

/// The injector.mjs path of a 1.x `--watch` daemon started from a complete
/// 1.x package (guards against unrelated node processes and PID reuse).
fn legacy_injector(line: &str) -> Option<String> {
    if !has_flag(line, "--watch") {
        return None;
    }
    let lower = line.to_ascii_lowercase();
    let end = lower.find(r"\scripts\injector.mjs")? + r"\scripts\injector.mjs".len();
    let start = line[..end].rfind('"').map(|i| i + 1).unwrap_or_else(|| line[..end].rfind(' ').map_or(0, |i| i + 1));
    let path = line[start..end].to_string();
    let package = Path::new(&path).parent()?.parent()?;
    ["VERSION", r"assets\usage-inject.js", r"scripts\usage-client.mjs"]
        .iter()
        .all(|f| package.join(f).is_file())
        .then_some(path)
}

fn daemon_from(pid: u32, line: &str, legacy: bool) -> Option<Daemon> {
    if legacy {
        let path = legacy_injector(line)?;
        return Some(Daemon { pid, path, port: port_argument(line), legacy });
    }
    has_flag(line, "--daemon").then(|| Daemon { pid, path: program(line).to_string(), port: port_argument(line), legacy })
}

pub fn daemons() -> Vec<Daemon> {
    let ours = process::find_by_name("codex-usage-monitor.exe").into_iter().map(|p| (p, false));
    let legacy = process::find_by_name("node.exe").into_iter().map(|p| (p, true));
    ours.chain(legacy)
        .filter_map(|(p, legacy)| daemon_from(p.pid, &process::command_line(p.pid)?, legacy))
        .collect()
}

/// Stop daemons other than `keep`, re-checking each command line first so a
/// reused PID is never killed.
pub fn stop_daemons(previous: &[Daemon], keep: Option<u32>) {
    for old in previous.iter().filter(|o| Some(o.pid) != keep) {
        let still_same = process::command_line(old.pid)
            .and_then(|line| daemon_from(old.pid, &line, old.legacy))
            .is_some_and(|d| same_path(&d.path, &old.path) && d.port == old.port);
        if still_same {
            process::kill(old.pid);
        }
    }
}

fn verify(port: u16, pid: u32, timeout_ms: u64) -> bool {
    cum_inject::verify(port, Some(pid), Duration::from_millis(timeout_ms))
}

pub fn start(context: &Context, port: u16) -> Result<()> {
    let exe = context.exe.to_string_lossy().to_string();
    let _guard = NamedMutex::acquire(r"Local\CodexUsageMonitor", 45_000)?;

    let running = daemons();
    // Reuse a daemon of this exact install and version on this port. Never
    // retire a healthy previous daemon until the replacement has a heartbeat.
    if let Some(saved) = state::read(context) {
        let reusable = running.iter().find(|d| {
            !d.legacy
                && d.port == port
                && same_path(&d.path, &exe)
                && saved["injectorPid"].as_u64() == Some(d.pid as u64)
                && saved["injectorPath"].as_str().is_some_and(|p| same_path(p, &exe))
                && saved["runtimeVersion"].as_str() == Some(context.version.as_str())
        });
        if let Some(daemon) = reusable {
            if verify(port, daemon.pid, 4000) {
                let mut updated = saved.clone();
                updated["startupPhase"] = json!("ready");
                updated["startupVerifiedAt"] = json!(state::iso_now());
                state::write(context, &updated)?;
                stop_daemons(&running, Some(daemon.pid));
            }
            // Otherwise it is still waiting for the renderer: leave it be.
            return Ok(());
        }
    }

    std::fs::create_dir_all(&context.state_root).map_err(|e| format!("无法创建状态目录：{e}"))?;
    let launch_id = format!("{}-{}", std::process::id(), state::compact_now());
    let stdout_path = context.state_root.join(format!("injector-{launch_id}.log"));
    let stderr_path = context.state_root.join(format!("injector-{launch_id}-error.log"));
    let stdout = std::fs::File::create(&stdout_path).map_err(|e| e.to_string())?;
    let stderr = std::fs::File::create(&stderr_path).map_err(|e| e.to_string())?;
    let mut daemon = Command::new(&context.exe)
        .args(["--daemon", "--port", &port.to_string()])
        .current_dir(&context.root)
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(stderr)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("无法启动监视器后台：{e}"))?;
    let pid = daemon.id();

    let mut verified = false;
    let deadline = Instant::now() + Duration::from_secs(45);
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(600));
        if matches!(daemon.try_wait(), Ok(Some(_))) {
            break;
        }
        if verify(port, pid, 5000) {
            verified = true;
            break;
        }
    }
    if let Ok(Some(status)) = daemon.try_wait() {
        let mut detail = state::log_tail(&stderr_path, 4000);
        if detail.is_empty() {
            detail = state::log_tail(&stdout_path, 4000);
        }
        if detail.is_empty() {
            detail = "日志为空，后台未留下进一步错误信息。".into();
        }
        return Err(format!(
            "监视器后台已退出（PID {pid}，退出码 {}）。{detail} 日志：{}",
            status.code().unwrap_or(-1),
            stderr_path.display()
        ));
    }

    let record = json!({
        "schemaVersion": 2,
        "runtimeVersion": context.version,
        "port": port,
        "injectorPid": pid,
        "injectorPath": exe,
        "startedAt": state::iso_now(),
        "stdoutPath": stdout_path.to_string_lossy(),
        "stderrPath": stderr_path.to_string_lossy(),
        "startupPhase": if verified { "ready" } else { "waiting-ui" },
        "startupVerifiedAt": if verified { json!(state::iso_now()) } else { json!(null) },
        "previousInjectors": running.iter().map(|d| json!({"ProcessId": d.pid, "InjectorPath": d.path, "Port": d.port})).collect::<Vec<_>>(),
    });
    if let Err(e) = state::write(context, &record) {
        let _ = daemon.kill();
        return Err(e);
    }
    if verified {
        stop_daemons(&running, Some(pid));
        // Older daemons are gone now; their logs are of no further use.
        prune_logs(context, Some(&launch_id));
    }
    Ok(())
}

/// Delete state.json and the daemon logs (restore-monitor.ps1). The appearance
/// settings in ui-settings.json are kept.
pub fn clear_state(context: &Context) {
    let _ = std::fs::remove_file(context.state_root.join("state.json"));
    prune_logs(context, None);
}

/// Delete injector-*.log files, except those of launch `keep`. Files still held
/// open by a live process simply fail to delete and are left for next time.
fn prune_logs(context: &Context, keep: Option<&str>) {
    let Ok(entries) = std::fs::read_dir(&context.state_root) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let ours = keep.is_some_and(|id| {
            name == format!("injector-{id}.log") || name == format!("injector-{id}-error.log")
        });
        if name.starts_with("injector-") && name.ends_with(".log") && !ours {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}
