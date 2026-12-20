//! The UI injected into Codex, embedded at compile time from `ui/`.

use std::sync::OnceLock;

/// Injection order from injector.mjs: each file registers a module the next
/// ones use, and usage-inject.js starts the page runtime last.
const UI_FILES: [&str; 6] = [
    include_str!("../../../ui/usage-constants.js"),
    include_str!("../../../ui/usage-fonts.js"),
    include_str!("../../../ui/usage-placement.js"),
    include_str!("../../../ui/usage-compact.js"),
    include_str!("../../../ui/usage-appearance.js"),
    include_str!("../../../ui/usage-inject.js"),
];

const SELECT_THREAD: &str = include_str!("../../../ui/select-current-thread.js");

pub fn payload() -> cum_inject::Payload<'static> {
    static UI_SCRIPT: OnceLock<String> = OnceLock::new();
    cum_inject::Payload {
        ui_script: UI_SCRIPT.get_or_init(|| UI_FILES.join("\n")),
        select_thread_script: SELECT_THREAD,
    }
}
