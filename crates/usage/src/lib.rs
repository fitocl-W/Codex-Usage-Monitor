//! Codex session-log usage tracking (port of scripts/usage-client.mjs and
//! scripts/usage/scheduling.mjs). Contract: docs/ARCHITECTURE.md.
//!
//! The JS ran its own timer and called `onUpdate`; here the caller's loop calls
//! [`Tracker::refresh`], which scans when a scan is due and returns true exactly when the
//! JS would have called `onUpdate`.

mod fsys;
mod parse;

use parse::{date_value, nn, token_event, valid, Meta, TokenEvent};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// Logs are rediscovered at most this often.
const DISCOVERY_INTERVAL: Duration = Duration::from_millis(4000);
/// `LOCAL_TOKEN_ACTIVE_SCAN_MS`, `LOCAL_TOKEN_IDLE_SCAN_MS`, `LOCAL_TOKEN_ACTIVE_WINDOW_MS`
const ACTIVE_SCAN: Duration = Duration::from_millis(750);
const IDLE_SCAN: Duration = Duration::from_millis(4000);
const ACTIVE_WINDOW: Duration = Duration::from_millis(15000);
/// Bytes read per `readSync`.
const READ_CHUNK: u64 = 262_144;
/// Only lines containing one of these are parsed at all.
const MARKERS: [&str; 5] = [
    "\"token_count\"",
    "\"task_started\"",
    "\"task_complete\"",
    "\"turn_aborted\"",
    "\"turn_context\"",
];

