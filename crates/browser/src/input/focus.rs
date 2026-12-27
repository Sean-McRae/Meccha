//! Keyboard delivery: `key_session` with focus-theft refocus,
//! `focus_summary` and the key landing report.
//!
//! Keys go to whatever the page has focused, and a game or editor inside an
//! iframe often has nothing focused at all. With `frame_id` the frame's
//! document is focused first (the `selector`, else its first focusable
//! element, else the window) and, for a site-isolated frame, the events go
//! out on that frame's own session so they cannot land anywhere else. A
//! nested ad iframe can keep stealing focus, so callers re-run
//! [`KeySession::refocus`] before every down and up.
//!
//! Deliberate fix (not in the contract): refocusing alone leaves a window. The key
//! event is a separate message, so a thief whose timer fires between the
//! refocus and the event gets the key (measured on `focus_thief.html`: the
//! ad's focus grab less than 1 ms before the key, which went to the ad). So each
//! refocus also arms a guard for the key events that follow, see
//! [`guarded_refocus`].

use super::super::cdp::CdpClient;
use super::super::pyfmt::{py_json, py_repr_str, py_str, truthy};
use super::super::traits::{ActionCtx, ActionError};
use super::frames::frame_world;
use super::targeting::{cdp_for, send};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::Duration;

/// Longest wait for a page to draw one frame: a busy machine without a graphics
/// card takes over half a second for one. Where none came last time, as in a
/// frame scrolled out of sight, the next wait is short.
const DRAWN_PATIENCE: [Duration; 2] = [Duration::from_millis(150), Duration::from_secs(2)];
static DREW: AtomicBool = AtomicBool::new(true);

/// Wait until the page has drawn its next frame. A game looks at its keys and
/// buttons once per frame, so what was pressed and let go between two frames
/// never happened to it, and how long a frame takes is the page's business:
/// 16 ms for one, 200 ms for a scene drawn without a graphics card. A hidden
/// page draws nothing and is not waited for.
pub async fn drawn(cdp: &CdpClient, session_id: &str, context_id: Option<i64>) {
    let mut p = json!({
        "expression": "document.hidden || new Promise((r) => requestAnimationFrame(() => r(true)))",
        "awaitPromise": true,
        "returnByValue": true,
    });
    if let Some(id) = context_id {
        p["contextId"] = json!(id);
    }
    let patience = DRAWN_PATIENCE[DREW.load(Relaxed) as usize];
    let came = tokio::time::timeout(patience, send(cdp, "Runtime.evaluate", p, Some(session_id))).await;
    DREW.store(came.is_ok(), Relaxed);
}

/// Verbatim.
pub const FOCUS_SUMMARY_JS: &str = r"(() => { const a = document.activeElement; if (!a || a === document.body) return 'BODY (nothing focused)';
  return a.tagName + (a.id ? '#' + a.id : '') + (a.className && typeof a.className === 'string' ? '.' + a.className.split(/\s+/)[0] : ''); })()";

/// The default focus target inside a frame when no selector is given.
pub const DEFAULT_FOCUS_TARGET: &str =
    r#"document.querySelector("canvas,[tabindex],input,textarea,button,[contenteditable]")"#;

