//! CDP injection and the monitor daemon loop (port of scripts/injector.mjs,
//! the host side of scripts/current-thread.mjs and scripts/ui-settings.mjs).
//! Contract: docs/ARCHITECTURE.md.

mod cdp;
mod expr;
#[cfg(test)]
mod fake_cdp_tests;
mod settings;
mod targets;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use cdp::{Hub, PendingEvent, Session, COMMAND_TIMEOUT};
use expr::{REFRESH_BINDING, SETTINGS_BINDING};
use settings::{SettingsStore, MAX_UI_SETTINGS_BYTES};
use targets::{
    get_target_status, is_main_codex_renderer_target, next_endpoint_loss, Target,
    TARGET_ABSENCE_EXIT,
};

/// The scripts injected into the Codex renderer (embedded by `app`).
pub struct Payload<'a> {
    /// usage-constants.js … usage-inject.js, joined with `\n` in the documented order.
    pub ui_script: &'a str,
    /// ui/select-current-thread.js (a function expression).
    pub select_thread_script: &'a str,
}

/// What the daemon needs from the usage tracker; app adapts cum_usage::Tracker.
pub trait UsageSource {
    fn set_visible_thread_ids(&mut self, ids: &[String]);
    fn request_immediate_scan(&mut self);
    fn refresh(&mut self) -> bool;
    fn thread_view(&self, thread_id: Option<&str>) -> serde_json::Value;
    fn next_scan_delay(&self) -> Duration;
}

/// Default `--timeout-ms` of injector.mjs one-shot modes.
const ONCE_TIMEOUT: Duration = Duration::from_millis(30_000);
/// What restore-monitor.ps1 passed to `--remove`.
const REMOVE_TIMEOUT: Duration = Duration::from_millis(5_000);
const WATCH_INTERVAL: Duration = Duration::from_millis(1_000);
const REFRESH_HINT_DEBOUNCE: Duration = Duration::from_millis(150);

/// console.error('[usage-monitor] …'); write failures (no console) are ignored.
fn log(message: &str) {
    let _ = writeln!(std::io::stderr(), "[usage-monitor] {message}");
}

/// injector.mjs --watch: attach to every main Codex renderer target, inject,
/// keep heartbeats (pid = std::process::id()), sync current threads, publish
/// usage, handle bindings and page reloads, persist settings to
/// `settings_path`. Returns when the CDP endpoint has been gone 180 s.
pub fn watch(
    port: u16,
    payload: &Payload,
    usage: &mut dyn UsageSource,
    settings_path: &Path,
) -> Result<(), String> {
    watch_with_grace(port, payload, usage, settings_path, TARGET_ABSENCE_EXIT)
}

fn watch_with_grace(
    port: u16,
    payload: &Payload,
    usage: &mut dyn UsageSource,
    settings_path: &Path,
    absence_exit: Duration,
) -> Result<(), String> {
    let store = SettingsStore::open(settings_path)?;
    let mut daemon = Daemon {
        port,
        payload,
        usage,
        store,
        hub: Hub::new(true),
        entries: Vec::new(),
        visible: Vec::new(),
        immediate: true,
        next_scan_at: Instant::now(),
        pid: std::process::id(),
        absence_exit,
    };
    daemon.run();
    for entry in &mut daemon.entries {
        entry.session.close();
    }
    Ok(())
}

/// injector.mjs --verify: true if some main target has a live heartbeat
/// (fresh, <= 15 s) from `expected_pid` (any pid when None) within `timeout`.
/// Unlike the one-shot JS probe this re-checks every 300 ms until `timeout`.
pub fn verify(port: u16, expected_pid: Option<u32>, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    let mut hub = Hub::new(false);
    loop {
        for target in get_target_status(port)
            .targets
            .iter()
            .filter(|t| is_main_codex_renderer_target(&t.url))
        {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            let Ok(mut session) = hub.open(target, remaining) else {
                continue;
            };
            let status = hub.evaluate(
                &mut session,
                &expr::backend_verification(expected_pid, expr::now_ms()),
            );
            session.close();
            if status.is_ok_and(|s| s.get("backendRunning") == Some(&Value::Bool(true))) {
                return true;
            }
        }
        let pause = Duration::from_millis(300);
        if Instant::now() + pause >= deadline {
            return false;
        }
        std::thread::sleep(pause);
    }
}

