//! The agent's persisted key/value store: `DATA_DIR/memory.json`, loaded lazily, written atomically, never
//! interpreted by the daemon. It survives /stop, /start, a dead-browser
//! recovery and a restart.

use super::super::daemon_state::DaemonState;
use super::super::dispatch::{Request, Response};
use super::super::pyfmt::{py_json, truthy};
use indexmap::IndexMap;
use serde_json::{json, Map, Value};
use std::sync::Arc;

/// The store, loaded from `memory.json` on first use (any
/// error, or a file that is not a JSON object, is an empty store).
pub fn memory_snapshot(state: &DaemonState) -> IndexMap<String, Value> {
    let mut m = state.memory.lock().unwrap();
    m.get_or_insert_with(|| load(&state.paths.memory)).clone()
}

fn load(path: &std::path::Path) -> IndexMap<String, Value> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str::<IndexMap<String, Value>>(&t).ok())
        .unwrap_or_default()
}

/// The store's keys, sorted (`sorted(store)`; `/state`'s `memory_keys`).
pub fn memory_keys(state: &DaemonState) -> Vec<String> {
    let mut k: Vec<String> = memory_snapshot(state).into_keys().collect();
    k.sort();
    k
}

/// `json.dumps(v, ensure_ascii=False, indent=1)`.
fn py_json_indent1(v: &Value, depth: usize, out: &mut String) {
    let pad = |n: usize| " ".repeat(n);
    match v {
        Value::Array(a) if !a.is_empty() => {
            out.push_str("[\n");
            for (i, x) in a.iter().enumerate() {
                out.push_str(&pad(depth + 1));
                py_json_indent1(x, depth + 1, out);
                out.push_str(if i + 1 < a.len() { ",\n" } else { "\n" });
            }
            out.push_str(&pad(depth));
            out.push(']');
        }
        Value::Object(o) if !o.is_empty() => {
            out.push_str("{\n");
            for (i, (k, x)) in o.iter().enumerate() {
                out.push_str(&pad(depth + 1));
                out.push_str(&unicode_json_str(k));
                out.push_str(": ");
                py_json_indent1(x, depth + 1, out);
                out.push_str(if i + 1 < o.len() { ",\n" } else { "\n" });
            }
            out.push_str(&pad(depth));
            out.push('}');
        }
        Value::String(s) => out.push_str(&unicode_json_str(s)),
        other => out.push_str(&py_json(other)),
    }
}

fn unicode_json_str(s: &str) -> String {
    let mut out = String::from("\"");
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
    out
}

