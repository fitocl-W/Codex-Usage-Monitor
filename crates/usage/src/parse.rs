//! Log-line parsing helpers that mirror the JavaScript semantics of usage-client.mjs
//! (`JSON.parse` + `?.`/`??`, `Number.isSafeInteger`, `Date.parse`, truthiness).

use serde_json::Value;
use std::fmt::Write as _;

/// `Number.MAX_SAFE_INTEGER`
const MAX_SAFE: f64 = 9_007_199_254_740_991.0;

/// `valid` in the JS: `Number.isSafeInteger(n) && n >= 0`.
pub(crate) fn valid(n: f64) -> bool {
    n.is_finite() && n.fract() == 0.0 && (0.0..=MAX_SAFE).contains(&n)
}

/// A JS property read: `None` for undefined *and* null (so `??` falls through).
pub(crate) fn nn<'a>(v: Option<&'a Value>, key: &str) -> Option<&'a Value> {
    v.and_then(|v| v.get(key)).filter(|v| !v.is_null())
}

/// `field(v, camel, snake)`: the camelCase value, else the snake_case one, if it is a valid count.
fn field(v: Option<&Value>, camel: &str, snake: &str) -> Option<f64> {
    nn(v, camel)
        .or_else(|| nn(v, snake))
        .and_then(Value::as_f64)
        .filter(|n| valid(*n))
        // -0 is a safe integer in JS and stringifies as 0.
        .map(|n| n + 0.0)
}

/// JS truthiness of a parsed JSON value.
pub(crate) fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_none_or(|x| x != 0.0 && !x.is_nan()),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

/// `/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i`
pub(crate) fn is_uuid(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b.iter().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => *c == b'-',
            _ => c.is_ascii_hexdigit(),
        })
}

/// `uuidTime`: the millisecond timestamp embedded in a UUIDv7.
fn uuid_time(id: &str) -> Option<f64> {
    if id.as_bytes().get(14) != Some(&b'7') {
        return None;
    }
    let hex: String = id.chars().filter(|c| *c != '-').take(12).collect();
    u64::from_str_radix(&hex, 16).ok().map(|n| n as f64)
}

/// `Date.parse(value)` for a JSON value. Only strings are parsed (Codex always writes
/// ISO strings); see [`date_parse`] for the accepted forms.
pub(crate) fn date_value(v: Option<&Value>) -> Option<f64> {
    v.and_then(Value::as_str).and_then(date_parse)
}

/// V8's `Date.parse` for the ISO date-time format (plus the lenient forms V8 accepts:
/// any number of fraction digits, `t`/`z` in lower case, a space before the time, `+HHmm`).
/// Deviation: a date-time without a zone is local time in JS; it is read as UTC here
/// (std has no time zone support, and Codex always writes `Z`).
pub(crate) fn date_parse(s: &str) -> Option<f64> {
    let b = s.as_bytes();
    let mut i = 0;
    let digits = |i: &mut usize, n: usize| -> Option<i64> {
        let part = b.get(*i..*i + n)?;
        if !part.iter().all(u8::is_ascii_digit) {
            return None;
        }
        *i += n;
        Some(part.iter().fold(0, |a, c| a * 10 + i64::from(c - b'0')))
    };
    let year = match b.first()? {
        sign @ (b'+' | b'-') => {
            i = 1;
            let y = digits(&mut i, 6)?;
            if *sign == b'-' {
                if y == 0 {
                    return None;
                }
                -y
            } else {
                y
            }
        }
        _ => digits(&mut i, 4)?,
    };
    let (mut month, mut day) = (1, 1);
    if b.get(i) == Some(&b'-') {
        i += 1;
        month = digits(&mut i, 2)?;
        if b.get(i) == Some(&b'-') {
            i += 1;
            day = digits(&mut i, 2)?;
        }
    }
    let (mut hour, mut minute, mut second, mut millis) = (0, 0, 0, 0);
    if matches!(b.get(i), Some(b'T' | b't' | b' ')) {
        i += 1;
        hour = digits(&mut i, 2)?;
        if b.get(i) != Some(&b':') {
            return None;
        }
        i += 1;
        minute = digits(&mut i, 2)?;
        if b.get(i) == Some(&b':') {
            i += 1;
            second = digits(&mut i, 2)?;
            if b.get(i) == Some(&b'.') {
                i += 1;
                let start = i;
                while b.get(i).is_some_and(u8::is_ascii_digit) {
                    i += 1;
                }
                if i == start {
                    return None;
                }
                // Milliseconds: the first three digits, truncated.
                millis = b[start..i]
                    .iter()
                    .chain(std::iter::repeat(&b'0'))
                    .take(3)
                    .fold(0, |a, c| a * 10 + i64::from(c - b'0'));
            }
        }
    }
    let mut offset = 0;
    match b.get(i) {
        Some(b'Z' | b'z') => i += 1,
        Some(sign @ (b'+' | b'-')) => {
            let negative = *sign == b'-';
            i += 1;
            let h = digits(&mut i, 2)?;
            if b.get(i) == Some(&b':') {
                i += 1;
            }
            let m = digits(&mut i, 2)?;
            if h > 23 || m > 59 {
                return None;
            }
            offset = (h * 60 + m) * 60_000 * if negative { -1 } else { 1 };
        }
        _ => {}
    }
    if i != b.len()
        || !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 24
        || minute > 59
        || second > 59
        || (hour == 24 && (minute, second, millis) != (0, 0, 0))
    {
        return None;
    }
    let days = days_from_civil(year, month, 1) + day - 1;
    let ms = days * 86_400_000 + hour * 3_600_000 + minute * 60_000 + second * 1000 + millis - offset;
    (ms.abs() <= 8_640_000_000_000_000).then_some(ms as f64)
}