/// injector.mjs --once: inject into every main target once (developer hot reload).
/// Returns how many windows report the panel installed.
pub fn inject_once(port: u16, payload: &Payload, settings_path: &Path) -> Result<usize, String> {
    let targets = wait_for_main_targets(port, ONCE_TIMEOUT)?;
    let store = SettingsStore::open(settings_path)?;
    let mut hub = Hub::new(false);
    let mut installed = 0;
    for target in &targets {
        let mut session = hub.open(target, ONCE_TIMEOUT).map_err(cdp_failed)?;
        let result = apply_monitor(&mut hub, &mut session, payload, &store);
        session.close();
        if result.map_err(cdp_failed)?.get("installed") == Some(&Value::Bool(true)) {
            installed += 1;
        }
    }
    if installed == 0 {
        return Err(no_runtime());
    }
    Ok(installed)
}

/// injector.mjs --remove: run the page cleanup in every main target.
pub fn remove(port: u16) -> Result<usize, String> {
    let targets = wait_for_main_targets(port, REMOVE_TIMEOUT)?;
    let mut hub = Hub::new(false);
    let mut cleaned = 0;
    for target in &targets {
        let mut session = hub.open(target, REMOVE_TIMEOUT).map_err(cdp_failed)?;
        let result = hub.evaluate(&mut session, &expr::cleanup());
        session.close();
        result.map_err(cdp_failed)?;
        cleaned += 1;
    }
    if cleaned == 0 {
        return Err(no_runtime());
    }
    Ok(cleaned)
}

/// ui-settings.mjs: CODEX_USAGE_UI_SETTINGS_PATH, else %LOCALAPPDATA%\CodexUsageMonitor\ui-settings.json
pub fn default_settings_path() -> PathBuf {
    settings::default_settings_path()
}

fn cdp_failed(detail: String) -> String {
    format!("与 Codex 渲染进程通信失败：{detail}")
}

fn no_runtime() -> String {
    "没有找到可用的监视器运行环境（No active monitor runtime found）。".to_string()
}

/// waitForTargets + the isMainCodexRendererTarget filter of runOnce.
fn wait_for_main_targets(port: u16, timeout: Duration) -> Result<Vec<Target>, String> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        let targets = get_target_status(port).targets;
        if !targets.is_empty() {
            return Ok(targets
                .into_iter()
                .filter(|t| is_main_codex_renderer_target(&t.url))
                .collect());
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    Err(format!(
        "本机端口 {port} 在 {} ms 内没有出现 Codex 渲染进程目标。",
        timeout.as_millis()
    ))
}

/// applyMonitor: persisted settings first, then the UI bundle; returns its completion value.
fn apply_monitor(
    hub: &mut Hub,
    session: &mut Session,
    payload: &Payload,
    store: &SettingsStore,
) -> Result<Value, String> {
    hub.evaluate(session, &expr::persisted_settings(&store.current_json()))?;
    hub.evaluate(session, payload.ui_script)
}

/// Normalized visible-thread set, for change detection (setVisibleThreadIds).
fn normalized_ids(ids: &[String]) -> Vec<String> {
    let mut ids: Vec<String> = ids.iter().map(|id| id.to_ascii_lowercase()).collect();
    ids.sort();
    ids.dedup();
    ids
}

/// The thread a selection result names, per syncCurrentThread. `None` means "keep".
fn next_thread_id(current: Option<String>, selection: &Value) -> Option<String> {
    let thread = selection
        .get("threadId")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty());
    if let Some(thread) = thread {
        return Some(thread.to_string());
    }
    if selection.get("auxiliaryConversationPresent") == Some(&Value::Bool(true)) {
        return current; // side chat open: preserve the last main thread
    }
    None
}

struct Entry {
    session: Session,
    thread_id: Option<String>,
    hint_at: Option<Instant>,
    dirty: bool,
}

struct Daemon<'a, 'p> {
    port: u16,
    payload: &'a Payload<'p>,
    usage: &'a mut dyn UsageSource,
    store: SettingsStore,
    hub: Hub,
    /// Sessions in attach order (the JS `sessions` Map).
    entries: Vec<Entry>,
    visible: Vec<String>,
    /// A scan was requested and refresh() has not run since.
    immediate: bool,
    next_scan_at: Instant,
    pid: u32,
    absence_exit: Duration,
}

