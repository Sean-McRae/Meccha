//! `GET /focus` (spec Part C §4): what has keyboard focus in the focused
//! tab (check input routing before sending keys).

use super::super::daemon_state::DaemonState;
use super::super::dispatch::{Request, Response};
use super::super::net::{no_session, report_provenance, PyException, ReadResult};
use super::super::pyfmt;
use super::focused_session;
use serde_json::{json, Value};
use std::sync::Arc;

/// pyris: `_FOCUS_JS`, verbatim.
pub const FOCUS_JS: &str = r#"(function(){
  var a = document.activeElement;
  if (!a || a === document.body) return {node_name: a ? a.nodeName : null, note: 'nothing focused'};
  var keep = {};
  for (var i = 0; i < a.attributes.length; i++) {
    var at = a.attributes[i];
    if (['id','class','type','src','placeholder','role','name'].indexOf(at.name) !== -1) keep[at.name] = at.value;
  }
  var out = {node_name: a.nodeName, attributes: keep,
             text: (a.textContent || '').trim().slice(0, 80) || null};
  if (a.nodeName === 'IFRAME') out.note = 'focus is inside this iframe; use /frames + /js{frame_id} to inspect it';
  return out;
})()"#;

/// pyris: `focus` (GET /focus).
pub async fn focus(state: Arc<DaemonState>, _req: Request) -> ReadResult {
    let Some(inst) = state.instance() else {
        return Ok(no_session());
    };
    let page = focused_session(&inst).await?;
    let r = page
        .send(
            "Runtime.evaluate",
            json!({"expression": FOCUS_JS, "returnByValue": true}),
        )
        .await
        .map_err(PyException::from)?;
    report_provenance(
        &state,
        "GET /focus",
        vec![page.info().map(|t| t.url).unwrap_or_default()],
    );
    if let Some(details) = r.get("exceptionDetails") {
        return Ok(Response::json(
            502,
            json!({"error": pyfmt::py_trunc_chars(&pyfmt::py_repr(details), 300)}),
        ));
    }
    let value = r
        .get("result")
        .and_then(|res| res.get("value"))
        .cloned()
        .unwrap_or(Value::Null);
    Ok(Response::ok(value))
}
