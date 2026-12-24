//! Session, viewport and target resolution (Part D §6): where a raw input
//! action aims. Geometry always comes from CDP box models measured on the
//! node's own session, never from page JS (a page can poison its own
//! geometry APIs).
//!
//! - [`resolve_target`]: `index` | `x,y` | `frame_id`+`selector` to a
//!   [`Target`] (viewport-space aim point plus the true box), with every
//!   Pyris error string, the OOPIF frame-owner offset and the viewport clamp.
//! - [`ensure_foreground`], [`main_viewport`], [`scroll_offset`]: exported
//!   helpers the daemon side (WP7, WP4) also calls.
//! - [`InputBoxResolver`], [`link_capture`]: `_resolve_target(index=N)` as
//!   WP4's `/shot?clip_index=` and Set-of-Mark calibration use it, synthetic
//!   indices included.

use super::super::capture::{self, BoxResolver, CaptureLinks};
use super::super::cdp::{CdpClient, CdpError};
use super::super::daemon_state::DaemonState;
use super::super::error::BrowserError;
use super::super::session::Page;
use super::super::traits::{ActionCtx, ActionError, EnhancedNode, IndexSource, SYNTHETIC_BASE};
use super::frames::{frame_target, synthetic_entry};
use super::num::PyNum;
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use std::sync::Arc;

/// pyris: `Target`: the aim point (`cx`, `cy`; clamped into the viewport for
/// index and frame targets) and the element's true border box in viewport
/// px (`None` for raw coordinates).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Target {
    pub cx: PyNum,
    pub cy: PyNum,
    pub box_: Option<BoxRect>,
}

/// A `{x, y, w, h}` box in viewport px, each value typed as Python had it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BoxRect {
    pub x: PyNum,
    pub y: PyNum,
    pub w: PyNum,
    pub h: PyNum,
}

impl BoxRect {
    /// Axis-aligned bounds of a CDP quad (`[x1,y1,x2,y2,...]`):
    /// `{x: min(xs), y: min(ys), w: max(xs)-min(xs), h: max(ys)-min(ys)}`.
    pub fn from_quad(q: &[PyNum]) -> Option<BoxRect> {
        let xs: Vec<PyNum> = q.iter().step_by(2).copied().collect();
        let ys: Vec<PyNum> = q.iter().skip(1).step_by(2).copied().collect();
        let (x0, y0) = (PyNum::min_of(&xs)?, PyNum::min_of(&ys)?);
        let (x1, y1) = (PyNum::max_of(&xs)?, PyNum::max_of(&ys)?);
        Some(BoxRect {
            x: x0,
            y: y0,
            w: x1.py_sub(x0),
            h: y1.py_sub(y0),
        })
    }

    /// `{"x", "y", "w", "h"}` in that order.
    pub fn to_json(&self) -> Value {
        json!({"x": self.x.to_json(), "y": self.y.to_json(), "w": self.w.to_json(), "h": self.h.to_json()})
    }
}

