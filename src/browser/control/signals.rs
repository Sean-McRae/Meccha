//! Pyris's own signals back to the driving agent (Part A §3): the visual
//! tracker's state (its fingerprinting is WP4's `capture::shot::visual_track`),
//! the action history and its loop signal, and the latency log. These are outputs the agent reads, so
//! their shapes and thresholds are kept exactly.

use super::super::daemon_state::{now, DaemonState, VisualState};
use super::super::pyfmt::{py_json, py_round, py_trunc_chars};
use serde_json::{json, Map, Value};
use std::io::Write;
use std::path::Path;

// ---------------------------------------------------------------------------
// Params digest

/// `json.dumps(v, sort_keys=True, ensure_ascii=False)`: Python separators,
/// float repr, keys sorted by code point, non-ASCII kept.
fn py_json_sorted_unicode(v: &Value, out: &mut String) {
    match v {
        Value::String(s) => {
            out.push('"');
            for c in s.chars() {
                match c {
                    '"' => out.push_str("\\\""),
                    '\\' => out.push_str("\\\\"),
                    '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"),
                    '\t' => out.push_str("\\t"),
                    '\u{08}' => out.push_str("\\b"),
                    '\u{0c}' => out.push_str("\\f"),
                    c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
                    c => out.push(c),
                }
            }
            out.push('"');
        }
        Value::Array(a) => {
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                py_json_sorted_unicode(x, out);
            }
            out.push(']');
        }
        Value::Object(o) => {
            let mut keys: Vec<&String> = o.keys().collect();
            keys.sort();
            out.push('{');
            for (i, k) in keys.into_iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                py_json_sorted_unicode(&Value::String(k.clone()), out);
                out.push_str(": ");
                py_json_sorted_unicode(&o[k], out);
            }
            out.push('}');
        }
        other => out.push_str(&py_json(other)),
    }
}

/// pyris: `_params_digest`: sorted-key JSON, cut to 157 code points + `...`
/// past 160.
pub fn params_digest(params: &Value) -> String {
    let mut s = String::new();
    py_json_sorted_unicode(params, &mut s);
    if s.chars().count() > 160 {
        format!("{}...", py_trunc_chars(&s, 157))
    } else {
        s
    }
}

// ---------------------------------------------------------------------------
// Visual tracking

/// pyris: `_fresh_visual`.
pub fn fresh_visual() -> VisualState {
    VisualState::default()
}

// pyris `_visual_track` itself (the 128x80 fingerprint behind `/shot`'s
// `visual`) is WP4's `capture::shot::visual_track`; the act count it reads
// is kept by [`record_history`].

// ---------------------------------------------------------------------------
// History and the loop signal

/// pyris: `_record_history`: counts one act for the visual tracker and
/// appends `{ts, via, action, params, ok, url, ms}` to the bounded history.
pub fn record_history(state: &DaemonState, via: &str, action: &Value, params: &Value, ok: bool, total_ms: f64) {
    state.visual.lock().unwrap().acts += 1;
    let url = state.session.lock().unwrap().last_url.clone();
    let mut rec = Map::new();
    rec.insert("ts".into(), json!(py_round(now(), 3)));
    rec.insert("via".into(), json!(via));
    rec.insert("action".into(), action.clone());
    rec.insert("params".into(), json!(params_digest(params)));
    rec.insert("ok".into(), json!(ok));
    rec.insert("url".into(), json!(url));
    rec.insert("ms".into(), json!(py_round(total_ms, 1)));
    state.push_history(Value::Object(rec));
}