/// the `(client, session_id, where, refocus)` `_key_session` returns.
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
    /// the target) and keep it there until the next key event has arrived;
    /// a no-op for the main document. CDP errors propagate.
    pub async fn refocus(&self) -> Result<(), ActionError> {
        self.refocus_for(1).await
    }

    /// [`drawn`], for the document the keys go to.
    pub async fn drawn(&self) {
        drawn(&self.cdp, &self.session_id, self.refocus.as_ref().map(|r| r.context_id)).await;
    }

    /// [`KeySession::refocus`], guarding the next `events` key events (2 for
    /// a down and up sent back to back).
    pub async fn refocus_for(&self, events: u32) -> Result<(), ActionError> {
        let Some(r) = &self.refocus else { return Ok(()) };
        send(
            &self.cdp,
            "Runtime.evaluate",
            json!({"expression": guarded_refocus(&r.expression, events), "contextId": r.context_id, "returnByValue": true}),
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

/// Focus steals one guard undoes before it gives up, so two scripts that
/// both insist on the focus cannot spin the renderer.
const GUARD_REGRABS: u32 = 32;

/// `refocus` (an expression), then a guard on it: until `events` trusted key
/// events have reached this frame, a window `blur` (what a focus steal by a
/// child or sibling frame looks like from here) runs `refocus` again in a
/// microtask. That is still inside the thief's own task, before the renderer
/// can take the key event off its queue, so no steal can fall between the
/// refocus and the key. Lives in the isolated world: the page cannot see it.
pub fn guarded_refocus(refocus: &str, events: u32) -> String {
    format!(
        "(() => {{ if (globalThis.__mecchaKeyGuardOff) globalThis.__mecchaKeyGuardOff(); \
const grab = () => {refocus}; const r = grab(); \
let events = {events}, regrabs = {GUARD_REGRABS}; \
const key = (e) => {{ if (e.isTrusted && --events <= 0) off(); }}; \
const blur = (e) => {{ if (e.target !== window) return; if (regrabs-- <= 0) return off(); \
queueMicrotask(() => {{ if (globalThis.__mecchaKeyGuardOff === off) grab(); }}); }}; \
const off = () => {{ removeEventListener('keydown', key, true); removeEventListener('keyup', key, true); \
removeEventListener('blur', blur, true); globalThis.__mecchaKeyGuardOff = null; }}; \
globalThis.__mecchaKeyGuardOff = off; addEventListener('keydown', key, true); \
addEventListener('keyup', key, true); addEventListener('blur', blur, true); return r; }})()"
    )
}

/// Keep the caret where a click on `selector` in the frame just put it, so
/// typing survives a focus thief. Remembers the element the click focused,
/// and follows the frame's own focus moves from there (a one-time-code form
/// that advances to its next box): only a loss to another frame is undone.
/// `None` when that is not an element of this frame's document (the
/// click focused nothing, or a nested frame): the keys then go to whatever
/// the page has focused, as in the contract.
pub async fn key_session_at_caret(ctx: &ActionCtx, frame_id: &Value, selector: &Value) -> Option<KeySession> {
    let (cdp, sid) = cdp_for(ctx).await;
    let (wsid, context_id) = frame_world(&cdp, &ctx.instance, &sid, frame_id, "meccha-keys").await.ok()?;
    let sel = py_json(selector);
    // A thief may already have the focus: then the clicked element itself.
    let remember = format!(
        "(() => {{ const el = document.querySelector({sel}); let a = document.activeElement; \
if (a && a.tagName === 'IFRAME' && a !== el) a = el; \
if (!a || a === document.body || a.tagName === 'IFRAME' || !a.focus) return false; \
globalThis.__mecchaCaret = a; \
if (!globalThis.__mecchaCaretWatch) {{ globalThis.__mecchaCaretWatch = true; \
document.addEventListener('focusin', (e) => {{ if (e.target.tagName !== 'IFRAME') globalThis.__mecchaCaret = e.target; }}, true); }} \
return true; }})()"
    );
    let r = send(
        &cdp,
        "Runtime.evaluate",
        json!({"expression": remember, "contextId": context_id, "returnByValue": true}),
        Some(&wsid),
    )
    .await
    .ok()?;
    if r.pointer("/result/value") != Some(&Value::Bool(true)) {
        return None;
    }
    Some(KeySession {
        cdp,
        session_id: wsid,
        where_: py_str(frame_id),
        refocus: Some(Refocus {
            expression: CARET_REFOCUS.to_string(),
            context_id,
        }),
    })
}

/// Give the remembered element its focus back; nothing while the focus is in
/// this document.
const CARET_REFOCUS: &str = "(() => { const t = globalThis.__mecchaCaret; const a = document.activeElement; \
if (document.hasFocus() && a && a.tagName !== 'IFRAME') return true; window.focus(); \
if (a && a.tagName === 'IFRAME' && a.blur) a.blur(); if (t && t.isConnected) t.focus(); return true; })()";

/// Without a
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
    let (wsid, context_id) = frame_world(&cdp, &ctx.instance, &sid, &Value::String(frame_id.into()), "meccha-keys").await?;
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

/// `TAG#id.firstClass` of the active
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

/// `focus: ... | frame:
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
    fn expressions_match_the_contract() {
        assert_eq!(
            refocus_expression(DEFAULT_FOCUS_TARGET),
            "(() => { window.focus(); const a = document.activeElement; if (a && a.tagName === \"IFRAME\" && a.blur) a.blur(); const t = document.querySelector(\"canvas,[tabindex],input,textarea,button,[contenteditable]\"); if (t && t.focus) t.focus(); return true; })()"
        );
        assert!(FOCUS_SUMMARY_JS.contains("split(/\\s+/)[0]"));
        assert_eq!(count_frames(&json!({"childFrames": [{"childFrames": [{}]}, {}]})), 3);
    }
}