/// Days since 1970-01-01 of a proleptic Gregorian date.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// One `token_count` event, as `parseLocalTokenUsageEvent` returns it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TokenEvent {
    pub timestamp: f64,
    pub total_tokens: Option<f64>,
    pub input_tokens: Option<f64>,
    pub cached_input_tokens: Option<f64>,
    pub output_tokens: Option<f64>,
    pub context_tokens: f64,
    pub context_window: Option<f64>,
}

/// `parseLocalTokenUsageEvent` on an already parsed line. The second value is the
/// event identity: the JS hashes `JSON.stringify([timestamp, last, total])`; here the
/// canonical text itself is the key (no hashing needed).
pub(crate) fn token_event(item: &Value) -> Option<(TokenEvent, String)> {
    let p = nn(Some(item), "payload");
    if item.get("type").and_then(Value::as_str) != Some("event_msg")
        || p.and_then(|p| p.get("type")).and_then(Value::as_str) != Some("token_count")
    {
        return None;
    }
    let timestamp = date_value(item.get("timestamp"))?;
    let info = nn(p, "info");
    let usage = nn(p, "tokenUsage");
    let last = nn(info, "last_token_usage").or_else(|| nn(usage, "last"));
    let total = nn(info, "total_token_usage").or_else(|| nn(usage, "total"));
    let tokens = field(last, "totalTokens", "total_tokens")?;
    let event = TokenEvent {
        timestamp,
        total_tokens: field(total, "totalTokens", "total_tokens"),
        input_tokens: field(last, "inputTokens", "input_tokens"),
        cached_input_tokens: field(last, "cachedInputTokens", "cached_input_tokens"),
        output_tokens: field(last, "outputTokens", "output_tokens"),
        context_tokens: tokens,
        context_window: field(info.or(usage), "modelContextWindow", "model_context_window"),
    };
    let mut identity = String::new();
    identity.push('[');
    canonical(&mut identity, &Value::from(timestamp));
    identity.push(',');
    canonical(&mut identity, last.unwrap_or(&Value::Null));
    identity.push(',');
    canonical(&mut identity, total.unwrap_or(&Value::Null));
    identity.push(']');
    Some((event, identity))
}