/// pyris: `_loop_signal`: the longest run of identical `(action, params,
/// url)` keys and the shortest cycle (period 2..6) repeated three times at
/// the end, or null.
pub fn loop_signal(records: &[&Value]) -> Value {
    let keys: Vec<(&Value, &Value, &Value)> = records
        .iter()
        .map(|r| {
            (
                r.get("action").unwrap_or(&Value::Null),
                r.get("params").unwrap_or(&Value::Null),
                r.get("url").unwrap_or(&Value::Null),
            )
        })
        .collect();
    let mut longest = 0usize;
    let mut run = 0usize;
    for i in 0..keys.len() {
        run = if i > 0 && keys[i] == keys[i - 1] { run + 1 } else { 1 };
        longest = longest.max(run);
    }
    let n = keys.len();
    let cycle = (2..=6).find(|&p| n >= 3 * p && (0..2 * p).all(|j| keys[n - 1 - j] == keys[n - 1 - j - p]));
    json!({"longest_identical_run": longest, "repeating_cycle": cycle})
}

// ---------------------------------------------------------------------------
// Latency log

/// pyris: `_log_latency`: one JSON line per /act dispatch and per bounded
/// read, intentional stealth delay split out of the total. Best effort.
pub fn log_latency(path: &Path, endpoint: &str, action: Option<&str>, total_ms: f64, stealth_ms: f64) {
    let mut rec = Map::new();
    rec.insert("ts".into(), json!(now()));
    rec.insert("endpoint".into(), json!(endpoint));
    rec.insert("action".into(), json!(action));
    rec.insert("total_ms".into(), json!(py_round(total_ms, 3)));
    rec.insert("stealth_ms".into(), json!(py_round(stealth_ms, 3)));
    rec.insert("infra_ms".into(), json!(py_round((total_ms - stealth_ms).max(0.0), 3)));
    let line = py_json(&Value::Object(rec)) + "\n";
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = f.write_all(line.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::launch::LaunchConfig;

    #[test]
    fn digest_is_sorted_python_json_and_truncated() {
        assert_eq!(params_digest(&json!({"b": 1, "a": [1.0, "é"]})), r#"{"a": [1.0, "é"], "b": 1}"#);
        let long = params_digest(&json!({"text": "x".repeat(300)}));
        assert_eq!(long.chars().count(), 160);
        assert!(long.ends_with("..."));
        assert_eq!(params_digest(&json!({})), "{}");
    }

    // pyris: test_memory_history.py::test_loop_signal (alternating keys)
    #[test]
    fn loop_signal_runs_and_cycles() {
        let rec = |a: &str| json!({"action": a, "params": "{}", "url": "u", "via": "act"});
        let alt: Vec<Value> = (0..8).map(|i| rec(if i % 2 == 0 { "a" } else { "b" })).collect();
        let refs: Vec<&Value> = alt.iter().collect();
        assert_eq!(loop_signal(&refs), json!({"longest_identical_run": 1, "repeating_cycle": 2}));
        let same: Vec<Value> = (0..6).map(|_| rec("a")).collect();
        let refs: Vec<&Value> = same.iter().collect();
        assert_eq!(loop_signal(&refs), json!({"longest_identical_run": 6, "repeating_cycle": 2}));
        assert_eq!(loop_signal(&[]), json!({"longest_identical_run": 0, "repeating_cycle": null}));
        let few: Vec<Value> = (0..5).map(|i| rec(if i % 2 == 0 { "a" } else { "b" })).collect();
        let refs: Vec<&Value> = few.iter().collect();
        assert_eq!(loop_signal(&refs)["repeating_cycle"], Value::Null);
    }

    // pyris: test_latency_log.py (record shape)
    #[test]
    fn latency_record_shape() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("latency.jsonl");
        log_latency(&p, "/act", Some("wait"), 12.34567, 20.0);
        log_latency(&p, "/state", None, 5.0, 1.0);
        let text = std::fs::read_to_string(&p).unwrap();
        let lines: Vec<Value> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        let keys: Vec<&String> = lines[0].as_object().unwrap().keys().collect();
        assert_eq!(keys, ["ts", "endpoint", "action", "total_ms", "stealth_ms", "infra_ms"]);
        assert_eq!(lines[0]["total_ms"], json!(12.346));
        assert_eq!(lines[0]["infra_ms"], json!(0.0));
        assert_eq!(lines[1]["action"], Value::Null);
        assert_eq!(lines[1]["infra_ms"], json!(4.0));
    }
}
