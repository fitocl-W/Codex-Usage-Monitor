//! Print `thread_view` for the given thread ids after a scan (parity check with the JS).
//! Usage: views <session root | -> <thread id>...   (`-` = default_session_root())
//! With `--stdin` before the root: one more forced scan per input line, one output line each.

use std::io::BufRead;

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let interactive = args.first().is_some_and(|a| a == "--stdin");
    if interactive {
        args.remove(0);
    }
    let root = match args.first().map(String::as_str) {
        None | Some("-") => cum_usage::default_session_root(),
        Some(root) => root.into(),
    };
    let ids: Vec<String> = args.into_iter().skip(1).collect();
    let mut tracker = cum_usage::Tracker::new(root);
    tracker.set_visible_thread_ids(&ids);
    let print = |tracker: &cum_usage::Tracker, changed: bool| {
        let views: serde_json::Map<String, serde_json::Value> =
            ids.iter().map(|id| (id.clone(), tracker.thread_view(Some(id)))).collect();
        println!("{}", serde_json::json!({"changed": changed, "views": views}));
    };
    let changed = tracker.refresh();
    print(&tracker, changed);
    if interactive {
        for _ in std::io::stdin().lock().lines() {
            tracker.request_immediate_scan();
            let changed = tracker.refresh();
            print(&tracker, changed);
        }
    }
}