impl Daemon<'_, '_> {
    fn run(&mut self) {
        // client.start(): first scan before the loop.
        self.refresh_usage(true);
        let mut missing_since = None;
        loop {
            let status = get_target_status(self.port);
            let (since, exit) = next_endpoint_loss(
                missing_since,
                status.reachable,
                Instant::now(),
                self.absence_exit,
            );
            missing_since = since;
            if exit {
                break;
            }
            let selected: Vec<Target> = status
                .targets
                .into_iter()
                .filter(|t| is_main_codex_renderer_target(&t.url))
                .collect();
            let mut kept = Vec::with_capacity(self.entries.len());
            for mut entry in self.entries.drain(..) {
                if entry.session.is_closed()
                    || !selected.iter().any(|t| t.id == entry.session.target_id)
                {
                    entry.session.close();
                } else {
                    kept.push(entry);
                }
            }
            self.entries = kept;
            self.update_visible();

            for target in &selected {
                if let Err(e) = self.attach(target) {
                    if let Some(i) = self
                        .entries
                        .iter()
                        .position(|e| e.session.target_id == target.id)
                    {
                        self.entries.remove(i).session.close();
                    }
                    log(&format!("attach: {e}"));
                }
            }
            for i in 0..self.entries.len() {
                let heartbeat = expr::backend_heartbeat(self.pid, expr::now_ms());
                if self
                    .hub
                    .evaluate(&mut self.entries[i].session, &heartbeat)
                    .is_ok()
                {
                    let _ = self.sync(i);
                }
            }
            self.flush();
            self.idle(Instant::now() + WATCH_INTERVAL);
        }
    }

    /// The 1 s pause between ticks: handle events and scheduled scans as they come.
    fn idle(&mut self, until: Instant) {
        loop {
            while let Some(event) = self.hub.backlog.pop_front() {
                self.handle_event(event);
                self.flush();
            }
            self.refresh_usage(false);
            self.flush();
            let now = Instant::now();
            if now >= until {
                return;
            }
            let wake = until.min(self.next_scan_at.max(now + Duration::from_millis(1)));
            self.hub.pump(wake - now);
        }
    }

    fn attach(&mut self, target: &Target) -> Result<(), String> {
        let existing = self
            .entries
            .iter()
            .position(|e| e.session.target_id == target.id);
        if existing.is_some_and(|i| !self.entries[i].session.is_closed()) {
            return Ok(());
        }
        let session = self.hub.open(target, COMMAND_TIMEOUT)?;
        let entry = Entry {
            session,
            thread_id: None,
            hint_at: None,
            dirty: false,
        };
        let i = match existing {
            Some(i) => {
                self.entries[i] = entry;
                i
            }
            None => {
                self.entries.push(entry);
                self.entries.len() - 1
            }
        };
        for name in [SETTINGS_BINDING, REFRESH_BINDING] {
            self.hub.send(
                &mut self.entries[i].session,
                "Runtime.addBinding",
                json!({ "name": name }),
            )?;
        }
        apply_monitor(
            &mut self.hub,
            &mut self.entries[i].session,
            self.payload,
            &self.store,
        )?;
        self.sync(i)
    }

    /// syncWindowThread + publish.
    fn sync(&mut self, i: usize) -> Result<(), String> {
        let expression = expr::select_thread(self.payload.select_thread_script);
        let selection = self
            .hub
            .evaluate(&mut self.entries[i].session, &expression)?;
        let previous = self.entries[i].thread_id.clone();
        self.entries[i].thread_id = next_thread_id(previous.clone(), &selection);
        self.update_visible();
        if previous != self.entries[i].thread_id {
            self.usage.request_immediate_scan();
            self.refresh_usage(true);
        }
        self.publish();
        Ok(())
    }

    fn update_visible(&mut self) {
        let ids: Vec<String> = self
            .entries
            .iter()
            .filter_map(|e| e.thread_id.clone())
            .collect();
        self.usage.set_visible_thread_ids(&ids);
        let normalized = normalized_ids(&ids);
        if normalized != self.visible {
            // The tracker rescans immediately when the visible set changes.
            self.visible = normalized;
            self.immediate = true;
        }
    }