/// `memory.json.tmp` then an atomic rename; errors
/// are swallowed.
pub fn memory_save(state: &DaemonState) {
    let store = memory_snapshot(state);
    let mut text = String::new();
    py_json_indent1(&Value::Object(store.into_iter().collect()), 0, &mut text);
    let path = &state.paths.memory;
    let tmp = path.with_extension("json.tmp");
    if let Some(dir) = path.parent() {
        let _ = crate::launch::create_private_dir(dir);
        // Made by a version that left it open to others.
        #[cfg(unix)]
        if dir == crate::launch::shared_data_dir() {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
        }
    }
    if std::fs::write(&tmp, text).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

fn sorted_keys(store: &IndexMap<String, Value>) -> Vec<String> {
    let mut k: Vec<String> = store.keys().cloned().collect();
    k.sort();
    k
}

pub async fn memory(state: Arc<DaemonState>, req: Request) -> Response {
    let store = memory_snapshot(&state);
    if req.method == "GET" || req.method == "HEAD" {
        if let Some(key) = req.query_get("key") {
            return Response::ok(json!({"ok": true, "key": key, "value": store.get(key),
                                       "present": store.contains_key(key)}));
        }
        let keys = sorted_keys(&store);
        let mem: Map<String, Value> = store.into_iter().collect();
        return Response::ok(json!({"ok": true, "memory": mem, "keys": keys}));
    }
    let parsed = req
        .body
        .as_deref()
        .and_then(|b| serde_json::from_slice::<Value>(b).ok());
    let body = match parsed {
        None => return Response::json(400, json!({"ok": false, "error": "body must be JSON"})),
        // `body.get` on a list/str/null raises in aiohttp's HTML 500.
        Some(Value::Object(m)) => m,
        Some(_) => return Response::server_error(),
    };
    let key = match body.get("key") {
        Some(Value::String(k)) if !k.is_empty() => k.clone(),
        _ => {
            return Response::json(
                400,
                json!({"ok": false, "error": "key (non-empty string) is required"}),
            )
        }
    };
    {
        let mut guard = state.memory.lock().unwrap();
        let store = guard.get_or_insert_with(|| load(&state.paths.memory));
        if body.get("delete").is_some_and(truthy) {
            store.shift_remove(&key);
        } else if let Some(item) = body.get("append") {
            let cur = match store.get(&key) {
                Some(Value::Array(a)) => a.clone(),
                None => Vec::new(),
                Some(other) => vec![other.clone()],
            };
            let mut cur = cur;
            cur.push(item.clone());
            store.insert(key.clone(), Value::Array(cur));
        } else if let Some(v) = body.get("value") {
            store.insert(key.clone(), v.clone());
        } else {
            return Response::json(400, json!({"ok": false, "error": "give value, append, or delete:true"}));
        }
    }
    memory_save(&state);
    let store = memory_snapshot(&state);
    Response::ok(json!({"ok": true, "key": key, "value": store.get(&key), "keys": sorted_keys(&store)}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launch::LaunchConfig;

    fn state(dir: &std::path::Path) -> Arc<DaemonState> {
        DaemonState::for_config(LaunchConfig {
            data_dir: dir.to_path_buf(),
            ..LaunchConfig::default()
        })
    }

    fn post(body: Value) -> Request {
        Request::post("/memory", body)
    }

    #[tokio::test]
    async fn set_get_append_delete_and_persist() {
        let dir = tempfile::tempdir().unwrap();
        let st = state(dir.path());
        let r = memory(st.clone(), post(json!({"key": "goal", "value": {"task": "reach 128"}}))).await;
        assert_eq!(r.status, 200);
        let r = memory(st.clone(), Request::get("/memory").with_query("key", "goal")).await;
        let v = r.json_value().unwrap();
        assert_eq!(v["present"], true);
        assert_eq!(v["value"], json!({"task": "reach 128"}));
        memory(st.clone(), post(json!({"key": "tried", "append": "left-first"}))).await;
        memory(st.clone(), post(json!({"key": "tried", "append": "down-first"}))).await;
        let r = memory(st.clone(), Request::get("/memory").with_query("key", "tried")).await;
        assert_eq!(r.json_value().unwrap()["value"], json!(["left-first", "down-first"]));
        let r = memory(st.clone(), post(json!({"key": "tried", "delete": true}))).await;
        assert!(!r.json_value().unwrap()["keys"].as_array().unwrap().contains(&json!("tried")));
        assert_eq!(memory(st.clone(), post(json!({"key": ""}))).await.status, 400);
        assert_eq!(memory(st.clone(), post(json!({"key": "x"}))).await.status, 400);
        let mut bad = Request::new("POST", "/memory");
        bad.body = Some(b"{nope".to_vec());
        assert_eq!(
            memory(st.clone(), bad).await.json_value().unwrap()["error"],
            "body must be JSON"
        );
        assert_eq!(memory(st.clone(), post(json!([1]))).await, Response::server_error());
        // A fresh process (state) reads the same file.
        let st2 = state(dir.path());
        let r = memory(st2, Request::get("/memory")).await;
        assert_eq!(r.json_value().unwrap()["keys"], json!(["goal"]));
        let text = std::fs::read_to_string(dir.path().join("memory.json")).unwrap();
        assert_eq!(text, "{\n \"goal\": {\n  \"task\": \"reach 128\"\n }\n}");
    }

    #[tokio::test]
    async fn append_wraps_a_scalar_and_null_value_is_stored() {
        let dir = tempfile::tempdir().unwrap();
        let st = state(dir.path());
        memory(st.clone(), post(json!({"key": "k", "value": 1}))).await;
        let r = memory(st.clone(), post(json!({"key": "k", "append": 2}))).await;
        assert_eq!(r.json_value().unwrap()["value"], json!([1, 2]));
        let r = memory(st.clone(), post(json!({"key": "n", "value": null}))).await;
        assert_eq!(r.json_value().unwrap()["value"], Value::Null);
        let r = memory(st.clone(), Request::get("/memory").with_query("key", "n")).await;
        assert_eq!(r.json_value().unwrap()["present"], true);
    }
}
