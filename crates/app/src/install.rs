//! `--install` and `--uninstall`, run hidden by the Setup wizard. Setup has
//! no console, so results go to setup.log and the exit code.

use crate::codex::{self, Installation};
use crate::{cdp, monitor, state, ui, Context};
use std::path::PathBuf;

pub const EXIT_OK: i32 = 0;
pub const EXIT_FAILED: i32 = 1;
/// Setup shows "Codex not found" for this code.
pub const EXIT_CODEX_NOT_FOUND: i32 = 3;

fn log(context: &Context, message: &str) {
    ui::append_log(&context.state_root.join("setup.log"), message);
}

/// Find Codex and create the ChatGPT shortcuts (post-install.ps1).
pub fn install(context: &Context, directories: &[PathBuf]) -> i32 {
    log(context, &format!("install {} in {}", context.version, context.root.display()));
    let installation = codex::installation();
    match &installation {
        Some(Installation::Store { path }) => log(context, &format!("Codex (Store): {}", path.display())),
        Some(Installation::Desktop(path)) => {
            log(context, &format!("Codex (non-Store): {}", path.display()));
            if let Err(e) = codex::remember_desktop_path(path) {
                log(context, &e);
            }
        }
        None => log(context, "Codex Desktop not found."),
    }
    let icon_sources = installation.as_ref().map(Installation::icon_sources).unwrap_or_default();
    let fallback_icon = installation.as_ref().map(Installation::executable).unwrap_or_else(|| context.exe.clone());
    let icon_cache = context.state_root.join("codex-usage-monitor-black-v3.ico");
    for directory in directories {
        let _ = std::fs::create_dir_all(directory);
    }
    match cum_setup::install_shortcuts(&context.exe, directories, &icon_sources, &icon_cache, &fallback_icon) {
        Ok(created) => {
            for shortcut in created {
                log(context, &format!("shortcut: {}", shortcut.display()));
            }
        }
        Err(e) => {
            log(context, &format!("failed: {e}"));
            return EXIT_FAILED;
        }
    }
    if installation.is_some() {
        EXIT_OK
    } else {
        EXIT_CODEX_NOT_FOUND
    }
}

/// Remove the panel from Codex, stop every monitor daemon (this version's and
/// 1.x Node ones), delete our shortcuts and the runtime state. Codex itself
/// keeps running; appearance settings are kept.
pub fn uninstall(context: &Context, directories: &[PathBuf]) -> i32 {
    let port = state::read(context).and_then(|s| s["port"].as_u64()).map_or(crate::DEFAULT_PORT, |p| p as u16);
    if cdp::has_app_page(port) {
        match cum_inject::remove(port) {
            Ok(windows) => log(context, &format!("removed panel from {windows} window(s) on port {port}")),
            Err(e) => log(context, &format!("remove panel: {e}")),
        }
    }
    monitor::stop_daemons(&monitor::daemons(), None);
    let code = match cum_setup::remove_shortcuts(&context.exe, directories) {
        Ok(removed) => {
            for shortcut in removed {
                log(context, &format!("removed shortcut: {}", shortcut.display()));
            }
            EXIT_OK
        }
        Err(e) => {
            log(context, &format!("remove shortcuts: {e}"));
            EXIT_FAILED
        }
    };
    monitor::clear_state(context);
    code
}
