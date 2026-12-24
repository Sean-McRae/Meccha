//! `GET /apis`: the HAR, flushed on demand, read back as the list of API
//! calls the site made (spec Part C §6).
//!
//! The HAR has no `request.resourceType` (browser-use does not write one),
//! so API calls are recognised by a JSON mime type or by status 0 (a
//! request that never got a response: a network-level reset, issue #20).

use super::super::daemon_state::DaemonState;
use super::super::dispatch::{Request, Response};
use super::super::pyfmt;
use super::{report_provenance, session_net, PyException, ReadResult};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::Arc;

/// pyris: `_flush_har`. `true` when the session's recorder wrote the file.
pub fn flush_har(state: &DaemonState) -> bool {
    let Some(net) = session_net(state) else {
        return false;
    };
    let Some(har) = net.har() else { return false };
    har.write_har().is_ok()
}

/// pyris: `_har_entries`: `json.load(open(S['har']))['log']['entries']`.
/// `Ok(None)` for what Pyris catches (missing file, bad JSON or UTF-8, a
/// missing key); other errors are raised.
pub fn har_entries(path: &str) -> Result<Option<Value>, PyException> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            if std::path::Path::new(path).is_dir() {
                return Err(PyException::new(
                    "IsADirectoryError",
                    format!("[Errno 21] Is a directory: {}", pyfmt::py_repr_str(path)),
                ));
            }
            return Err(e.into());
        }
    };
    let Ok(text) = String::from_utf8(bytes) else {
        return Ok(None);
    };
    let Ok(doc) = serde_json::from_str::<Value>(&text) else {
        return Ok(None);
    };
    let log = subscript(&doc, "log")?;
    let Some(log) = log else { return Ok(None) };
    subscript(log, "entries").map(|e| e.cloned())
}

/// `obj[key]`: `Ok(None)` for a `KeyError`, `Err` for a `TypeError`.
fn subscript<'a>(obj: &'a Value, key: &str) -> Result<Option<&'a Value>, PyException> {
    match obj {
        Value::Object(m) => Ok(m.get(key)),
        Value::Array(_) => Err(PyException::new(
            "TypeError",
            "list indices must be integers or slices, not str",
        )),
        Value::String(_) => Err(PyException::new(
            "TypeError",
            "string indices must be integers, not 'str'",
        )),
        other => Err(PyException::new(
            "TypeError",
            format!("'{}' object is not subscriptable", py_type(other)),
        )),
    }
}

fn py_type(v: &Value) -> &'static str {
    match v {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(n) if n.is_f64() => "float",
        Value::Number(_) => "int",
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}

/// `obj[key]` where a missing key raises (inside the filter loop Pyris
/// does not catch it).
fn item<'a>(obj: &'a Value, key: &str) -> Result<&'a Value, PyException> {
    subscript(obj, key)?.ok_or_else(|| PyException::key_error(key))
}

/// `d.get(key, default)` on something that must be a dict.
fn get_or<'a>(obj: &'a Value, key: &str, default: &'a Value) -> Result<&'a Value, PyException> {
    match obj {
        Value::Object(m) => Ok(m.get(key).unwrap_or(default)),
        other => Err(PyException::new(
            "AttributeError",
            format!("'{}' object has no attribute 'get'", py_type(other)),
        )),
    }
}

/// `s.startswith(prefixes)` on something that must be a str.
fn startswith_any(v: &Value, prefixes: &[&str]) -> Result<bool, PyException> {
    match v {
        Value::String(s) => Ok(prefixes.iter().any(|p| s.starts_with(p))),
        other => Err(PyException::new(
            "AttributeError",
            format!("'{}' object has no attribute 'startswith'", py_type(other)),
        )),
    }
}

/// Python `==` between a JSON value and an int.
fn eq_int(v: &Value, n: i64) -> bool {
    match v {
        Value::Number(x) => x.as_f64() == Some(n as f64),
        Value::Bool(b) => (*b as i64) == n,
        _ => false,
    }
}

