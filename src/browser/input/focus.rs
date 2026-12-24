//! Keyboard delivery (Part D §7): `key_session` with focus-theft refocus,
//! `focus_summary` and the key landing report.
//!
//! Keys go to whatever the page has focused, and a game or editor inside an
//! iframe often has nothing focused at all. With `frame_id` the frame's
//! document is focused first (the `selector`, else its first focusable
//! element, else the window) and, for a site-isolated frame, the events go
//! out on that frame's own session so they cannot land anywhere else. A
//! nested ad iframe can keep stealing focus, so callers re-run
//! [`KeySession::refocus`] before every down and up.

use super::super::cdp::CdpClient;
use super::super::pyfmt::{py_json, py_repr_str, py_str, truthy};
use super::super::traits::{ActionCtx, ActionError};
use super::frames::frame_world;
use super::targeting::{cdp_for, send};
use serde_json::{json, Value};

/// pyris: `_FOCUS_SUMMARY_JS`, verbatim.
pub const FOCUS_SUMMARY_JS: &str = r"(() => { const a = document.activeElement; if (!a || a === document.body) return 'BODY (nothing focused)';
  return a.tagName + (a.id ? '#' + a.id : '') + (a.className && typeof a.className === 'string' ? '.' + a.className.split(/\s+/)[0] : ''); })()";

/// The default focus target inside a frame when no selector is given.
pub const DEFAULT_FOCUS_TARGET: &str =
    r#"document.querySelector("canvas,[tabindex],input,textarea,button,[contenteditable]")"#;

/// pyris: the `(client, session_id, where, refocus)` `_key_session` returns.
pub struct KeySession {
    pub cdp: CdpClient,
    /// The session keys are dispatched on (the frame's own for an OOPIF).
    pub session_id: String,
    /// `"main"` or the frame id.
    pub where_: String,
    refocus: Option<Refocus>,
}

struct Refocus {
    expression: String,
    context_id: i64,
}

impl KeySession {
    /// Re-assert the frame's focus (blur a focused child `<iframe>`, focus
    /// the target); a no-op for the main document. CDP errors propagate.
    pub async fn refocus(&self) -> Result<(), ActionError> {
        let Some(r) = &self.refocus else { return Ok(()) };
        send(
            &self.cdp,
            "Runtime.evaluate",
            json!({"expression": r.expression, "contextId": r.context_id, "returnByValue": true}),
            Some(&self.session_id),
        )
        .await
        .map(|_| ())
    }
}

/// The refocus expression for a frame (`target_expr` is a JS expression).
pub fn refocus_expression(target_expr: &str) -> String {
    format!(
        "(() => {{ window.focus(); const a = document.activeElement; \
if (a && a.tagName === \"IFRAME\" && a.blur) a.blur(); \
const t = {target_expr}; \
if (t && t.focus) t.focus(); return true; }})()"
    )
}

/// pyris: `_key_session(browser_session, frame_id, selector)`. Without a
/// (truthy) `frame_id`: the focused page's session, `where = "main"`. With
/// one: an isolated world in the frame, focused once before returning. An
/// explicit `selector` must match EXACTLY one element (0 or >1 raise, as the
/// mouse resolver does).
pub async fn key_session(ctx: &ActionCtx, frame_id: Option<&str>, selector: Option<&str>) -> Result<KeySession, ActionError> {
    let (cdp, sid) = cdp_for(ctx).await;
    let Some(frame_id) = frame_id.filter(|f| !f.is_empty()) else {
        return Ok(KeySession {
            cdp,
            session_id: sid,
            where_: "main".into(),
            refocus: None,
        });
    };
    let (wsid, context_id) = frame_world(&cdp, &ctx.instance, &sid, &Value::String(frame_id.into()), "pyris-keys").await?;
    let target_expr = match selector.filter(|s| !s.is_empty()) {
        Some(sel) => {
            let probe_sel = py_json(&Value::String(sel.into()));
            let probe = format!("(() => document.querySelectorAll({probe_sel}).length)()");
            let r = send(
                &cdp,
                "Runtime.evaluate",
                json!({"expression": probe, "contextId": context_id, "returnByValue": true}),
                Some(&wsid),
            )
            .await?;
            let n = r
                .pointer("/result/value")
                .filter(|v| truthy(v))
                .cloned()
                .unwrap_or(json!(0));
            let (sel_r, fid_r) = (py_repr_str(sel), py_repr_str(frame_id));
            if !truthy(&n) {
                return Err(ActionError::value(format!("selector {sel_r} matched nothing in frame {fid_r}")));
            }
            if n.as_f64().is_some_and(|x| x > 1.0) {
                return Err(ActionError::value(format!(
                    "selector {sel_r} matched {} elements in frame {fid_r}; narrow the selector",
                    py_str(&n)
                )));
            }
            format!("document.querySelector({probe_sel})")
        }
        None => DEFAULT_FOCUS_TARGET.to_string(),
    };
    let ks = KeySession {
        cdp,
        session_id: wsid,
        where_: frame_id.to_string(),
        refocus: Some(Refocus {
            expression: refocus_expression(&target_expr),
            context_id,
        }),
    };
    ks.refocus().await?;
    Ok(ks)
}