    /// Run the tracker's scan when it is due (or forced/requested); publish on change.
    fn refresh_usage(&mut self, force: bool) {
        let now = Instant::now();
        if !(force || self.immediate || now >= self.next_scan_at) {
            return;
        }
        self.immediate = false;
        if self.usage.refresh() {
            self.publish();
        }
        self.next_scan_at =
            Instant::now() + self.usage.next_scan_delay().max(Duration::from_millis(50));
    }

    /// publish(): mark every window dirty; flush() sends one update per window.
    fn publish(&mut self) {
        for entry in &mut self.entries {
            entry.dirty = true;
        }
    }

    fn flush(&mut self) {
        for i in 0..self.entries.len() {
            let entry = &mut self.entries[i];
            if !entry.dirty || entry.session.is_closed() {
                continue;
            }
            entry.dirty = false;
            let view = self.usage.thread_view(entry.thread_id.as_deref());
            if let Err(e) = self
                .hub
                .evaluate(&mut entry.session, &expr::update_usage(&view))
            {
                log(&format!("update: {e}"));
            }
        }
    }

    fn handle_event(&mut self, event: PendingEvent) {
        let Some(i) = self.entries.iter().position(|e| e.session.key == event.key) else {
            return;
        };
        match event.method.as_str() {
            "Runtime.bindingCalled" => {
                let name = event
                    .params
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let payload = event.params.get("payload").and_then(Value::as_str);
                match (name, payload) {
                    (SETTINGS_BINDING, Some(payload)) if payload.len() <= MAX_UI_SETTINGS_BYTES => {
                        let Ok(value) = serde_json::from_str::<Value>(payload) else {
                            return;
                        };
                        self.save_settings(&value);
                    }
                    (REFRESH_BINDING, Some("send" | "switch")) => {
                        let now = Instant::now();
                        if self.entries[i]
                            .hint_at
                            .is_some_and(|at| now.duration_since(at) < REFRESH_HINT_DEBOUNCE)
                        {
                            return;
                        }
                        self.entries[i].hint_at = Some(now);
                        match self.sync(i) {
                            Ok(()) => {
                                self.usage.request_immediate_scan();
                                self.refresh_usage(true);
                                self.publish();
                            }
                            Err(e) => log(&format!("refresh: {e}")),
                        }
                    }
                    _ => {}
                }
            }
            "Page.loadEventFired" => {
                let applied = apply_monitor(
                    &mut self.hub,
                    &mut self.entries[i].session,
                    self.payload,
                    &self.store,
                );
                if let Err(e) = applied.and_then(|_| self.sync(i)) {
                    log(&format!("reload: {e}"));
                }
            }
            _ => {}
        }
    }

    /// Settings binding: persist, then push the saved settings to every window.
    fn save_settings(&mut self, value: &Value) {
        if let Err(e) = self.store.save(value) {
            log(&format!("theme: {e}"));
            return;
        }
        let expression = expr::settings_update(&self.store.current_json());
        for entry in &mut self.entries {
            if !entry.session.is_closed() {
                let _ = self.hub.evaluate(&mut entry.session, &expression);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thread_selection_rules() {
        let keep = Some("aaaaaaaa-0000-0000-0000-000000000000".to_string());
        let pick = |v: Value| next_thread_id(keep.clone(), &v);
        assert_eq!(
            pick(json!({"threadId": "bbbbbbbb-0000-0000-0000-000000000000"})).as_deref(),
            Some("bbbbbbbb-0000-0000-0000-000000000000")
        );
        assert_eq!(
            pick(json!({"threadId": null, "auxiliaryConversationPresent": true})),
            keep
        );
        assert_eq!(
            pick(json!({"threadId": null, "auxiliaryConversationPresent": false})),
            None
        );
        assert_eq!(
            pick(json!({"threadId": "", "auxiliaryConversationPresent": "yes"})),
            None
        );
        assert_eq!(pick(Value::Null), None);
    }

    #[test]
    fn visible_ids_normalize() {
        let ids = vec!["B".to_string(), "a".to_string(), "b".to_string()];
        assert_eq!(normalized_ids(&ids), ["a", "b"]);
    }
}