/// Python `v >= n` (a `TypeError` for a non-number).
fn ge_int(v: &Value, n: i64) -> Result<bool, PyException> {
    match v {
        Value::Number(x) => Ok(x.as_f64().unwrap_or(0.0) >= n as f64),
        Value::Bool(b) => Ok((*b as i64) >= n),
        other => Err(PyException::new(
            "TypeError",
            format!(
                "'>=' not supported between instances of '{}' and 'int'",
                py_type(other)
            ),
        )),
    }
}

/// pyris: `_is_failed_api`: status 0 (a reset before any response), 4xx/5xx,
/// or an empty 200 JSON body.
pub fn is_failed_api(e: &Value) -> Result<bool, PyException> {
    let response = item(e, "response")?;
    let status = item(response, "status")?;
    let empty = Value::String(String::new());
    let mime = get_or(item(response, "content")?, "mimeType", &empty)?;
    let empty_json = eq_int(status, 200)
        && startswith_any(mime, &["application/json"])?
        && eq_int(item(response, "bodySize")?, 0);
    Ok(eq_int(status, 0) || ge_int(status, 400)? || empty_json)
}

/// pyris: `apis` (GET /apis).
pub async fn apis(state: Arc<DaemonState>, _req: Request) -> ReadResult {
    let har = state.session.lock().unwrap().har.clone();
    let Some(har) = har.filter(|h| !h.is_empty()) else {
        return Ok(Response::json(400, json!({"error": "no har"})));
    };
    let flushed = flush_har(&state);
    let Some(entries) = har_entries(&har)? else {
        return Ok(Response::ok(json!({
            "note": "HAR not flushed yet (written on /stop or session close)",
            "entries": [],
        })));
    };
    let list: Vec<Value> = match &entries {
        Value::Array(a) => a.clone(),
        Value::Object(m) => m.keys().map(|k| Value::String(k.clone())).collect(),
        Value::String(s) => s.chars().map(|c| Value::String(c.to_string())).collect(),
        other => {
            return Err(PyException::new(
                "TypeError",
                format!("object of type '{}' has no len()", py_type(other)),
            ))
        }
    };
    let none = Value::Null;
    let empty = Value::String(String::new());
    let mut apis = Vec::new();
    for e in &list {
        let request = item(e, "request")?;
        let response = item(e, "response")?;
        let rt = get_or(request, "resourceType", &none)?;
        let is_api = matches!(rt.as_str(), Some("xhr") | Some("fetch"))
            || startswith_any(
                get_or(item(response, "content")?, "mimeType", &empty)?,
                &["application/json", "text/json"],
            )?
            || eq_int(item(response, "status")?, 0);
        if is_api {
            apis.push(e);
        }
    }
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut failed = Vec::new();
    let mut sources = Vec::new();
    for e in apis {
        let request = item(e, "request")?;
        let u = item(request, "url")?.clone();
        let method = item(request, "method")?.clone();
        if !seen.insert((pyfmt::py_repr(&method), pyfmt::py_repr(&u))) {
            continue;
        }
        let mut rec = serde_json::Map::new();
        rec.insert("method".into(), method);
        rec.insert(
            "status".into(),
            item(item(e, "response")?, "status")?.clone(),
        );
        rec.insert("url".into(), u.clone());
        let pd = get_or(request, "postData", &none)?;
        if pyfmt::truthy(pd) {
            let text = get_or(pd, "text", &empty)?;
            let body = match text {
                Value::String(s) => Value::String(pyfmt::py_trunc_chars(s, 2000)),
                Value::Array(a) => Value::Array(a.iter().take(2000).cloned().collect()),
                other => {
                    return Err(PyException::new(
                        "TypeError",
                        format!("'{}' object is not subscriptable", py_type(other)),
                    ))
                }
            };
            rec.insert("body".into(), body);
        }
        if let Some(s) = u.as_str() {
            sources.push(s.to_string());
        }
        let rec = Value::Object(rec);
        if is_failed_api(e)? {
            failed.push(rec.clone());
        }
        out.push(rec);
    }
    sources.truncate(200);
    report_provenance(&state, "GET /apis", sources);
    Ok(Response::ok(json!({
        "total_requests": list.len(),
        "api_calls": out,
        "failed": failed,
        "fresh": flushed,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(method: &str, url: &str, status: i64, mime: &str, body_size: i64) -> Value {
        json!({"request": {"method": method, "url": url, "postData": null},
               "response": {"status": status, "content": {"mimeType": mime, "size": 0}, "bodySize": body_size}})
    }

    #[test]
    fn failed_api_rules() {
        assert!(is_failed_api(&entry("GET", "u", 0, "", -1)).unwrap());
        assert!(is_failed_api(&entry("GET", "u", 404, "text/html", 10)).unwrap());
        assert!(is_failed_api(&entry("GET", "u", 200, "application/json", 0)).unwrap());
        assert!(!is_failed_api(&entry("GET", "u", 200, "application/json", 12)).unwrap());
        assert!(!is_failed_api(&entry("GET", "u", 304, "application/json", 0)).unwrap());
        let bad = json!({"response": {"status": "x", "content": {}, "bodySize": 0}});
        assert_eq!(is_failed_api(&bad).unwrap_err().type_name, "TypeError");
    }

    #[tokio::test]
    async fn apis_reads_the_har_file() {
        use crate::browser::launch::LaunchConfig;
        let dir = tempfile::tempdir().unwrap();
        let har = dir.path().join("s.har");
        let st = DaemonState::for_config(LaunchConfig::default());
        st.session.lock().unwrap().har = Some(har.to_string_lossy().into_owned());
        let resp = apis(st.clone(), Request::get("/apis")).await.unwrap();
        assert_eq!(
            resp.json_value().unwrap(),
            &json!({"note": "HAR not flushed yet (written on /stop or session close)", "entries": []})
        );
        let entries = json!([
            entry("GET", "https://a/x?page=1", 200, "application/json", 5),
            entry("GET", "https://a/x?page=2", 0, "", -1),
            entry("GET", "https://a/x?page=1", 500, "application/json", 5),
            entry("GET", "https://a/page", 200, "text/html", 100),
            {"request": {"method": "POST", "url": "https://a/gql", "postData": {"text": "q".repeat(2500)}},
             "response": {"status": 200, "content": {"mimeType": "text/json"}, "bodySize": 0}},
        ]);
        std::fs::write(&har, json!({"log": {"entries": entries}}).to_string()).unwrap();
        let resp = apis(st.clone(), Request::get("/apis")).await.unwrap();
        let v = resp.json_value().unwrap();
        assert_eq!(v["total_requests"], 5);
        assert_eq!(v["fresh"], false);
        let calls = v["api_calls"].as_array().unwrap();
        assert_eq!(calls.len(), 3);
        assert_eq!(
            calls[0],
            json!({"method": "GET", "status": 200, "url": "https://a/x?page=1"})
        );
        assert_eq!(
            calls[1],
            json!({"method": "GET", "status": 0, "url": "https://a/x?page=2"})
        );
        assert_eq!(calls[2]["body"].as_str().unwrap().len(), 2000);
        assert_eq!(
            v["failed"],
            json!([{"method": "GET", "status": 0, "url": "https://a/x?page=2"}])
        );
        std::fs::write(&har, "[1]").unwrap();
        assert_eq!(
            apis(st.clone(), Request::get("/apis"))
                .await
                .unwrap_err()
                .type_name,
            "TypeError"
        );
        std::fs::write(&har, "{\"x\": 1}").unwrap();
        assert!(apis(st.clone(), Request::get("/apis"))
            .await
            .unwrap()
            .json_value()
            .unwrap()["note"]
            .is_string());
    }
}