/// pyris: `_focus_summary(client, sid)`: `TAG#id.firstClass` of the active
/// element, `BODY (nothing focused)`, or `?` on any failure.
pub async fn focus_summary(cdp: &CdpClient, session_id: &str) -> String {
    match send(
        cdp,
        "Runtime.evaluate",
        json!({"expression": FOCUS_SUMMARY_JS, "returnByValue": true}),
        Some(session_id),
    )
    .await
    {
        Ok(r) => match r.pointer("/result/value").filter(|v| truthy(v)) {
            Some(v) => py_str(v),
            None => "?".into(),
        },
        Err(_) => "?".into(),
    }
}

fn count_frames(node: &Value) -> usize {
    node.get("childFrames")
        .and_then(Value::as_array)
        .map(|c| c.iter().map(|f| 1 + count_frames(f)).sum())
        .unwrap_or(0)
}

/// pyris: `_key_landing_report(client, sid, where)`: `focus: ... | frame:
/// ...`, plus, when a key landed on an unfocused main document of a page
/// that has other frames (same-process descendants plus `iframe` targets),
/// a hint to pass `frame_id`.
pub async fn key_landing_report(cdp: &CdpClient, session_id: &str, where_: &str) -> String {
    let focus = focus_summary(cdp, session_id).await;
    let mut report = format!("focus: {focus} | frame: {where_}");
    if where_ == "main" && focus.starts_with("BODY") {
        let counted = async {
            let tree = send(cdp, "Page.getFrameTree", Value::Null, Some(session_id)).await?;
            let tree = tree
                .get("frameTree")
                .cloned()
                .ok_or_else(|| ActionError::new("KeyError", "'frameTree'"))?;
            let mut n = count_frames(&tree);
            let infos = send(cdp, "Target.getTargets", Value::Null, Some(session_id)).await?;
            let infos = infos
                .get("targetInfos")
                .and_then(Value::as_array)
                .ok_or_else(|| ActionError::new("KeyError", "'targetInfos'"))?;
            n += infos
                .iter()
                .filter(|t| t.get("type").and_then(Value::as_str) == Some("iframe"))
                .count();
            Ok::<usize, ActionError>(n)
        }
        .await;
        if let Ok(n) = counted {
            if n > 0 {
                report.push_str(&format!(
                    " | hint: nothing in the main document had focus and the page has {n} other frame(s); \
if the target lives in one (a game, emulator, editor), pass frame_id from GET /frames"
                ));
            }
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expressions_match_pyris() {
        assert_eq!(
            refocus_expression(DEFAULT_FOCUS_TARGET),
            "(() => { window.focus(); const a = document.activeElement; if (a && a.tagName === \"IFRAME\" && a.blur) a.blur(); const t = document.querySelector(\"canvas,[tabindex],input,textarea,button,[contenteditable]\"); if (t && t.focus) t.focus(); return true; })()"
        );
        assert!(FOCUS_SUMMARY_JS.contains("split(/\\s+/)[0]"));
        assert_eq!(count_frames(&json!({"childFrames": [{"childFrames": [{}]}, {}]})), 3);
    }
}
