//! Renderer expressions, text-compatible with injector.mjs / current-thread.mjs.

use serde_json::Value;

pub const HOST_ID: &str = "codex-usage-monitor";
pub const STATE_KEY: &str = "__CODEX_USAGE_MONITOR_STATE__";
pub const PERSISTED_SETTINGS_KEY: &str = "__CODEX_USAGE_MONITOR_PERSISTED_SETTINGS__";
pub const SETTINGS_BINDING: &str = "__codexUsageMonitorSaveSettings";
pub const REFRESH_BINDING: &str = "__codexUsageMonitorRefreshNow";

/// JSON.stringify of a string.
fn js(text: &str) -> String {
    Value::from(text).to_string()
}

/// Milliseconds since the Unix epoch (Date.now()).
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// backendHeartbeatExpression
pub fn backend_heartbeat(pid: u32, now: u64) -> String {
    format!(
        r#"(() => {{
    const entries = window.__CODEX_USAGE_MONITOR_BACKENDS__ ||= {{}};
    for (const [key, value] of Object.entries(entries)) if (!value || {now} - value.at > 60000) delete entries[key];
    const value = {{ pid: {pid}, at: {now}, phase: document.getElementById({host}) ? "connected" : "waiting-composer" }};
    entries[{pid_key}] = value;
    window.__CODEX_USAGE_MONITOR_BACKEND__ = value;
    return value;
  }})()"#,
        host = js(HOST_ID),
        pid_key = js(&pid.to_string()),
    )
}

/// backendVerificationExpression
pub fn backend_verification(expected_pid: Option<u32>, now: u64) -> String {
    let expected = expected_pid.map_or_else(|| "null".to_string(), |pid| pid.to_string());
    format!(
        r#"(() => {{
    const expectedPid = {expected};
    const value = expectedPid === null ? window.__CODEX_USAGE_MONITOR_BACKEND__ : window.__CODEX_USAGE_MONITOR_BACKENDS__?.[String(expectedPid)];
    const age = typeof value?.at === "number" ? {now} - value.at : null;
    return {{ backendRunning: Boolean(value && Number.isSafeInteger(value.pid) && value.pid > 0 && (expectedPid === null || value.pid === expectedPid) && age !== null && age >= 0 && age <= 15000 && ["connected", "waiting-composer"].includes(value.phase)),
      pid: value?.pid || null, phase: value?.phase || null, heartbeatAgeMs: age,
      installed: Boolean(document.getElementById({host})?.shadowRoot) }};
  }})()"#,
        host = js(HOST_ID),
    )
}

/// settingsUpdateExpression; `settings_json` is `JSON.stringify(settings)` (may be `null`).
pub fn settings_update(settings_json: &str) -> String {
    format!(
        "(()=>window[{}]?.updateSettings?.({settings_json})||false)()",
        js(STATE_KEY)
    )
}

/// First half of applyMonitor: publish the persisted settings before the UI runs.
pub fn persisted_settings(settings_json: &str) -> String {
    format!("window[{}]={settings_json}", js(PERSISTED_SETTINGS_KEY))
}

/// The publish() update for one window.
pub fn update_usage(view: &Value) -> String {
    format!("window[{}]?.updateUsage?.({view})", js(STATE_KEY))
}

/// runOnce --remove.
pub fn cleanup() -> String {
    format!("window[{}]?.cleanup?.()", js(STATE_KEY))
}

/// currentThreadSelectionExpression around ui/select-current-thread.js. The file starts
/// with a `//` comment line and may end with `;`, so it gets its own lines.
pub fn select_thread(script: &str) -> String {
    format!("(() => {{ const selectCurrentCodexThread =\n{script}\n;\nreturn selectCurrentCodexThread(document);\n}})()")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn builders_match_js_text() {
        let hb = backend_heartbeat(4242, 1_700_000_000_000);
        assert!(hb.contains("pid: 4242, at: 1700000000000"));
        assert!(hb.contains(r#"entries["4242"] = value;"#));
        assert!(hb.contains(r#"document.getElementById("codex-usage-monitor")"#));
        assert!(hb.contains("1700000000000 - value.at > 60000"));
        let v = backend_verification(None, 5);
        assert!(v.contains("const expectedPid = null;"));
        assert!(v.contains("const age = typeof value?.at === \"number\" ? 5 - value.at : null;"));
        assert!(backend_verification(Some(77), 5).contains("const expectedPid = 77;"));
        assert_eq!(
            settings_update("null"),
            r#"(()=>window["__CODEX_USAGE_MONITOR_STATE__"]?.updateSettings?.(null)||false)()"#
        );
        assert_eq!(
            persisted_settings(r#"{"schemaVersion":2}"#),
            r#"window["__CODEX_USAGE_MONITOR_PERSISTED_SETTINGS__"]={"schemaVersion":2}"#
        );
        assert_eq!(
            update_usage(&json!({"currentThreadId": null})),
            r#"window["__CODEX_USAGE_MONITOR_STATE__"]?.updateUsage?.({"currentThreadId":null})"#
        );
        assert_eq!(
            cleanup(),
            r#"window["__CODEX_USAGE_MONITOR_STATE__"]?.cleanup?.()"#
        );
    }

    #[test]
    fn select_thread_wrapper_survives_comment_and_semicolon() {
        let script = "// leading comment\n(function f(d) { return d; });";
        let expr = select_thread(script);
        assert!(expr.starts_with(
            "(() => { const selectCurrentCodexThread =\n// leading comment\n(function"
        ));
        assert!(expr.ends_with("});\n;\nreturn selectCurrentCodexThread(document);\n})()"));
    }
}
