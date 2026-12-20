//! Message boxes and the launcher error log (the launcher has no window).

use crate::process::wide;
use std::path::Path;
use windows::core::PCWSTR;
use windows::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
use windows::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, MB_ICONERROR, MB_ICONWARNING, MB_OK, MB_SETFOREGROUND, MESSAGEBOX_STYLE,
};

const TITLE: &str = "Codex 用量监视器";

fn message_box(text: &str, style: MESSAGEBOX_STYLE) {
    let (text, title) = (wide(text), wide(TITLE));
    unsafe {
        MessageBoxW(None, PCWSTR(text.as_ptr()), PCWSTR(title.as_ptr()), style | MB_OK | MB_SETFOREGROUND);
    }
}

pub fn error_box(text: &str) {
    message_box(text, MB_ICONERROR);
}

pub fn warning_box(text: &str) {
    message_box(text, MB_ICONWARNING);
}

/// Same file the PowerShell launcher wrote, so existing instructions for
/// collecting it still apply.
pub fn write_error_log(state_root: &Path, message: &str) {
    let _ = std::fs::create_dir_all(state_root);
    let line = format!("[{}] {message}", crate::state::iso_now());
    let _ = std::fs::write(state_root.join("launcher-error.log"), line);
}

/// Appends a timestamped line (setup.log).
pub fn append_log(file: &Path, message: &str) {
    use std::io::Write;
    if let Some(parent) = file.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(mut log) = std::fs::OpenOptions::new().create(true).append(true).open(file) {
        let _ = writeln!(log, "[{}] {message}", crate::state::iso_now());
    }
}

/// Lets --diagnose print to the terminal that started it.
pub fn attach_parent_console() {
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}