/// Serialization whose equality matches `JSON.stringify` equality: numbers compare by
/// their double value (JSON.parse reads every number as a double; -0 prints as 0).
/// Object keys follow serde_json's map order, so two objects that differ only in key
/// order count as equal here but not in JS; Codex writes one fixed key order.
fn canonical(out: &mut String, v: &Value) {
    match v {
        Value::Number(n) => {
            let _ = write!(out, "{:?}", n.as_f64().unwrap_or(f64::NAN) + 0.0);
        }
        Value::Array(a) => {
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                canonical(out, x);
            }
            out.push(']');
        }
        Value::Object(o) => {
            out.push('{');
            for (i, (k, x)) in o.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&Value::from(k.as_str()).to_string());
                out.push(':');
                canonical(out, x);
            }
            out.push('}');
        }
        other => out.push_str(&other.to_string()),
    }
}

/// Session identity from a log's `session_meta` line.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Meta {
    /// Lower-case session (thread) id.
    pub id: String,
    /// Forked sessions copy the parent's history; lines before `timestamp` are skipped.
    pub forked: bool,
    /// Session start in ms (UUIDv7 time, else the line's timestamp); NaN if unknown.
    pub timestamp: f64,
}

/// What `header` does with one line of the file head.
pub(crate) enum HeaderLine {
    Skip,
    Found(Meta),
    /// The JS would throw here (e.g. a `null` line), which makes `header` return null.
    Abort,
}

/// One line of `header`: `session_meta` with a UUID `payload.id`.
pub(crate) fn header_line(line: &str) -> HeaderLine {
    let Ok(item) = serde_json::from_str::<Value>(line) else {
        return HeaderLine::Skip;
    };
    if item.is_null() {
        return HeaderLine::Abort; // `null.type` throws
    }
    if item.get("type").and_then(Value::as_str) != Some("session_meta") {
        return HeaderLine::Skip;
    }
    let payload = nn(Some(&item), "payload");
    let id = match payload.and_then(|p| p.get("id")) {
        Some(Value::String(id)) if is_uuid(id) => id,
        // `UUID.test` stringifies; `[uuid]` passes the test, then `.toLowerCase()` throws.
        Some(Value::Array(a)) if array_is_uuid(a) => return HeaderLine::Abort,
        _ => return HeaderLine::Skip,
    };
    let forked = nn(payload, "forked_from_id")
        .or_else(|| nn(payload, "parent_session_id"))
        .or_else(|| nn(payload, "parent_thread_id"))
        .is_some_and(truthy);
    let timestamp = uuid_time(id)
        .or_else(|| date_value(item.get("timestamp")))
        .unwrap_or(f64::NAN);
    HeaderLine::Found(Meta { id: id.to_ascii_lowercase(), forked, timestamp })
}

