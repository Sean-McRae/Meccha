//! `GET /history?n=50` (Part A §18, Part C §8d): the last actions with the
//! repetition signal. `loop` covers model-issued /act steps only; scripted
//! /stream repetition is reported separately as `loop_stream`.

use super::super::daemon_state::{DaemonState, HISTORY_MAX};
use super::super::dispatch::{Request, Response};
use super::signals::loop_signal;
use serde_json::{json, Value};
use std::sync::Arc;

/// `max(1, min(int(n), 500))`; anything `int()` rejects is 50.
fn parse_n(raw: Option<&str>) -> usize {
    match raw.map(str::trim) {
        None => 50,
        Some(t) => match t.replace('_', "").parse::<i64>() {
            Ok(n) if !t.starts_with('_') && !t.ends_with('_') && !t.contains("__") => {
                n.clamp(1, HISTORY_MAX as i64) as usize
            }
            _ => 50,
        },
    }
}

/// The last `n` records (oldest first).
pub fn recent(state: &DaemonState, n: usize) -> Vec<Value> {
    let h = state.history.lock().unwrap();
    let skip = h.len().saturating_sub(n);
    h.iter().skip(skip).cloned().collect()
}

/// `_loop_signal` over the `via == 'act'` records among `records`.
pub fn act_loop(records: &[Value]) -> Value {
    let acts: Vec<&Value> = records.iter().filter(|r| r["via"] == "act").collect();
    loop_signal(&acts)
}

/// pyris: `history` (GET /history).
pub async fn history(state: Arc<DaemonState>, req: Request) -> Response {
    let n = parse_n(req.query_get("n"));
    let records = recent(&state, n);
    let total = state.history.lock().unwrap().len();
    let streams: Vec<&Value> = records.iter().filter(|r| r["via"] == "stream").collect();
    let loop_stream = loop_signal(&streams);
    let act = act_loop(&records);
    Response::ok(json!({
        "ok": true,
        "count": records.len(),
        "total": total,
        "records": records,
        "loop": act,
        "loop_stream": loop_stream,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::control::signals::record_history;
    use crate::browser::launch::LaunchConfig;

    #[test]
    fn n_parsing_like_python_int() {
        assert_eq!(parse_n(None), 50);
        assert_eq!(parse_n(Some(" 7 ")), 7);
        assert_eq!(parse_n(Some("7.5")), 50);
        assert_eq!(parse_n(Some("0")), 1);
        assert_eq!(parse_n(Some("9999")), 500);
        assert_eq!(parse_n(Some("-3")), 1);
        assert_eq!(parse_n(Some("1_0")), 10);
    }

    // pyris: test_memory_history.py::test_history_records_actions_and_flags_a_repeating_cycle
    #[tokio::test]
    async fn history_counts_and_loops() {
        let st = DaemonState::for_config(LaunchConfig::default());
        st.session.lock().unwrap().last_url = Some("http://x/".into());
        for _ in 0..4 {
            record_history(&st, "act", &json!("key_press"), &json!({"key": "a"}), true, 1.0);
            record_history(&st, "act", &json!("key_press"), &json!({"key": "b"}), true, 1.0);
        }
        record_history(&st, "stream", &json!("key_press"), &json!({"key": "z"}), true, 1.0);
        let r = history(st.clone(), Request::get("/history").with_query("n", "9")).await;
        let v = r.json_value().unwrap();
        let keys: Vec<&String> = v.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["ok", "count", "total", "records", "loop", "loop_stream"]);
        assert_eq!(v["count"], 9);
        assert_eq!(v["loop"]["repeating_cycle"], 2);
        assert_eq!(v["loop_stream"]["longest_identical_run"], 1);
        let rec = &v["records"][0];
        let keys: Vec<&String> = rec.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["ts", "via", "action", "params", "ok", "url", "ms"]);
        assert_eq!(rec["params"], "{\"key\": \"a\"}");
        assert_eq!(rec["url"], "http://x/");
        assert_eq!(st.visual.lock().unwrap().acts, 9);
    }
}
