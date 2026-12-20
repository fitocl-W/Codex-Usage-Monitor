//! `--daemon --port N`: the monitor daemon (injector.mjs --watch).

use std::time::Duration;

/// cum_usage::Tracker behind the interface cum_inject's daemon loop drives.
struct Usage(cum_usage::Tracker);

impl cum_inject::UsageSource for Usage {
    fn set_visible_thread_ids(&mut self, ids: &[String]) {
        self.0.set_visible_thread_ids(ids);
    }
    fn request_immediate_scan(&mut self) {
        self.0.request_immediate_scan();
    }
    fn refresh(&mut self) -> bool {
        self.0.refresh()
    }
    fn thread_view(&self, thread_id: Option<&str>) -> serde_json::Value {
        self.0.thread_view(thread_id)
    }
    fn next_scan_delay(&self) -> Duration {
        self.0.next_scan_delay()
    }
}

/// Runs until Codex's CDP endpoint has been gone for 180 s. Output goes to the
/// injector-*.log files the launcher redirected stdout/stderr to.
pub fn run(port: u16) -> crate::Result<()> {
    println!("[usage-monitor] daemon {} on port {port}, pid {}", env!("CARGO_PKG_VERSION"), std::process::id());
    let mut usage = Usage(cum_usage::Tracker::new(cum_usage::default_session_root()));
    cum_inject::watch(port, &crate::payload::payload(), &mut usage, &cum_inject::default_settings_path())
}