/// CODEX_USAGE_SESSION_ROOT, else (CODEX_HOME | %USERPROFILE%\.codex)\sessions
pub fn default_session_root() -> PathBuf {
    let var = |name| env::var_os(name).filter(|v| !v.is_empty());
    if let Some(root) = var("CODEX_USAGE_SESSION_ROOT") {
        return root.into();
    }
    let home = var("CODEX_HOME").map(PathBuf::from).unwrap_or_else(|| {
        // os.homedir(): USERPROFILE on Windows, HOME elsewhere.
        let profile = var(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
        #[allow(deprecated)]
        let home = profile.map(PathBuf::from).or_else(env::home_dir).unwrap_or_default();
        home.join(".codex")
    });
    home.join("sessions")
}

/// Per-thread token events and turn status (`turnCacheStats` entry).
#[derive(Default)]
struct Stats {
    /// Events in insertion order (`order` in the JS is the index here).
    events: Vec<TokenEvent>,
    identities: HashSet<String>,
    running: bool,
    status_at: f64,
}

/// A log being followed.
struct FileState {
    path: PathBuf,
    meta: Meta,
    offset: u64,
    id: fsys::FileId,
    /// Bytes after the last newline, waiting for the rest of their line.
    partial: Vec<u8>,
}

/// Incremental reader of the Codex session logs of the visible threads (`LocalSessionTracker`).
pub struct Tracker {
    session_root: PathBuf,
    /// Sorted, lower-case, unique.
    visible: Vec<String>,
    stats: HashMap<String, Stats>,
    /// In discovery order, like the JS `Map`.
    files: Vec<FileState>,
    headers: HashMap<PathBuf, Meta>,
    discovered_at: Option<Instant>,
    last_activity_at: Option<Instant>,
    /// A scan was requested (`requestImmediateScan`); the first scan is always due.
    immediate: bool,
    next_scan_at: Option<Instant>,
    serialized: Option<String>,
}

impl Tracker {
    /// A tracker over `session_root` with no visible threads. The first `refresh` scans.
    pub fn new(session_root: PathBuf) -> Tracker {
        Tracker {
            session_root,
            visible: Vec::new(),
            stats: HashMap::new(),
            files: Vec::new(),
            headers: HashMap::new(),
            discovered_at: None,
            last_activity_at: None,
            immediate: true,
            next_scan_at: None,
            serialized: None,
        }
    }

    /// Threads currently shown in Codex windows. Returns true if the set changed
    /// (and forces rediscovery + an immediate scan, like the JS).
    pub fn set_visible_thread_ids(&mut self, ids: &[String]) -> bool {
        self.set_visible_at(ids, Instant::now())
    }

    fn set_visible_at(&mut self, ids: &[String], now: Instant) -> bool {
        let mut next: Vec<String> =
            ids.iter().filter(|id| parse::is_uuid(id)).map(|id| id.to_ascii_lowercase()).collect();
        next.sort();
        next.dedup();
        if next == self.visible {
            return false;
        }
        self.visible = next;
        self.discovered_at = None;
        self.request_immediate_at(now);
        true
    }

    /// The next `refresh` scans regardless of the schedule (and counts as activity).
    pub fn request_immediate_scan(&mut self) {
        self.request_immediate_at(Instant::now());
    }

    fn request_immediate_at(&mut self, now: Instant) {
        self.last_activity_at = Some(now);
        self.immediate = true;
    }

    /// Scan now if a scan is due (or was requested). Returns true when the
    /// serialized views of the visible threads changed since the last refresh.
    /// A scan is due [`next_scan_delay`](Self::next_scan_delay) after the previous one.
    pub fn refresh(&mut self) -> bool {
        self.refresh_at(Instant::now())
    }

    fn refresh_at(&mut self, now: Instant) -> bool {
        if !self.immediate && self.next_scan_at.is_some_and(|due| now < due) {
            return false;
        }
        self.immediate = false;
        let scanned = self.scan(now);
        // scheduleNextScan runs after every refresh, failed or not.
        self.next_scan_at = Some(now + self.delay_at(now));
        match scanned {
            Ok(serial) if self.serialized.as_ref() != Some(&serial) => {
                self.serialized = Some(serial);
                true
            }
            Ok(_) => false,
            // The JS logged the rejected refresh and kept its last view.
            Err(_) => false,
        }
    }

    /// The exact JSON `threadUsageView(id)` produces:
    /// {"currentThreadId": id|null, "tokenDetails": {inputTokens, cachedInputTokens,
    ///  uncachedInputTokens, outputTokens, contextTokens, contextWindow} (numbers or null),
    ///  "status": "running"|"idle"}
    pub fn thread_view(&self, thread_id: Option<&str>) -> Value {
        let id = thread_id.filter(|id| !id.is_empty());
        let stats = id.and_then(|id| self.stats.get(id));
        let mut view = Map::new();
        view.insert("currentThreadId".into(), id.map_or(Value::Null, Value::from));
        view.insert("tokenDetails".into(), token_details(stats));
        let running = stats.is_some_and(|s| s.running);
        view.insert("status".into(), (if running { "running" } else { "idle" }).into());
        Value::Object(view)
    }

    /// localTokenNextScanDelay: 750 ms while active/generating, else 4000 ms.
    pub fn next_scan_delay(&self) -> Duration {
        self.delay_at(Instant::now())
    }

    fn delay_at(&self, now: Instant) -> Duration {
        let generating = self.visible.iter().any(|id| self.stats.get(id).is_some_and(|s| s.running));
        let recent = self
            .last_activity_at
            .is_some_and(|at| now.saturating_duration_since(at) <= ACTIVE_WINDOW);
        if generating || recent {
            ACTIVE_SCAN
        } else {
            IDLE_SCAN
        }
    }

    fn is_visible(&self, id: &str) -> bool {
        self.visible.binary_search_by(|v| v.as_str().cmp(id)).is_ok()
    }

    /// One JS `refresh()` body; returns the serialized view. An error is what made the
    /// JS promise reject (unexpected I/O errors); work done before it is kept, as there.
    fn scan(&mut self, now: Instant) -> io::Result<String> {
        if self.discovered_at.is_none_or(|at| now.saturating_duration_since(at) >= DISCOVERY_INTERVAL) {
            self.discovered_at = Some(now);
            for file in fsys::discover(&self.session_root) {
                let meta = match self.headers.get(&file) {
                    Some(meta) => meta.clone(),
                    None => match fsys::header(&file) {
                        Some(meta) => {
                            self.headers.insert(file.clone(), meta.clone());
                            meta
                        }
                        None => continue,
                    },
                };
                if !self.is_visible(&meta.id) || self.files.iter().any(|f| f.path == file) {
                    continue;
                }
                let st = fsys::stat(&file)?;
                self.files.push(FileState { path: file, meta, offset: 0, id: st.id, partial: Vec::new() });
            }
        }

        // Truncated, replaced or deleted logs: rebuild their thread from scratch.
        let mut rebuild: Vec<String> = Vec::new();
        let mut i = 0;
        while i < self.files.len() {
            let file = &self.files[i];
            if self.is_visible(&file.meta.id) {
                let changed = match fsys::stat(&file.path) {
                    Ok(st) => st.size < file.offset || st.id != file.id,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {
                        let file = self.files.remove(i);
                        self.headers.remove(&file.path);
                        if !rebuild.contains(&file.meta.id) {
                            rebuild.push(file.meta.id);
                        }
                        continue;
                    }
                    Err(e) => return Err(e),
                };
                if changed && !rebuild.contains(&file.meta.id) {
                    rebuild.push(file.meta.id.clone());
                }
            }
            i += 1;
        }
        for id in &rebuild {
            self.stats.remove(id);
            for file in self.files.iter_mut().filter(|f| &f.meta.id == id) {
                file.offset = 0;
                file.partial.clear();
                if let Ok(st) = fsys::stat(&file.path) {
                    file.id = st.id;
                }
            }
        }

        for i in 0..self.files.len() {
            if self.is_visible(&self.files[i].meta.id) {
                let file = &mut self.files[i];
                if read(file, &mut self.stats)? {
                    self.last_activity_at = Some(now);
                }
            }
        }

        let mut threads = Map::new();
        for id in &self.visible {
            threads.insert(id.clone(), self.thread_view(Some(id)));
        }
        let mut view = Map::new();
        view.insert("threads".into(), Value::Object(threads));
        Ok(Value::Object(view).to_string())
    }
}

/// `read(file, state)`: consume the complete lines appended since the last read.
/// Returns whether new bytes were read (`lastActivityAt`). Missing or inaccessible
/// files are skipped like the JS (ENOENT/EACCES/EPERM); other errors abort the scan.
fn read(file: &mut FileState, stats: &mut HashMap<String, Stats>) -> io::Result<bool> {
    let result = (|| -> io::Result<bool> {
        let st = fsys::stat(&file.path)?;
        if st.size < file.offset || st.id != file.id {
            file.offset = 0;
            file.partial.clear();
            stats.remove(&file.meta.id);
            file.id = st.id;
        }
        if st.size == file.offset {
            return Ok(false);
        }
        let mut handle = fs::File::open(&file.path)?;
        let end = st.size;
        let mut chunk = Vec::new();
        while file.offset < end {
            chunk.resize((end - file.offset).min(READ_CHUNK) as usize, 0);
            handle.seek(SeekFrom::Start(file.offset))?;
            let length = handle.read(&mut chunk)?;
            if length == 0 {
                break;
            }
            file.offset += length as u64;
            // The carried-over partial line has no newline; only search the new bytes.
            let mut search = file.partial.len();
            file.partial.extend_from_slice(&chunk[..length]);
            let mut start = 0;
            while let Some(pos) = file.partial[search..].iter().position(|b| *b == b'\n') {
                let line = String::from_utf8_lossy(&file.partial[start..search + pos]);
                consume(stats, &file.meta, &line);
                start = search + pos + 1;
                search = start;
            }
            file.partial.drain(..start);
        }
        Ok(true)
    })();
    match result {
        Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied) => Ok(false),
        other => other,
    }
}

