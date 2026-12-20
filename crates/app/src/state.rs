//! %LOCALAPPDATA%\CodexUsageMonitor\state.json, shared with the PowerShell
//! scripts (restore-monitor.ps1 and the uninstaller read it).

use crate::Context;
use serde_json::Value;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

fn path(context: &Context) -> PathBuf {
    context.state_root.join("state.json")
}

pub fn read(context: &Context) -> Option<Value> {
    let text = std::fs::read_to_string(path(context)).ok()?;
    serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()
}

pub fn write(context: &Context, state: &Value) -> crate::Result<()> {
    std::fs::create_dir_all(&context.state_root).map_err(|e| format!("无法创建状态目录：{e}"))?;
    let target = path(context);
    let temporary = target.with_extension(format!("json.{}.tmp", std::process::id()));
    let text = serde_json::to_string_pretty(state).map_err(|e| e.to_string())?;
    std::fs::write(&temporary, text).map_err(|e| format!("无法写入状态文件：{e}"))?;
    std::fs::rename(&temporary, &target).map_err(|e| {
        let _ = std::fs::remove_file(&temporary);
        format!("无法写入状态文件：{e}")
    })
}

/// UTC civil date and time from the Unix clock.
fn utc_parts() -> (i64, u32, u32, u32, u32, u32, u32) {
    let elapsed = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    let seconds = elapsed.as_secs() as i64;
    let (days, rest) = (seconds.div_euclid(86_400), seconds.rem_euclid(86_400));
    // Howard Hinnant's days-from-civil inverse.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day, (rest / 3600) as u32, (rest % 3600 / 60) as u32, (rest % 60) as u32, elapsed.subsec_millis())
}

/// 2026-12-20T08:15:30.123Z
pub fn iso_now() -> String {
    let (y, mo, d, h, mi, s, ms) = utc_parts();
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}.{ms:03}Z")
}

/// 20261220081530123, for log file names.
pub fn compact_now() -> String {
    let (y, mo, d, h, mi, s, ms) = utc_parts();
    format!("{y:04}{mo:02}{d:02}{h:02}{mi:02}{s:02}{ms:03}")
}

/// The last `max` characters of a log a live process may still be writing.
pub fn log_tail(file: &std::path::Path, max: usize) -> String {
    let text = std::fs::read(file).map(|b| String::from_utf8_lossy(&b).trim().to_string()).unwrap_or_default();
    let chars: Vec<char> = text.chars().collect();
    chars[chars.len().saturating_sub(max)..].iter().collect()
}
