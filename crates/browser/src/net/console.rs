//! Passive console capture and `GET /console`.
//!
//! `/start` clears `S['console_log']`, sends `Runtime.enable` to the tab
//! focused then and registers root callbacks for
//! `Runtime.consoleAPICalled` and `Runtime.exceptionThrown`, so events from
//! any session land in the 1000-entry ring. Messages Chrome replays during
//! `Runtime.enable` arrive before the callbacks exist and are not kept.
//! Another tab is enabled when `GET /console` is first asked
//! there (a page can tell that Runtime is on, so it is not done for every
//! tab); Chrome then replays what that tab has logged so far.

use super::super::cdp::EventFilter;
use super::super::daemon_state::DaemonState;
use super::super::dispatch::{Request, Response};
use super::super::pyfmt;
use super::super::session::BrowserInstance;
use super::{no_session, report_provenance, ReadResult};
use serde_json::{json, Value};
use std::sync::{Arc, Weak};
use tokio::task::JoinHandle;

pub fn console_arg_repr(arg: &Value) -> String {
    if let Some(v) = arg.get("value") {
        return pyfmt::py_str(v);
    }
    if let Some(d) = arg.get("description").filter(|d| pyfmt::truthy(d)) {
        return pyfmt::py_str(d);
    }
    match arg.get("type") {
        Some(t) => pyfmt::py_str(t),
        None => "unknown".into(),
    }
}

/// `event.get(k, default)`.
fn get_or(v: &Value, k: &str, default: Value) -> Value {
    v.get(k).cloned().unwrap_or(default)
}

pub fn console_entry(event: &Value) -> Option<Value> {
    let args = match event.get("args") {
        None => Vec::new(),
        Some(Value::Array(a)) => a.iter().map(console_arg_repr).collect(),
        // A malformed event is dropped (the handler never raises).
        Some(_) => return None,
    };
    Some(json!({
        "kind": "console",
        "type": get_or(event, "type", json!("log")),
        "args": args,
        "timestamp": get_or(event, "timestamp", Value::Null),
    }))
}

pub fn exception_entry(event: &Value) -> Option<Value> {
    let details = get_or(event, "exceptionDetails", json!({}));
    if !details.is_object() {
        return None;
    }
    let description = match details.get("exception") {
        Some(e) if pyfmt::truthy(e) => match e {
            Value::Object(_) => get_or(e, "description", Value::Null),
            _ => return None,
        },
        _ => Value::Null,
    };
    Some(json!({
        "kind": "exception",
        "text": get_or(&details, "text", Value::Null),
        "description": description,
        "url": get_or(&details, "url", Value::Null),
        "line": get_or(&details, "lineNumber", Value::Null),
        "timestamp": get_or(event, "timestamp", Value::Null),
    }))
}

/// /start's console block: clear the ring, `Runtime.enable` on the
/// focused tab, then the root callbacks. Best-effort; returns the capture
/// task (aborted by `net::on_session_stop`).
pub async fn install(
    state: &Arc<DaemonState>,
    instance: &Arc<BrowserInstance>,
) -> Option<JoinHandle<()>> {
    state.console_log.lock().unwrap().clear();
    super::errors::forget(state);
    let page = instance.focused_page().await.ok()?;
    page.send("Runtime.enable", Value::Null).await.ok()?;
    super::errors::follow(state, &page);
    let mut events = instance.cdp().subscribe(EventFilter::methods([
        "Runtime.consoleAPICalled",
        "Runtime.exceptionThrown",
        "Runtime.executionContextCreated",
    ]));
    let weak: Weak<DaemonState> = Arc::downgrade(state);
    Some(tokio::spawn(async move {
        while let Some(ev) = events.recv().await {
            let Some(state) = weak.upgrade() else { return };
            if crate::extensions::from_ours(&ev.params) {
                continue;
            }
            super::errors::note(&state, &ev);
            if ev.method == "Runtime.executionContextCreated" {
                continue;
            }
            let entry = if ev.method == "Runtime.consoleAPICalled" {
                console_entry(&ev.params)
            } else {
                exception_entry(&ev.params)
            };
            if let Some(entry) = entry {
                state.push_console(entry);
            }
        }
    }))
}

/// Read-only and non-clearing.
pub async fn console_log(state: Arc<DaemonState>, _req: Request) -> ReadResult {
    let Some(inst) = state.instance() else {
        return Ok(no_session());
    };
    if let Ok(page) = inst.focused_page().await {
        // Without effect where it is on already; the replayed messages come
        // through the same events, a moment later.
        let before = state.console_log.lock().unwrap().len();
        let _ = page.send("Runtime.enable", Value::Null).await;
        for _ in 0..5 {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            if state.console_log.lock().unwrap().len() != before {
                break;
            }
        }
    }
    let entries: Vec<Value> = state.console_log.lock().unwrap().iter().cloned().collect();
    let mut sources: Vec<String> = entries
        .iter()
        .filter_map(|e| e.get("url").and_then(Value::as_str))
        .filter(|u| !u.is_empty())
        .map(str::to_string)
        .collect();
    sources.sort();
    sources.dedup();
    sources.insert(0, super::focused_url(&inst));
    report_provenance(&state, "GET /console", sources);
    Ok(Response::ok(json!({"console": entries})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn args_render_like_python_str() {
        assert_eq!(
            console_arg_repr(&json!({"type": "string", "value": "hi"})),
            "hi"
        );
        assert_eq!(
            console_arg_repr(&json!({"type": "number", "value": 1, "description": "1"})),
            "1"
        );
        assert_eq!(
            console_arg_repr(&json!({"type": "boolean", "value": true})),
            "True"
        );
        assert_eq!(
            console_arg_repr(&json!({"type": "object", "subtype": "null", "value": null})),
            "None"
        );
        assert_eq!(
            console_arg_repr(&json!({"type": "object", "value": {"a": [1, "x"]}})),
            "{'a': [1, 'x']}"
        );
        assert_eq!(
            console_arg_repr(
                &json!({"type": "object", "className": "Object", "description": "Object"})
            ),
            "Object"
        );
        assert_eq!(console_arg_repr(&json!({"type": "undefined"})), "undefined");
        assert_eq!(console_arg_repr(&json!({"description": ""})), "unknown");
    }

    #[test]
    fn entries_have_meccha_shape() {
        let c = console_entry(
            &json!({"type": "error", "args": [{"type": "string", "value": "boom"}], "timestamp": 1.5}),
        );
        assert_eq!(
            c.unwrap(),
            json!({"kind": "console", "type": "error", "args": ["boom"], "timestamp": 1.5})
        );
        assert_eq!(
            console_entry(&json!({})).unwrap(),
            json!({"kind": "console", "type": "log", "args": [], "timestamp": null})
        );
        let e = exception_entry(&json!({"timestamp": 2.0, "exceptionDetails": {
            "text": "Uncaught", "lineNumber": 3, "url": "http://x/", "exception": {"description": "Error: bad\n    at f"}}}));
        assert_eq!(
            e.unwrap(),
            json!({"kind": "exception", "text": "Uncaught", "description": "Error: bad\n    at f",
                   "url": "http://x/", "line": 3, "timestamp": 2.0})
        );
        assert_eq!(
            exception_entry(&json!({})).unwrap()["description"],
            Value::Null
        );
    }
}