/// `consume(state, line)`: turn status and token events of one log line.
fn consume(stats: &mut HashMap<String, Stats>, meta: &Meta, line: &str) {
    if !MARKERS.iter().any(|m| line.contains(m)) {
        return;
    }
    let Ok(item) = serde_json::from_str::<Value>(line) else { return };
    let Some(timestamp) = date_value(item.get("timestamp")) else { return };
    // Forked logs start with a copy of the parent's history; skip it.
    if meta.forked && timestamp < meta.timestamp {
        return;
    }
    let s = stats.entry(meta.id.clone()).or_default();
    let item_type = item.get("type").and_then(Value::as_str);
    let p_type = nn(Some(&item), "payload").and_then(|p| p.get("type")).and_then(Value::as_str);
    let turn_event = matches!(p_type, Some("task_started" | "task_complete" | "turn_aborted"));
    if (item_type == Some("turn_context") || (item_type == Some("event_msg") && turn_event)) && timestamp >= s.status_at {
        s.running = item_type == Some("turn_context") || p_type == Some("task_started");
        s.status_at = timestamp;
    }
    if let Some((event, identity)) = token_event(&item) {
        if s.identities.insert(identity) {
            s.events.push(event);
        }
    }
}

/// `taskTokenDetails`: the thread's token totals, skipping events whose cumulative total
/// repeats the previous one (Codex logs some usage twice). Sums use doubles like the JS.
fn token_details(stats: Option<&Stats>) -> Value {
    let mut details = Map::new();
    let mut put = |key: &str, v: Option<f64>| {
        details.insert(key.into(), v.map_or(Value::Null, |n| Value::from(n as u64)));
    };
    let Some(stats) = stats.filter(|s| !s.events.is_empty()) else {
        for key in DETAIL_KEYS {
            put(key, None);
        }
        return Value::Object(details);
    };
    let mut events: Vec<&TokenEvent> = stats.events.iter().collect();
    events.sort_by(|a, b| a.timestamp.total_cmp(&b.timestamp)); // stable: ties keep `order`
    let mut previous = None;
    let (mut input, mut cached, mut output) = (0.0, 0.0, 0.0);
    let (mut input_known, mut cached_known, mut output_known) = (true, true, true);
    for e in &events {
        if e.total_tokens.is_some() && e.total_tokens == previous {
            continue;
        }
        if e.total_tokens.is_some() {
            previous = e.total_tokens;
        }
        input_known &= e.input_tokens.is_some();
        cached_known &= e.cached_input_tokens.is_some();
        output_known &= e.output_tokens.is_some();
        input += e.input_tokens.unwrap_or(0.0);
        cached += e.cached_input_tokens.unwrap_or(0.0);
        output += e.output_tokens.unwrap_or(0.0);
    }
    let latest = events[events.len() - 1];
    let uncached = input - cached;
    put("inputTokens", (input_known && valid(input)).then_some(input));
    put("cachedInputTokens", (cached_known && valid(cached)).then_some(cached));
    put(
        "uncachedInputTokens",
        (input_known && cached_known && cached <= input && valid(uncached)).then_some(uncached),
    );
    put("outputTokens", (output_known && valid(output)).then_some(output));
    put("contextTokens", Some(latest.context_tokens));
    put("contextWindow", latest.context_window);
    Value::Object(details)
}

const DETAIL_KEYS: [&str; 6] = [
    "inputTokens",
    "cachedInputTokens",
    "uncachedInputTokens",
    "outputTokens",
    "contextTokens",
    "contextWindow",
];

#[cfg(test)]
mod tests;
