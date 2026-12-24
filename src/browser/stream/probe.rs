//! The isolated-world rAF sampler (Pyris Part C §2.14): ops
//! `probe_install`, `probe_read`, `probe_stop`. The model supplies a JS
//! function `(t, n) => value` that runs on every animation frame in the
//! daemon's own isolated world of the main frame, which page scripts cannot
//! see. The JS below is byte-exact with Pyris.

use super::pyval::{browser_exc, get_or, int_of, type_name};
use crate::browser::daemon_state::DaemonState;
use crate::browser::pyfmt;
use crate::browser::traits::ActionError;
use serde_json::{json, Map, Value};

/// `_PROBE_WORLD`.
pub const PROBE_WORLD: &str = "pyris-probe";

/// `_PROBE_INSTALL_JS` (`%d` = max samples, `%s` = the function source).
pub const PROBE_INSTALL_JS: &str = "(function(){
  var p = window.__pyrisProbe = {buf: [], n: 0, err: null, on: true, max: %d, t0: performance.now()};
  p.fn = (%s);
  function tick(t){
    if (!p.on) return;
    try { var v = p.fn(t, p.n); if (v !== undefined) { p.buf.push([Math.round(t*10)/10, v]); if (p.buf.length > p.max) p.buf.shift(); } }
    catch (e) { p.err = String(e); }
    p.n++; requestAnimationFrame(tick);
  }
  requestAnimationFrame(tick);
  return 'installed';
})()";

/// `_PROBE_READ_JS` (`%s` = `true` to drain, `false` to keep).
pub const PROBE_READ_JS: &str = "(function(d){ var p = window.__pyrisProbe; if (!p) return JSON.stringify({installed:false});
  var out = {installed:true, on:p.on, frames:p.n, err:p.err, elapsed_ms: Math.round(performance.now()-p.t0), samples:p.buf};
  if (d) p.buf = []; return JSON.stringify(out); })(%s)";

/// `_PROBE_STOP_JS`.
pub const PROBE_STOP_JS: &str =
    "(function(){ var p = window.__pyrisProbe; if (!p) return 'not installed'; p.on=false; return 'stopped'; })()";

/// `_PROBE_INSTALL_JS % (max_n, code)`.
pub fn probe_install_js(max_n: i64, code: &str) -> String {
    let (head, rest) = PROBE_INSTALL_JS.split_once("%d").unwrap_or((PROBE_INSTALL_JS, ""));
    let (mid, tail) = rest.split_once("%s").unwrap_or((rest, ""));
    format!("{head}{max_n}{mid}{code}{tail}")
}

/// `_PROBE_READ_JS % ('true' if drain else 'false')`.
pub fn probe_read_js(drain: bool) -> String {
    PROBE_READ_JS.replacen("%s", if drain { "true" } else { "false" }, 1)
}

/// pyris: `_probe_eval(expression)`: evaluate in the `pyris-probe`
/// isolated world of the focused tab's main frame and return the value.
/// An exception becomes `RuntimeError(description or text or 'probe error')`.
///
/// The world comes from `Page.createIsolatedWorld` on the page session:
/// for the main frame that is the first (and succeeding) step of Pyris's
/// `_frame_world`; its later steps only reach cross-origin frames, so a
/// failure here ends with that function's own "unknown frame_id" error.
pub async fn probe_eval(state: &DaemonState, expression: &str) -> Result<Value, ActionError> {
    let inst = state.instance().ok_or_else(|| {
        ActionError::new(
            "AttributeError",
            "'NoneType' object has no attribute 'get_or_create_cdp_session'",
        )
    })?;
    let page = inst.focused_page().await.map_err(browser_exc)?;
    let tree = page
        .send("Page.getFrameTree", Value::Null)
        .await
        .map_err(browser_exc)?;
    let frame_id = tree
        .get("frameTree")
        .ok_or_else(|| ActionError::new("KeyError", "'frameTree'"))?
        .get("frame")
        .ok_or_else(|| ActionError::new("KeyError", "'frame'"))?
        .get("id")
        .cloned()
        .ok_or_else(|| ActionError::new("KeyError", "'id'"))?;
    let world = page
        .send(
            "Page.createIsolatedWorld",
            json!({"frameId": frame_id, "worldName": PROBE_WORLD, "grantUniveralAccess": true}),
        )
        .await;
    let ctx = match world.ok().and_then(|r| r.get("executionContextId").cloned()) {
        Some(c) => c,
        None => {
            return Err(ActionError::value(format!(
                "unknown frame_id {}; list frames via GET /frames",
                pyfmt::py_repr(&frame_id)
            )))
        }
    };
    let r = page
        .send(
            "Runtime.evaluate",
            json!({"expression": expression, "contextId": ctx, "returnByValue": true}),
        )
        .await
        .map_err(browser_exc)?;
    if let Some(ex) = r.get("exceptionDetails") {
        let desc = ex
            .get("exception")
            .and_then(|e| e.get("description"))
            .filter(|d| pyfmt::truthy(d))
            .or_else(|| ex.get("text").filter(|t| pyfmt::truthy(t)))
            .map(pyfmt::py_str)
            .unwrap_or_else(|| "probe error".to_string());
        return Err(ActionError::runtime(desc));
    }
    Ok(r.get("result")
        .and_then(|x| x.get("value"))
        .cloned()
        .unwrap_or(Value::Null))
}