/// The numbers of a CDP quad array (`model.border`), typed as `json.loads`
/// would type them.
pub fn quad(v: Option<&Value>) -> Vec<PyNum> {
    v.and_then(Value::as_array)
        .map(|a| a.iter().filter_map(PyNum::from_json).collect())
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// CDP plumbing

/// A CDP failure as the Python exception the engine would have raised:
/// a timeout is a `TimeoutError` (the registry reports it as "due to
/// timeout"), everything else keeps the core's error text.
pub fn cdp_error(e: CdpError) -> ActionError {
    if e.is_timeout() {
        return ActionError::new("TimeoutError", e.to_string());
    }
    BrowserError::Cdp(e).into()
}

/// One CDP command on an explicit session.
pub async fn send(cdp: &CdpClient, method: &str, params: Value, session_id: Option<&str>) -> Result<Value, ActionError> {
    cdp.send(method, params, session_id).await.map_err(cdp_error)
}

/// pyris: `ensure_foreground(cdp)`: `Page.bringToFront` then
/// `Emulation.setFocusEmulationEnabled{enabled:true}`; any failure is
/// ignored (a failed bringToFront skips the second call). A headless tab that
/// is not the active one reports `document.hasFocus()` false and
/// `visibilityState` hidden: games pause, emulators stall (confirmed live
/// 2026-10-27). Called by every raw action through [`cdp_for`], and by the
/// daemon before every dispatch and after /start.
pub async fn ensure_foreground(page: &Page) {
    let _ = page.bring_to_front().await;
}

/// pyris: `_cdp(browser_session)`: the focused page's client and session,
/// foregrounded first.
pub async fn cdp_for(ctx: &ActionCtx) -> (CdpClient, String) {
    ensure_foreground(&ctx.page).await;
    (ctx.page.cdp().clone(), ctx.page.session_id().to_string())
}

/// pyris: `_main_viewport(browser_session)`: the focused page's layout
/// viewport in CSS px (the `Input.dispatch*` space), `int()`-truncated.
pub async fn main_viewport(page: &Page) -> Result<(i64, i64), ActionError> {
    let m = send(page.cdp(), "Page.getLayoutMetrics", Value::Null, Some(page.session_id())).await?;
    let vp = m
        .get("layoutViewport")
        .ok_or_else(|| ActionError::new("KeyError", "'layoutViewport'"))?;
    let dim = |k: &str| -> Result<i64, ActionError> {
        let v = vp
            .get(k)
            .and_then(Value::as_f64)
            .ok_or_else(|| ActionError::new("KeyError", format!("'{k}'")))?;
        Ok(v.trunc() as i64)
    };
    Ok((dim("clientWidth")?, dim("clientHeight")?))
}

/// pyris: `scroll_offset(client, sid)`: `(scrollX, scrollY)`, to turn a
/// viewport coordinate into the document-absolute one
/// `Page.captureScreenshot`'s `clip` expects (confirmed live 2026-10-26: a
/// scrolled page otherwise captures the wrong, often blank, region).
/// Unparseable values give `(0, 0)`; CDP failures propagate.
pub async fn scroll_offset(cdp: &CdpClient, session_id: &str) -> Result<(PyNum, PyNum), ActionError> {
    let r = send(
        cdp,
        "Runtime.evaluate",
        json!({"expression": "JSON.stringify([window.scrollX, window.scrollY])", "returnByValue": true}),
        Some(session_id),
    )
    .await?;
    let parsed = r
        .pointer("/result/value")
        .and_then(Value::as_str)
        .and_then(|s| serde_json::from_str::<Value>(s).ok());
    if let Some(Value::Array(a)) = parsed {
        if a.len() == 2 {
            if let (Some(x), Some(y)) = (PyNum::from_json(&a[0]), PyNum::from_json(&a[1])) {
                return Ok((x, y));
            }
        }
    }
    Ok((PyNum::Int(0), PyNum::Int(0)))
}

// ---------------------------------------------------------------------------
// Index targets

/// Unreachable with the Rust index (it always exists); kept for parity.
pub const NO_SELECTOR_MAP: &str = "this engine build exposes no cached selector map (_cached_selector_map): \
index targets are unavailable — the browser-use engine was renamed or upgraded.";

/// pyris: `_node_for_index(browser_session, index)`: the node the last
/// /state indexed under `index`. Before any /state the map is empty
/// (browser-use's default), so that is the same stale error.
pub fn node_for_index(index_src: &dyn IndexSource, index: i64) -> Result<EnhancedNode, ActionError> {
    let stale = || {
        ActionError::value(format!(
            "stale index {index}: not in the current selector map. Call /state to refresh the index, then retry."
        ))
    };
    if index < 0 {
        return Err(stale());
    }
    index_src.engine_node(index as u64).map_err(|_| stale())
}

/// pyris: `_node_connected(cdp_client, sid, backend_node_id)`: CDP still
/// resolves the node and it is in its document. Distinguishes "detached
/// since /state" from "present but unmeasurable". Any failure is `false`.
pub async fn node_connected(cdp: &CdpClient, session_id: &str, backend_node_id: i64) -> bool {
    let Ok(r) = send(cdp, "DOM.resolveNode", json!({"backendNodeId": backend_node_id}), Some(session_id)).await else {
        return false;
    };
    let Some(object_id) = r.pointer("/object/objectId").and_then(Value::as_str) else {
        return false;
    };
    let Ok(probe) = send(
        cdp,
        "Runtime.callFunctionOn",
        json!({"objectId": object_id, "functionDeclaration": "function() { return this.isConnected; }", "returnByValue": true}),
        Some(session_id),
    )
    .await
    else {
        return false;
    };
    probe
        .pointer("/result/value")
        .is_some_and(super::super::pyfmt::truthy)
}

/// browser-use `cdp_client_for_node(node)` (Part F §4.6): the session the
/// node's DOM came from. 1. `node.session_id` if that session is live;
/// 2. the session of the target that owns `node.frame_id`; 3. the session of
/// `node.target_id`; 4. the focused page. Never fails (browser-use falls
/// through to the focused session the same way).
pub async fn session_for_node(page: &Page, node: &EnhancedNode) -> String {
    let inst = page.instance();
    let nonempty = |s: &&str| !s.is_empty();
    if let Some(sid) = node.session_id.as_deref().filter(nonempty) {
        if inst.registry().by_session(sid).is_some() {
            return sid.to_string();
        }
    }
    if let Some(fid) = node.frame_id.as_deref().filter(nonempty) {
        if let Some(sid) = session_for_frame(page, fid).await {
            return sid;
        }
    }
    if let Some(tid) = node.target_id.as_deref().filter(nonempty) {
        if let Some(sid) = inst.session_for_target(tid) {
            return sid;
        }
    }
    page.session_id().to_string()
}

/// browser-use `cdp_client_for_frame(frame_id)`: the session of the page or
/// iframe target whose frame tree holds `frame_id` (an OOPIF's root frame
/// has the OOPIF target's id).
async fn session_for_frame(page: &Page, frame_id: &str) -> Option<String> {
    let inst = page.instance();
    if let Some(t) = inst.registry().get(frame_id) {
        if let Some(sid) = t.session_id.filter(|_| t.kind == "iframe" || t.kind == "page") {
            return Some(sid);
        }
    }
    for t in inst.targets() {
        if t.kind != "page" && t.kind != "iframe" {
            continue;
        }
        let Some(sid) = t.session_id else { continue };
        let Ok(tree) = send(page.cdp(), "Page.getFrameTree", Value::Null, Some(&sid)).await else {
            continue;
        };
        if tree.get("frameTree").is_some_and(|ft| tree_has_frame(ft, frame_id)) {
            return Some(sid);
        }
    }
    None
}

fn tree_has_frame(node: &Value, frame_id: &str) -> bool {
    if node.pointer("/frame/id").and_then(Value::as_str) == Some(frame_id) {
        return true;
    }
    node.get("childFrames")
        .and_then(Value::as_array)
        .is_some_and(|c| c.iter().any(|ch| tree_has_frame(ch, frame_id)))
}

// ---------------------------------------------------------------------------
// resolve_target

/// pyris: `_resolve_target(browser_session, index, x, y, frame_id, selector)`.
///
/// - `index` >= 100000: a synthetic cross-origin-frame element from the
///   last /state, resolved through [`frame_target`].
/// - `frame_id` + `selector`: an element inside a (cross-origin) frame.
/// - `index`: scroll the node into view (a side effect) and measure its
///   border box on the node's own session; an OOPIF node gets its frame
///   owner's offset added (confirmed live 2026-10-27: a checkbox at viewport
///   (213,337) read as (9,20) without it). Three distinct failures: stale,
///   gone, present-but-no-box.
/// - `x`, `y`: passed through unchanged (no clamp, no rounding).
///
/// The aim point of index and frame targets is clamped into the viewport so
/// a partly clipped element still gets a hit; the box stays unclamped.
pub async fn resolve_target(
    page: &Page,
    index_src: &dyn IndexSource,
    index: Option<i64>,
    x: Option<PyNum>,
    y: Option<PyNum>,
    frame_id: Option<&str>,
    selector: Option<&str>,
) -> Result<Target, ActionError> {
    if index.is_some() && frame_id.is_some() {
        return Err(ActionError::value(
            "target with either \"index\" or \"frame_id\"+\"selector\", not both",
        ));
    }
    if let Some(i) = index.filter(|&i| i >= SYNTHETIC_BASE as i64) {
        let entry = synthetic_entry(index_src, i)?;
        return frame_target(
            page,
            &Value::String(entry.frame_id),
            &Value::String(entry.selector),
        )
        .await;
    }
    if let Some(fid) = frame_id {
        let Some(sel) = selector.filter(|s| !s.is_empty()) else {
            return Err(ActionError::value(
                "\"frame_id\" needs a \"selector\" (CSS) to target an element inside the frame",
            ));
        };
        return frame_target(page, &Value::String(fid.to_string()), &Value::String(sel.to_string())).await;
    }
    if let Some(index) = index {
        return index_target(page, index_src, index).await;
    }
    if let (Some(x), Some(y)) = (x, y) {
        return Ok(Target { cx: x, cy: y, box_: None });
    }
    Err(ActionError::value(
        "this action needs an element \"index\" or explicit \"x\" and \"y\" coordinates",
    ))
}

/// [`resolve_target`] for an action context.
pub async fn resolve_target_ctx(
    ctx: &ActionCtx,
    index: Option<i64>,
    x: Option<PyNum>,
    y: Option<PyNum>,
    frame_id: Option<&str>,
    selector: Option<&str>,
) -> Result<Target, ActionError> {
    resolve_target(&ctx.page, ctx.index.as_ref(), index, x, y, frame_id, selector).await
}

/// pyris: `_resolve_target(session, index=N).box` for WP4's capture
/// handlers: the element's true (unclamped) viewport border box `[x, y, w,
/// h]`, scrolled into view first. Engine indices are measured exactly as
/// the raw input actions measure them (OOPIF owner offset included);
/// synthetic indices (>= 100000) go through `_frame_target`.
pub struct InputBoxResolver {
    pub index: Arc<dyn IndexSource>,
}

impl BoxResolver for InputBoxResolver {
    fn resolve_index<'a>(&'a self, page: &'a Page, index: i64) -> BoxFuture<'a, Result<[f64; 4], ActionError>> {
        Box::pin(async move {
            let t = resolve_target(page, self.index.as_ref(), Some(index), None, None, None, None).await?;
            // An index target always carries its box (`None` is raw x,y only).
            let b = t.box_.ok_or_else(|| ActionError::new("AttributeError", "'NoneType' object has no attribute 'x'"))?;
            Ok([b.x.f(), b.y.f(), b.w.f(), b.h.f()])
        })
    }
}

/// Set WP4's capture links with WP3's resolver: `links.resolver` is filled
/// with an [`InputBoxResolver`] over `links.index` unless one is given. The
/// control plane (WP7) calls this where it would call [`capture::link`],
/// and again whenever the index source changes.
pub fn link_capture(state: &DaemonState, mut links: CaptureLinks) {
    if links.resolver.is_none() {
        if let Some(index) = links.index.clone() {
            links.resolver = Some(Arc::new(InputBoxResolver { index }));
        }
    }
    capture::link(state, links);
}

fn gone(index: i64, e: &ActionError) -> ActionError {
    ActionError::value(format!(
        "element for index {index} is gone (detached since last /state): {}. Call /state to re-index.",
        e.message
    ))
}

async fn index_target(page: &Page, index_src: &dyn IndexSource, index: i64) -> Result<Target, ActionError> {
    let node = node_for_index(index_src, index)?;
    let sid = session_for_node(page, &node).await;
    let cdp = page.cdp();
    let backend = json!({"backendNodeId": node.backend_node_id});
    let measured = async {
        send(cdp, "DOM.scrollIntoViewIfNeeded", backend.clone(), Some(&sid)).await?;
        send(cdp, "DOM.getBoxModel", backend.clone(), Some(&sid)).await
    }
    .await;
    let model = match measured {
        Ok(m) => m,
        Err(e) => {
            if node_connected(cdp, &sid, node.backend_node_id).await {
                return Err(ActionError::value(format!(
                    "element for index {index} has no visible box (zero-size or display:none): it is present but not hittable — no re-index needed."
                )));
            }
            return Err(gone(index, &e));
        }
    };
    let border = model
        .pointer("/model/border")
        .ok_or_else(|| ActionError::new("KeyError", "'model'"))?;
    let mut bx = BoxRect::from_quad(&quad(Some(border)))
        .ok_or_else(|| ActionError::value("min() arg is an empty sequence"))?;
    if bx.w.le(PyNum::Int(0)) || bx.h.le(PyNum::Int(0)) {
        return Err(ActionError::value(format!(
            "element for index {index} has no visible box (zero-size): it is present but not hittable — no re-index needed."
        )));
    }
    // A node in a site-isolated OOPIF was measured on ITS session: the box
    // is frame-local. Add the frame owner's box from the main session.
    let main_sid = page.session_id();
    if sid != main_sid {
        let fid = node
            .target_id
            .as_deref()
            .filter(|s| !s.is_empty())
            .or(node.frame_id.as_deref().filter(|s| !s.is_empty()));
        if let Some(fid) = fid {
            let offset = async {
                let owner = send(cdp, "DOM.getFrameOwner", json!({"frameId": fid}), Some(main_sid)).await?;
                let backend = owner.get("backendNodeId").cloned().unwrap_or(Value::Null);
                let model = send(cdp, "DOM.getBoxModel", json!({"backendNodeId": backend}), Some(main_sid)).await?;
                let fq = quad(model.pointer("/model/border"));
                let xs: Vec<PyNum> = fq.iter().step_by(2).copied().collect();
                let ys: Vec<PyNum> = fq.iter().skip(1).step_by(2).copied().collect();
                match (PyNum::min_of(&xs), PyNum::min_of(&ys)) {
                    (Some(ox), Some(oy)) => Ok((ox, oy)),
                    _ => Err(ActionError::value("min() arg is an empty sequence")),
                }
            }
            .await;
            if let Ok((ox, oy)) = offset {
                bx.x = bx.x.py_add(ox);
                bx.y = bx.y.py_add(oy);
            }
        }
    }
    let cx = bx.x.py_add(bx.w.half());
    let cy = bx.y.py_add(bx.h.half());
    let (vw, vh) = main_viewport(page).await?;
    Ok(Target {
        cx: PyNum::clamp_viewport(cx, vw - 1),
        cy: PyNum::clamp_viewport(cy, vh - 1),
        box_: Some(bx),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::traits::FakeIndex;

    #[test]
    fn quads_keep_json_typing() {
        let q = quad(Some(&json!([8, 20.5, 108, 20.5, 108, 80, 8, 80])));
        let b = BoxRect::from_quad(&q).unwrap();
        assert_eq!(b.x, PyNum::Int(8));
        assert_eq!(b.y, PyNum::Float(20.5));
        assert_eq!(b.w, PyNum::Int(100));
        assert_eq!(b.h, PyNum::Float(59.5));
        assert_eq!(
            crate::browser::pyfmt::py_json(&b.to_json()),
            r#"{"x": 8, "y": 20.5, "w": 100, "h": 59.5}"#
        );
    }

    #[test]
    fn stale_index_messages() {
        let idx = FakeIndex::default();
        assert_eq!(
            node_for_index(&idx, 42).unwrap_err().to_string(),
            "ValueError: stale index 42: not in the current selector map. Call /state to refresh the index, then retry."
        );
        assert!(node_for_index(&idx, -1).unwrap_err().message.starts_with("stale index -1:"));
    }
}
