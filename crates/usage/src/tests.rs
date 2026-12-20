use super::*;
use serde_json::json;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

const A: &str = "019a0b1c-2d3e-7f40-8a1b-2c3d4e5f6a7b";
const B: &str = "8c1f6a2e-3b4d-4e5f-9a0b-1c2d3e4f5a6b";

/// A scratch session root, removed on drop.
struct Root(PathBuf);
impl Root {
    fn new() -> Root {
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = env::temp_dir().join(format!(
            "cum-usage-test-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("2025").join("10").join("22")).unwrap();
        Root(dir)
    }
    fn file(&self, name: &str) -> PathBuf {
        self.0.join("2025").join("10").join("22").join(name)
    }
}
impl Drop for Root {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn append(path: &Path, text: &str) {
    OpenOptions::new().create(true).append(true).open(path).unwrap().write_all(text.as_bytes()).unwrap();
}

fn meta_line(id: &str, ts: &str, forked: bool) -> String {
    let mut payload = json!({"id": id, "timestamp": ts});
    if forked {
        payload["forked_from_id"] = json!(B);
    }
    json!({"timestamp": ts, "type": "session_meta", "payload": payload}).to_string() + "\n"
}

/// token_count in the current snake_case shape.
fn snake(ts: &str, last: [u64; 4], total: u64, window: u64) -> String {
    let [input, cached, output, tokens] = last;
    json!({"timestamp": ts, "type": "event_msg", "payload": {"type": "token_count", "info": {
        "total_token_usage": {"input_tokens": 0, "total_tokens": total},
        "last_token_usage": {"input_tokens": input, "cached_input_tokens": cached, "output_tokens": output, "total_tokens": tokens},
        "model_context_window": window}}})
    .to_string()
        + "\n"
}

/// token_count in the app-server camelCase shape.
fn camel(ts: &str, last: [u64; 4], total: u64, window: u64) -> String {
    let [input, cached, output, tokens] = last;
    json!({"timestamp": ts, "type": "event_msg", "payload": {"type": "token_count", "tokenUsage": {
        "total": {"totalTokens": total},
        "last": {"inputTokens": input, "cachedInputTokens": cached, "outputTokens": output, "totalTokens": tokens},
        "modelContextWindow": window}}})
    .to_string()
        + "\n"
}

fn status_line(ts: &str, kind: &str) -> String {
    if kind == "turn_context" {
        json!({"timestamp": ts, "type": "turn_context", "payload": {"cwd": "x"}}).to_string() + "\n"
    } else {
        json!({"timestamp": ts, "type": "event_msg", "payload": {"type": kind}}).to_string() + "\n"
    }
}

fn tracker(root: &Root, ids: &[&str], now: Instant) -> Tracker {
    let mut t = Tracker::new(root.0.clone());
    t.set_visible_at(&ids.iter().map(|s| s.to_string()).collect::<Vec<_>>(), now);
    t
}

fn details(t: &Tracker, id: &str) -> Value {
    t.thread_view(Some(id))["tokenDetails"].clone()
}

#[test]
fn camel_and_snake_events_sum_and_skip_duplicates() {
    let root = Root::new();
    let f = root.file("rollout-a.jsonl");
    append(&f, &meta_line(A, "2025-10-22T00:00:00Z", false));
    append(&f, &snake("2025-10-22T00:00:01Z", [100, 40, 10, 110], 110, 1000));
    // Exact duplicate line: same identity, counted once.
    append(&f, &snake("2025-10-22T00:00:01Z", [100, 40, 10, 110], 110, 1000));
    // Same cumulative total as the previous event: skipped in the sums.
    append(&f, &snake("2025-10-22T00:00:02Z", [7, 7, 7, 7], 110, 1000));
    append(&f, &camel("2025-10-22T00:00:03Z", [200, 50, 20, 220], 330, 2000));
    let now = Instant::now();
    let mut t = tracker(&root, &[A], now);
    assert!(t.refresh_at(now));
    assert_eq!(
        t.thread_view(Some(A)),
        json!({"currentThreadId": A, "tokenDetails": {"inputTokens": 300, "cachedInputTokens": 90,
            "uncachedInputTokens": 210, "outputTokens": 30, "contextTokens": 220, "contextWindow": 2000},
            "status": "idle"})
    );
    assert_eq!(t.stats[A].events.len(), 3);
    // Unchanged on the next scan.
    t.request_immediate_at(now);
    assert!(!t.refresh_at(now));
}

#[test]
fn unknown_counts_become_null() {
    let root = Root::new();
    let f = root.file("rollout-a.jsonl");
    append(&f, &meta_line(A, "2025-10-22T00:00:00Z", false));
    // No cached count, an invalid output count, no context window, no total.
    append(
        &f,
        &(json!({"timestamp": "2025-10-22T00:00:01Z", "type": "event_msg", "payload": {"type": "token_count",
        "info": {"last_token_usage": {"input_tokens": 5, "output_tokens": -1, "total_tokens": 9}}}})
        .to_string()
            + "\n"),
    );
    // Missing total_tokens: not an event at all.
    append(
        &f,
        &(json!({"timestamp": "2025-10-22T00:00:02Z", "type": "event_msg", "payload": {"type": "token_count",
        "info": {"last_token_usage": {"input_tokens": 5}}}})
        .to_string()
            + "\n"),
    );
    let now = Instant::now();
    let mut t = tracker(&root, &[A], now);
    t.refresh_at(now);
    assert_eq!(
        details(&t, A),
        json!({"inputTokens": 5, "cachedInputTokens": null, "uncachedInputTokens": null,
            "outputTokens": null, "contextTokens": 9, "contextWindow": null})
    );
}

#[test]
fn partial_trailing_line_waits_for_newline() {
    let root = Root::new();
    let f = root.file("rollout-a.jsonl");
    append(&f, &meta_line(A, "2025-10-22T00:00:00Z", false));
    let line = snake("2025-10-22T00:00:01Z", [1, 0, 1, 2], 2, 10);
    let (head, tail) = line.split_at(30);
    append(&f, head);
    let now = Instant::now();
    let mut t = tracker(&root, &[A], now);
    assert!(t.refresh_at(now));
    assert_eq!(details(&t, A)["contextTokens"], Value::Null);
    append(&f, tail);
    t.request_immediate_at(now);
    assert!(t.refresh_at(now));
    assert_eq!(details(&t, A)["contextTokens"], json!(2));
}

#[test]
fn turn_status_transitions() {
    let root = Root::new();
    let f = root.file("rollout-a.jsonl");
    append(&f, &meta_line(A, "2025-10-22T00:00:00Z", false));
    let now = Instant::now();
    let mut t = tracker(&root, &[A], now);
    let mut step = |line: String, want: &str| {
        append(&f, &line);
        t.request_immediate_at(now);
        t.refresh_at(now);
        assert_eq!(t.thread_view(Some(A))["status"], json!(want), "{line}");
    };
    step(status_line("2025-10-22T00:00:01Z", "task_started"), "running");
    step(status_line("2025-10-22T00:00:02Z", "task_complete"), "idle");
    step(status_line("2025-10-22T00:00:03Z", "turn_context"), "running");
    step(status_line("2025-10-22T00:00:04Z", "turn_aborted"), "idle");
    // Older than the last status change: ignored.
    step(status_line("2025-10-22T00:00:03Z", "task_started"), "idle");
    // Same timestamp: applies.
    step(status_line("2025-10-22T00:00:04Z", "task_started"), "running");
    assert_eq!(t.next_scan_delay(), ACTIVE_SCAN);
}

#[test]
fn forked_session_skips_copied_history() {
    let root = Root::new();
    let f = root.file("rollout-fork.jsonl");
    // UUIDv7 time of A: 0x019a0b1c2d3e ms.
    let start = 0x019a0b1c2d3e_i64;
    let iso = |ms: i64| {
        let s = ms / 1000;
        let (days, secs) = (s.div_euclid(86400), s.rem_euclid(86400));
        // days → civil date (inverse of days_from_civil), good enough for the test.
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        let y = yoe + era * 400 + i64::from(m <= 2);
        format!(
            "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z",
            secs / 3600,
            secs / 60 % 60,
            secs % 60,
            ms.rem_euclid(1000)
        )
    };
    assert_eq!(parse::date_parse(&iso(start)), Some(start as f64));
    append(&f, &meta_line(A, &iso(start - 5000), true));
    append(&f, &snake(&iso(start - 1000), [1000, 0, 0, 1000], 1000, 10));
    append(&f, &status_line(&iso(start - 1000), "task_started"));
    append(&f, &snake(&iso(start + 1000), [5, 0, 1, 6], 1006, 10));
    let now = Instant::now();
    let mut t = tracker(&root, &[A], now);
    t.refresh_at(now);
    assert_eq!(details(&t, A)["inputTokens"], json!(5));
    assert_eq!(t.thread_view(Some(A))["status"], json!("idle"));
}

#[test]
fn truncation_and_replacement_rebuild() {
    let root = Root::new();
    let f = root.file("rollout-a.jsonl");
    append(&f, &meta_line(A, "2025-10-22T00:00:00Z", false));
    append(&f, &snake("2025-10-22T00:00:01Z", [100, 0, 0, 100], 100, 10));
    append(&f, &snake("2025-10-22T00:00:02Z", [100, 0, 0, 100], 200, 10));
    let now = Instant::now();
    let mut t = tracker(&root, &[A], now);
    t.refresh_at(now);
    assert_eq!(details(&t, A)["inputTokens"], json!(200));

    // Truncated in place.
    fs::write(&f, meta_line(A, "2025-10-22T00:00:00Z", false) + &snake("2025-10-22T00:00:05Z", [3, 0, 0, 3], 3, 10))
        .unwrap();
    t.request_immediate_at(now);
    assert!(t.refresh_at(now));
    assert_eq!(details(&t, A)["inputTokens"], json!(3));

    // Deleted and recreated larger: a new file identity.
    fs::remove_file(&f).unwrap();
    let mut text = meta_line(A, "2025-10-22T00:00:00Z", false);
    for i in 0..5 {
        text += &snake(&format!("2025-10-22T00:01:0{i}Z"), [10, 0, 0, 10], 10 + i, 10);
    }
    fs::write(&f, text).unwrap();
    t.request_immediate_at(now);
    assert!(t.refresh_at(now));
    assert_eq!(details(&t, A)["inputTokens"], json!(50));

    // Deleted: the thread's events go away.
    fs::remove_file(&f).unwrap();
    t.request_immediate_at(now);
    assert!(t.refresh_at(now));
    assert_eq!(details(&t, A)["inputTokens"], Value::Null);
    assert!(t.files.is_empty());
}

#[test]
fn discovery_every_four_seconds_and_schedule() {
    let root = Root::new();
    let now = Instant::now();
    let mut t = tracker(&root, &[A, B], now);
    // First refresh: always reports (nothing serialized yet).
    assert!(t.refresh_at(now));
    assert_eq!(t.next_scan_at, Some(now + ACTIVE_SCAN)); // set_visible counted as activity

    let f = root.file("rollout-b.jsonl");
    append(&f, &meta_line(B, "2025-10-22T00:00:00Z", false));
    append(&f, &snake("2025-10-22T00:00:01Z", [1, 0, 1, 2], 2, 10));
    // Not due yet.
    assert!(!t.refresh_at(now + Duration::from_millis(500)));
    // Due, but the root was discovered < 4 s ago.
    assert!(!t.refresh_at(now + Duration::from_millis(1000)));
    assert!(t.refresh_at(now + Duration::from_millis(4000)));
    assert_eq!(details(&t, B)["contextTokens"], json!(2));
    // Activity ages out after 15 s: idle cadence.
    let later = now + Duration::from_secs(30);
    assert_eq!(t.delay_at(later), IDLE_SCAN);
    assert!(!t.refresh_at(later));
    assert_eq!(t.next_scan_at, Some(later + IDLE_SCAN));
    assert!(!t.refresh_at(later + Duration::from_millis(3999)));
}

#[test]
fn visible_ids_and_views() {
    let root = Root::new();
    let mut t = Tracker::new(root.0.clone());
    let ids = [A.to_uppercase(), "not-a-uuid".into(), B.into(), A.into()];
    assert!(t.set_visible_thread_ids(&ids));
    assert_eq!(t.visible, {
        let mut v = vec![A.to_string(), B.to_string()];
        v.sort();
        v
    });
    assert!(!t.set_visible_thread_ids(&[B.into(), A.into()]));
    assert!(t.refresh());
    assert_eq!(
        t.thread_view(None),
        json!({"currentThreadId": null, "tokenDetails": {"inputTokens": null, "cachedInputTokens": null,
            "uncachedInputTokens": null, "outputTokens": null, "contextTokens": null, "contextWindow": null},
            "status": "idle"})
    );
    assert_eq!(t.thread_view(Some(""))["currentThreadId"], Value::Null);
    let view = t.thread_view(Some(A));
    assert_eq!(view["currentThreadId"], json!(A));
    // Key order follows the JS object (when serde_json keeps insertion order).
    let keys: Vec<_> = view["tokenDetails"].as_object().unwrap().keys().cloned().collect();
    assert_eq!(keys.len(), 6);
    assert_eq!(t.serialized.as_deref().map(|s| s.contains(A)), Some(true));
}

#[test]
fn null_line_before_meta_hides_the_log() {
    let root = Root::new();
    let f = root.file("rollout-a.jsonl");
    append(&f, "null\n");
    append(&f, &meta_line(A, "2025-10-22T00:00:00Z", false));
    append(&f, &snake("2025-10-22T00:00:01Z", [1, 0, 1, 2], 2, 10));
    let now = Instant::now();
    let mut t = tracker(&root, &[A], now);
    t.refresh_at(now);
    assert_eq!(details(&t, A)["contextTokens"], Value::Null);
}

#[test]
fn default_root_prefers_env() {
    // Only checks the shape; env vars are process-wide, so do not set them here.
    assert!(default_session_root().ends_with("sessions") || env::var_os("CODEX_USAGE_SESSION_ROOT").is_some());
}