fn array_is_uuid(a: &[Value]) -> bool {
    match a {
        [Value::String(s)] => is_uuid(s),
        [Value::Array(inner)] => array_is_uuid(inner),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn date_parse_matches_v8() {
        // Expected values printed by Node 24 (`Date.parse`) for zoned/date-only input.
        let cases: &[(&str, Option<f64>)] = &[
            ("2025-10-22T03:06:37.123Z", Some(1761102397123.0)),
            ("2025-10-22T03:06:37.123456Z", Some(1761102397123.0)),
            ("2025-10-22T03:06:37.1239Z", Some(1761102397123.0)),
            ("2025-10-22T03:06:37Z", Some(1761102397000.0)),
            ("2025-10-22T03:06Z", Some(1761102360000.0)),
            ("2025-10-22T03Z", None),
            ("2025-10-22", Some(1761091200000.0)),
            ("2025-10-22Z", Some(1761091200000.0)),
            ("2025-10", Some(1759276800000.0)),
            ("2025", Some(1735689600000.0)),
            ("2025-10-22T03:06:37.123+08:00", Some(1761073597123.0)),
            ("2025-10-22T03:06:37.123+0800", Some(1761073597123.0)),
            ("2025-10-22T03:06:37.123-00:00", Some(1761102397123.0)),
            ("2025-10-22T03:06:37.123+23:59", Some(1761016057123.0)),
            ("2025-10-22T03:06:37.123+24:00", None),
            ("2025-10-22T03:06:37.123+00:60", None),
            ("2025-10-22 03:06:37Z", Some(1761102397000.0)),
            ("2025-10-22t03:06:37z", Some(1761102397000.0)),
            ("2025-02-30T00:00:00Z", Some(1740873600000.0)),
            ("2025-02-31T00:00:00Z", Some(1740960000000.0)),
            ("2025-02-32T00:00:00Z", None),
            ("2025-13-01T00:00:00Z", None),
            ("2025-00-10", None),
            ("2025-10-00", None),
            ("2025-10-22T24:00:00Z", Some(1761177600000.0)),
            ("2025-10-22T24:00:00.001Z", None),
            ("2025-10-22T24:00:01Z", None),
            ("2025-10-22T23:60:00Z", None),
            ("2025-10-22T23:59:60Z", None),
            ("+002025-10-22T00:00:00Z", Some(1761091200000.0)),
            ("-000001-01-01T00:00:00Z", Some(-62198755200000.0)),
            ("-000000-01-01T00:00:00Z", None),
            ("+000000-01-01T00:00:00Z", Some(-62167219200000.0)),
            ("0000-01-01T00:00:00Z", Some(-62167219200000.0)),
            ("1969-12-31T23:59:59.999Z", Some(-1.0)),
            ("+275760-09-13T00:00:00Z", Some(8640000000000000.0)),
            ("+275760-09-13T00:00:00.001Z", None),
            ("-271821-04-20T00:00:00Z", Some(-8640000000000000.0)),
            ("-271821-04-19T23:59:59.999Z", None),
            ("275760-09-13T00:00:00Z", None),
            ("2025-10-22T03:06:37.Z", None),
            ("2025-10-22T03:06:37.1Z", Some(1761102397100.0)),
            ("2025-10-22T03:06.5Z", None),
            (" 2025-10-22T03:06:37Z", None),
            ("2025-10-22T03:06:37Z ", None),
            ("2025-1-2T03:06:37Z", None),
            ("2025-10-22T3:06:37Z", None),
            ("2025-10-22T03:06:37+08", None),
            ("2025-10-22T03:06:37.123ZZ", None),
            ("2025-10-22T03:06:37.123+08:", None),
            ("2025-10-22T03:06:37.123+8:00", None),
            ("2025-10-22T03:06:37,123Z", None),
            ("2025-10-22T03:06:37.123 +08:00", None),
            ("20251022T030637Z", None),
            ("", None),
        ];
        for (s, want) in cases {
            assert_eq!(date_parse(s), *want, "{s}");
        }
    }

    #[test]
    fn valid_counts() {
        assert!(valid(0.0) && valid(-0.0) && valid(MAX_SAFE));
        assert!(!valid(-1.0) && !valid(1.5) && !valid(MAX_SAFE + 1.0) && !valid(f64::INFINITY));
    }

    #[test]
    fn uuid_and_time() {
        assert!(is_uuid("019A0B1C-2D3E-7F40-8A1B-2C3D4E5F6A7B"));
        assert!(!is_uuid("019a0b1c-2d3e-7f40-8a1b-2c3d4e5f6a7"));
        assert!(!is_uuid("019a0b1c_2d3e-7f40-8a1b-2c3d4e5f6a7b"));
        assert_eq!(uuid_time("019a0b1c-2d3e-7f40-8a1b-2c3d4e5f6a7b"), Some(0x019a0b1c2d3e_i64 as f64));
        assert_eq!(uuid_time("019a0b1c-2d3e-4f40-8a1b-2c3d4e5f6a7b"), None);
    }

    #[test]
    fn identity_numbers_compare_like_js() {
        let a: Value = serde_json::from_str(
            r#"{"type":"event_msg","timestamp":"2025-01-01T00:00:00Z","payload":{"type":"token_count","info":{"last_token_usage":{"total_tokens":5.0}}}}"#,
        )
        .unwrap();
        let b: Value = serde_json::from_str(
            r#"{"type":"event_msg","timestamp":"2025-01-01T00:00:00.000Z","payload":{"type":"token_count","info":{"last_token_usage":{"total_tokens":5}}}}"#,
        )
        .unwrap();
        assert_eq!(token_event(&a).unwrap().1, token_event(&b).unwrap().1);
    }
}