/// Op `probe_install`: `{code, max?=600}` -> `{ok: result == 'installed', result}`.
pub async fn probe_install(state: &DaemonState, p: &Map<String, Value>) -> Result<Map<String, Value>, ActionError> {
    let code = match p.get("code") {
        Some(Value::String(c)) if !c.trim().is_empty() => c.clone(),
        _ => {
            let mut out = Map::new();
            out.insert("ok".into(), json!(false));
            out.insert("error".into(), json!("code (a JS function source) is required"));
            return Ok(out);
        }
    };
    let max_n = int_of(get_or(p, "max", &json!(600)))?.clamp(1, 10000);
    let res = probe_eval(state, &probe_install_js(max_n, &code)).await?;
    let mut out = Map::new();
    out.insert("ok".into(), json!(res == json!("installed")));
    out.insert("result".into(), res);
    Ok(out)
}

/// Op `probe_read`: `{drain?=true}` -> `{ok, installed, on, frames, err,
/// elapsed_ms, samples: [[t, value], ...]}` (or `{ok, installed: false}`).
pub async fn probe_read(state: &DaemonState, p: &Map<String, Value>) -> Result<Map<String, Value>, ActionError> {
    let drain = pyfmt::truthy(get_or(p, "drain", &json!(true)));
    let raw = probe_eval(state, &probe_read_js(drain)).await?;
    let Value::String(raw) = raw else {
        return Err(ActionError::new(
            "TypeError",
            format!(
                "the JSON object must be str, bytes or bytearray, not {}",
                type_name(&raw)
            ),
        ));
    };
    let parsed: Value =
        serde_json::from_str(&raw).map_err(|e| ActionError::new("json.decoder.JSONDecodeError", e.to_string()))?;
    let Value::Object(parsed) = parsed else {
        return Err(ActionError::new(
            "TypeError",
            format!("'{}' object is not a mapping", type_name(&parsed)),
        ));
    };
    let mut out = Map::new();
    out.insert("ok".into(), json!(true));
    out.extend(parsed);
    Ok(out)
}

/// Op `probe_stop`: `{ok: true, result: 'stopped' | 'not installed'}`.
pub async fn probe_stop(state: &DaemonState) -> Result<Map<String, Value>, ActionError> {
    let res = probe_eval(state, PROBE_STOP_JS).await?;
    let mut out = Map::new();
    out.insert("ok".into(), json!(true));
    out.insert("result".into(), res);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn templates_format_like_python_percent() {
        let js = probe_install_js(200, "(t, n) => n % 2");
        assert!(js.starts_with("(function(){\n  var p = window.__pyrisProbe = {buf: [], n: 0, err: null, on: true, max: 200, t0: performance.now()};\n  p.fn = ((t, n) => n % 2);\n"));
        assert!(js.ends_with("  requestAnimationFrame(tick);\n  return 'installed';\n})()"));
        assert!(probe_read_js(true).ends_with("return JSON.stringify(out); })(true)"));
        assert!(probe_read_js(false).ends_with("})(false)"));
        assert!(!PROBE_STOP_JS.contains('\n'));
    }
}
