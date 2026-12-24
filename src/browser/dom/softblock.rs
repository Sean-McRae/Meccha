//! Soft-block observability (spec C §5; Pyris `_SOFTBLOCK_JS`,
//! `_soft_block_diag`, `_soft_block_diag_default`): evidence that a page
//! loaded its shell but its same-origin data calls were rejected.

use crate::browser::cdp::CdpClient;
use crate::browser::pyfmt;
use serde_json::{json, Map, Value};

/// pyris: `_SOFTBLOCK_JS` (verbatim).
pub const SOFTBLOCK_JS: &str = r##"(function(){
  var page=location.origin, failed=0;
  var res=performance.getEntriesByType('resource');
  for (var i=0;i<res.length;i++){ var r=res[i];
    if (r.initiatorType!=='fetch' && r.initiatorType!=='xmlhttprequest') continue;
    // A same-origin data call that never got a real status: 0 means the request
    // was aborted/blocked at the network layer (Akamai resets it), >=400 is an
    // explicit reject. Both are the soft-block signature; a healthy same-origin
    // fetch always reports its 2xx/3xx.
    var bad = (r.responseStatus===0) || (r.responseStatus>=400);
    try { if (new URL(r.name).origin===page && bad) failed++; } catch(e){}
  }
  var sel='[aria-busy="true"], [class*="skeleton" i], [id*="skeleton" i], '
        + '[class*="loading" i], [id*="loading" i], [class*="placeholder" i], '
        + '[id*="placeholder" i], [class*="spinner" i], [class*="shimmer" i]';
  return JSON.stringify({failed: failed,
                         skeleton: document.querySelectorAll(sel).length,
                         ready: document.readyState});
})()"##;

/// pyris: `_soft_block_diag_default()`: `{soft_block_suspected,
/// diagnostics}` (merged into the /state body with `**diag`).
pub fn soft_block_diag_default() -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("soft_block_suspected".into(), Value::Bool(false));
    m.insert(
        "diagnostics".into(),
        json!({"failed_api_calls": 0, "skeleton_count": 0, "ready_state": null}),
    );
    m
}

/// Python `int(x)` of a JSON-decoded value (`int(True)` = 1, floats
/// truncate, numeric strings parse); `None` where Python raises.
fn py_int_of(v: &Value) -> Option<i64> {
    match v {
        Value::Bool(b) => Some(*b as i64),
        Value::Number(n) => n
            .as_i64()
            .or_else(|| n.as_f64().filter(|f| f.is_finite()).map(|f| f.trunc() as i64)),
        Value::String(s) => py_strip_int(s),
        _ => None,
    }
}

fn py_strip_int(s: &str) -> Option<i64> {
    let t = super::py::strip(s).replace('_', "");
    t.parse::<i64>().ok()
}

/// pyris: `_soft_block_diag(cdp)` on the focused tab's session.
pub async fn soft_block_diag(cdp: &CdpClient, session_id: &str) -> Map<String, Value> {
    let r = match cdp
        .send(
            "Runtime.evaluate",
            json!({"expression": SOFTBLOCK_JS, "returnByValue": true}),
            Some(session_id),
        )
        .await
    {
        Ok(r) => r,
        Err(_) => return soft_block_diag_default(),
    };
    let raw = r
        .get("result")
        .filter(|v| pyfmt::truthy(v))
        .and_then(|res| res.get("value"))
        .filter(|v| pyfmt::truthy(v))
        .cloned()
        .unwrap_or_else(|| Value::String("{}".into()));
    // json.loads(value): a non-string value is a TypeError -> default.
    let Some(text) = raw.as_str() else {
        return soft_block_diag_default();
    };
    let Ok(probe) = serde_json::from_str::<Value>(text) else {
        return soft_block_diag_default();
    };
    let Some(probe) = probe.as_object() else {
        // `probe.get` on a non-dict raises AttributeError -> default.
        return soft_block_diag_default();
    };
    let failed = match probe.get("failed") {
        None => Some(0),
        Some(v) => py_int_of(v),
    };
    let skeleton = match probe.get("skeleton") {
        None => Some(0),
        Some(v) => py_int_of(v),
    };
    let (Some(failed), Some(skeleton)) = (failed, skeleton) else {
        return soft_block_diag_default();
    };
    let ready = probe.get("ready").cloned().unwrap_or(Value::Null);
    let suspected = ready.as_str() == Some("complete") && (failed >= 1 || skeleton >= 5);
    let mut m = Map::new();
    m.insert("soft_block_suspected".into(), Value::Bool(suspected));
    m.insert(
        "diagnostics".into(),
        json!({"failed_api_calls": failed, "skeleton_count": skeleton, "ready_state": ready}),
    );
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_shape_and_key_order() {
        let d = soft_block_diag_default();
        assert_eq!(
            pyfmt::py_json(&Value::Object(d)),
            r#"{"soft_block_suspected": false, "diagnostics": {"failed_api_calls": 0, "skeleton_count": 0, "ready_state": null}}"#
        );
    }

    #[test]
    fn script_is_verbatim() {
        assert!(SOFTBLOCK_JS.starts_with("(function(){\n  var page=location.origin, failed=0;"));
        assert!(SOFTBLOCK_JS.contains("[class*=\"shimmer\" i]"));
        assert!(SOFTBLOCK_JS.ends_with("ready: document.readyState});\n})()"));
    }

    #[test]
    fn python_int_coercion() {
        assert_eq!(py_int_of(&json!(true)), Some(1));
        assert_eq!(py_int_of(&json!(2.9)), Some(2));
        assert_eq!(py_int_of(&json!(" 7 ")), Some(7));
        assert_eq!(py_int_of(&json!("x")), None);
        assert_eq!(py_int_of(&Value::Null), None);
    }
}
