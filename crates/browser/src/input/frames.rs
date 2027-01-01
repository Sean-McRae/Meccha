//! Frames and OOPIF targeting and `frame_act` (§8).
//!
//! A same-process frame answers `Page.createIsolatedWorld` on the page's own
//! session; a site-isolated frame (OOPIF) rejects it there ("No frame for
//! given id found") and is reached through its own target session. Chrome
//! gives an OOPIF's target the same id as its frame, so that lookup is one
//! step.
//!
//! Session reuse: the contract attaches a second flat session to the OOPIF
//! (`Target.attachToTarget`) because browser-use tolerates several sessions
//! per target. The core here already auto-attaches every OOPIF and keeps one
//! session per target in its registry, and a second attach would replace
//! that registry entry (and its detach would orphan the live session), the
//! same bookkeeping damage the contract's "never attach the page target" rule
//! guards against. So [`frame_world`] uses the registry's session for the
//! OOPIF and only attaches (and later detaches) when the registry has none.
//! The observable behaviour (one round trip, no leaked sessions, the page
//! target never attached) is the contract's.

use super::super::cdp::CdpClient;
use super::super::actions::common::CdpSession;
use super::super::pyfmt::{py_json, py_repr, py_str, truthy};
use super::super::session::{BrowserInstance, Page};
use super::super::traits::{ActionCtx, ActionError, ActionResult, IndexSource, SyntheticEntry};
use super::focus::key_session_at_caret;
use super::keys::raw_key;
use super::mouse::{combined_mods_value, mod_bit, TargetArgs};
use super::num::PyNum;
use super::reach::{pressed, reach};
use super::state::held_mods;
use super::targeting::{cdp_for, main_viewport, quad, send, BoxRect, Target};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex};

/// Verbatim. Enumerates the
/// interactive elements of a frame from an isolated world; geometry is
/// frame-local viewport space.
pub const OOPIF_PROBE: &str = r##"() => {
  const sel = 'a,button,input,select,textarea,' +
    '[role=button],[role=checkbox],[role=link],[role=textbox],[onclick],' +
    '[tabindex]:not([tabindex="-1"])';
  const path = (el) => {
    if (el.id) return '#' + CSS.escape(el.id);
    const seg = [];
    for (let n = el; n && n.nodeType === 1 && n !== document.documentElement; n = n.parentElement) {
      let i = 1, s = n;
      while ((s = s.previousElementSibling)) if (s.tagName === n.tagName) i++;
      seg.unshift(n.tagName.toLowerCase() + ':nth-of-type(' + i + ')');
    }
    return seg.join(' > ');
  };
  const out = [], taken = new Set();
  const push = (el, r, via) => {
    taken.add(el);
    out.push({
      tag: el.tagName.toLowerCase(),
      id: el.id || null,
      role: el.getAttribute('role') || null,
      text: ((el.textContent || '') + ' ' + (el.placeholder || '') + ' ' +
             (el.alt || '')).trim().slice(0, 60),
      selector: path(el),
      x: r.x + r.width / 2, y: r.y + r.height / 2, w: r.width, h: r.height,
      via,
    });
  };
  document.querySelectorAll(sel).forEach((el) => {
    const r = el.getBoundingClientRect();
    if (!r || !r.width || !r.height) return;
    push(el, r, 'markup');
  });
  // Second pass: elements no markup marks interactive but a human would click
  // -- a pointer cursor, or a click handler set as a PROPERTY (frameworks and
  // hand-written game/app UIs: tiles, cards, canvases, custom buttons). A
  // clickable element with clickable descendants loses to them (a board
  // with tiles lists the tiles); one whose children merely inherit its
  // cursor keeps them folded in (a card with text).
  const vw = innerWidth, vh = innerHeight;
  const cands = [];
  for (const el of document.body ? document.body.getElementsByTagName('*') : []) {
    if (cands.length >= 160) break;
    if (taken.has(el)) continue;
    const r = el.getBoundingClientRect();
    if (!r.width || !r.height || r.bottom < 0 || r.right < 0 || r.top > vh || r.left > vw) continue;
    const own = typeof el.onclick === 'function';
    if (!own && getComputedStyle(el).cursor !== 'pointer') continue;
    if (!own && el.parentElement && getComputedStyle(el.parentElement).cursor === 'pointer') continue;
    cands.push([el, r, own ? 'onclick' : 'pointer']);
  }
  for (const [el, r, via] of cands) {
    if (cands.some(([o]) => o !== el && el.contains(o))) continue;
    push(el, r, via);
  }
  return JSON.stringify(out);
}"##;

/// The element probe `_frame_target` runs in the frame's isolated world
/// (the input package 747-754), verbatim.
pub const FRAME_TARGET_PROBE: &str = r#"(sel) => {
      const els = document.querySelectorAll(sel);
      if (!els.length) return {err: 'no-match'};
      if (els.length > 1) return {err: 'multi-match', n: els.length};
      const r = els[0].getBoundingClientRect();
      if (!r || !r.width || !r.height) return {err: 'invisible'};
      return {x: r.x + r.width / 2, y: r.y + r.height / 2, w: r.width, h: r.height};
    }"#;

/// Frame id -> session id of the OOPIF target.
/// Process-global (survives /stop -> /start), like the contract's module dict; a
/// stale entry fails its world creation, is dropped and re-resolved.
static OOPIF_SESSIONS: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(Default::default);

/// Sessions this module attached itself (and so may detach). Registry
/// sessions belong to the core and are never detached here.
static ATTACHED_HERE: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Default::default);

fn frame_key(frame_id: &Value) -> String {
    match frame_id {
        Value::String(s) => s.clone(),
        other => py_repr(other),
    }
}

async fn try_world(cdp: &CdpClient, sid: &str, frame_id: &Value, world_name: &str) -> Option<(String, i64)> {
    let w = send(
        cdp,
        "Page.createIsolatedWorld",
        // `grantUniveralAccess`: CDP's own (misspelled) parameter name.
        json!({"frameId": frame_id, "worldName": world_name, "grantUniveralAccess": true}),
        Some(sid),
    )
    .await
    .ok()?;
    let ctx = w.get("executionContextId").and_then(Value::as_i64)?;
    Some((sid.to_string(), ctx))
}

async fn detach_if_ours(cdp: &CdpClient, main_sid: &str, sid: &str) {
    let ours = ATTACHED_HERE.lock().unwrap().remove(sid);
    if ours {
        let _ = send(cdp, "Target.detachFromTarget", json!({"sessionId": sid}), Some(main_sid)).await;
    }
}

/// A session to `target_id`: the core's auto-attached one, else a new
/// flat attach (remembered as ours).
async fn session_to(cdp: &CdpClient, inst: &BrowserInstance, main_sid: &str, target_id: &str) -> Option<String> {
    if let Some(sid) = inst.session_for_target(target_id) {
        return Some(sid);
    }
    let att = send(
        cdp,
        "Target.attachToTarget",
        json!({"targetId": target_id, "flatten": true}),
        Some(main_sid),
    )
    .await
    .ok()?;
    let sid = att.get("sessionId").and_then(Value::as_str)?.to_string();
    ATTACHED_HERE.lock().unwrap().insert(sid.clone());
    Some(sid)
}

/// `_frame_world(client, main_sid, frame_id, world_name)`:
/// `(session_id, executionContextId)` of a new isolated world inside
/// `frame_id`. The session is `main_sid` for a same-process frame, the
/// OOPIF's own session for a site-isolated one. Only `iframe` targets are
/// ever attached (attaching the page's own target confuses session
/// bookkeeping); misses of the fallback scan are detached.
pub async fn frame_world(
    cdp: &CdpClient,
    inst: &BrowserInstance,
    main_sid: &str,
    frame_id: &Value,
    world_name: &str,
) -> Result<(String, i64), ActionError> {
    if let Some(w) = try_world(cdp, main_sid, frame_id, world_name).await {
        return Ok(w);
    }
    let key = frame_key(frame_id);
    let cached = OOPIF_SESSIONS.lock().unwrap().get(&key).cloned();
    if let Some(sid) = cached {
        if let Some(w) = try_world(cdp, &sid, frame_id, world_name).await {
            return Ok(w);
        }
        OOPIF_SESSIONS.lock().unwrap().remove(&key);
        detach_if_ours(cdp, main_sid, &sid).await;
    }
    let infos = send(cdp, "Target.getTargets", Value::Null, Some(main_sid)).await?;
    let iframe_targets: Vec<String> = infos
        .get("targetInfos")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|t| t.get("type").and_then(Value::as_str) == Some("iframe"))
        .filter_map(|t| t.get("targetId").and_then(Value::as_str).map(str::to_string))
        .collect();
    if let Value::String(fid) = frame_id {
        if iframe_targets.iter().any(|t| t == fid) {
            if let Some(sid) = session_to(cdp, inst, main_sid, fid).await {
                OOPIF_SESSIONS.lock().unwrap().insert(key.clone(), sid.clone());
                if let Some(w) = try_world(cdp, &sid, frame_id, world_name).await {
                    return Ok(w);
                }
                OOPIF_SESSIONS.lock().unwrap().remove(&key);
                detach_if_ours(cdp, main_sid, &sid).await;
            }
        }
    }
    // A frame whose id is not itself a target id (a same-process child of
    // an OOPIF): scan, detaching every miss.
    for tid in &iframe_targets {
        let Some(sid) = session_to(cdp, inst, main_sid, tid).await else {
            continue;
        };
        let root = send(cdp, "Page.getFrameTree", Value::Null, Some(&sid))
            .await
            .ok()
            .and_then(|t| t.pointer("/frameTree/frame/id").cloned());
        if root.as_ref() == Some(frame_id) {
            OOPIF_SESSIONS.lock().unwrap().insert(key.clone(), sid.clone());
            if let Some(w) = try_world(cdp, &sid, frame_id, world_name).await {
                return Ok(w);
            }
            // The contract detaches but leaves the cache entry (self-heals next time).
        }
        detach_if_ours(cdp, main_sid, &sid).await;
    }
    Err(ActionError::value(format!(
        "unknown frame_id {}; list frames via GET /frames",
        py_repr(frame_id)
    )))
}

/// The interactive
/// elements inside a frame (the /state synthetic-index source), via an
/// isolated world. Each entry `{tag, id, role, text, selector, x, y, w, h,
/// via}`.
pub async fn frame_interactive(
    cdp: &CdpClient,
    inst: &BrowserInstance,
    sid: &str,
    frame_id: &str,
) -> Result<Vec<Value>, ActionError> {
    let (sid2, exec_id) = frame_world(cdp, inst, sid, &Value::String(frame_id.to_string()), "meccha-index").await?;
    let r = send(
        cdp,
        "Runtime.callFunctionOn",
        json!({"functionDeclaration": OOPIF_PROBE, "executionContextId": exec_id, "returnByValue": true}),
        Some(&sid2),
    )
    .await?;
    let raw = r
        .pointer("/result/value")
        .filter(|v| truthy(v))
        .and_then(Value::as_str)
        .unwrap_or("[]");
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::Array(a)) => Ok(a),
        Ok(_) => Ok(Vec::new()),
        Err(e) => Err(ActionError::new("JSONDecodeError", e.to_string())),
    }
}

/// The entry the last
/// /state published for a synthetic index.
pub fn synthetic_entry(index_src: &dyn IndexSource, index: i64) -> Result<SyntheticEntry, ActionError> {
    u64::try_from(index)
        .ok()
        .and_then(|i| index_src.synthetic(i))
        .ok_or_else(|| {
            ActionError::value(format!(
                "stale synthetic index {index}: cross-origin frames were re-indexed since that /state \
(or the frame is gone). Call /state to refresh -- do NOT just retry this same integer, since a fresh \
/state can reassign it to a DIFFERENT element. If the page re-renders too fast for /state to keep up, \
target the element directly instead: frame_id+selector, or an evaluate/`/js` click."
            ))
        })
}

fn key_error(k: &str) -> ActionError {
    ActionError::new("KeyError", format!("'{k}'"))
}

fn num_field(v: &Value, k: &str) -> Result<PyNum, ActionError> {
    match v.get(k) {
        None => Err(key_error(k)),
        Some(x) => PyNum::from_json(x).ok_or_else(|| {
            ActionError::new(
                "TypeError",
                format!("unsupported operand type(s) for +: 'float' and '{}'", py_type(x)),
            )
        }),
    }
}

/// Python's type name for a decoded JSON value.
pub fn py_type(v: &Value) -> &'static str {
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

/// A CSS
/// selector inside a (possibly cross-origin) frame to a viewport point. The
/// element's rect is measured in an isolated world of the frame; the frame's
/// offset is its owner's content box on the main session (`(0, 0)` when
/// `frame_id` is the main frame itself).
pub async fn frame_target(page: &Page, frame_id: &Value, selector: &Value) -> Result<Target, ActionError> {
    let cdp = page.cdp();
    let sid = page.session_id();
    let (psid, exec_id) = frame_world(cdp, page.instance(), sid, frame_id, "meccha-act").await?;
    let r = send(
        cdp,
        "Runtime.callFunctionOn",
        json!({"functionDeclaration": FRAME_TARGET_PROBE, "arguments": [{"value": selector}],
               "executionContextId": exec_id, "returnByValue": true}),
        Some(&psid),
    )
    .await?;
    let v = r
        .pointer("/result/value")
        .filter(|v| truthy(v))
        .cloned()
        .unwrap_or_else(|| json!({}));
    let (sel, fid) = (py_repr(selector), py_repr(frame_id));
    match v.get("err").and_then(Value::as_str) {
        Some("no-match") => {
            return Err(ActionError::value(format!("selector {sel} matched nothing in frame {fid}")));
        }
        Some("multi-match") => {
            let n = v.get("n").map(py_str).ok_or_else(|| key_error("n"))?;
            return Err(ActionError::value(format!(
                "selector {sel} matched {n} elements in frame {fid}; narrow the selector"
            )));
        }
        Some("invisible") => {
            return Err(ActionError::value(format!("selector {sel} has no visible box in frame {fid}")));
        }
        _ => {}
    }
    let tree = send(cdp, "Page.getFrameTree", Value::Null, Some(sid)).await?;
    let root = tree.pointer("/frameTree/frame/id").ok_or_else(|| key_error("frameTree"))?;
    let (fx, fy) = if root == frame_id {
        (PyNum::Float(0.0), PyNum::Float(0.0))
    } else {
        let no_box = || {
            ActionError::value(format!(
                "frame {fid} has no box on the page (navigated away?); re-check GET /frames"
            ))
        };
        let owner = send(cdp, "DOM.getFrameOwner", json!({"frameId": frame_id}), Some(sid))
            .await
            .map_err(|_| no_box())?;
        let backend = owner.get("backendNodeId").cloned().ok_or_else(no_box)?;
        let model = send(cdp, "DOM.getBoxModel", json!({"backendNodeId": backend}), Some(sid))
            .await
            .map_err(|_| no_box())?;
        // The frame's own surface starts inside the border and padding.
        let q = quad(model.pointer("/model/content"));
        let xs: Vec<PyNum> = q.iter().step_by(2).copied().collect();
        let ys: Vec<PyNum> = q.iter().skip(1).step_by(2).copied().collect();
        match (PyNum::min_of(&xs), PyNum::min_of(&ys)) {
            (Some(x), Some(y)) => (x, y),
            _ => return Err(ActionError::value("min() arg is an empty sequence")),
        }
    };
    let (vx, vy) = (num_field(&v, "x")?, num_field(&v, "y")?);
    let (x, y) = (fx.py_add(vx), fy.py_add(vy));
    let (vw_, vh_) = (num_field(&v, "w")?, num_field(&v, "h")?);
    let bx = BoxRect {
        x: fx.py_add(vx).py_sub(vw_.half()),
        y: fy.py_add(vy).py_sub(vh_.half()),
        w: vw_,
        h: vh_,
    };
    let (vw, vh) = main_viewport(page).await?;
    Ok(Target {
        cx: PyNum::clamp_viewport(x, vw - 1),
        cy: PyNum::clamp_viewport(y, vh - 1),
        box_: Some(bx),
    })
}

/// Every frame below the page's
/// root: same-process descendants (pre-order) as `(id, false)`, then the
/// browser-wide `iframe` targets with a URL as `(id, true)`.
pub async fn descendant_frame_ids(cdp: &CdpClient, sid: &str) -> Result<Vec<(String, bool)>, ActionError> {
    let tree = send(cdp, "Page.getFrameTree", Value::Null, Some(sid)).await?;
    let tree = tree.get("frameTree").ok_or_else(|| key_error("frameTree"))?;
    fn walk(node: &Value, is_root: bool, out: &mut Vec<String>) {
        if !is_root {
            if let Some(id) = node.pointer("/frame/id").and_then(Value::as_str) {
                out.push(id.to_string());
            }
        }
        for child in node.get("childFrames").and_then(Value::as_array).into_iter().flatten() {
            walk(child, false, out);
        }
    }
    let mut same_process = Vec::new();
    walk(tree, true, &mut same_process);
    let mut oopifs = Vec::new();
    if let Ok(infos) = send(cdp, "Target.getTargets", Value::Null, Some(sid)).await {
        for t in infos.get("targetInfos").and_then(Value::as_array).into_iter().flatten() {
            let url_set = t.get("url").is_some_and(truthy);
            if t.get("type").and_then(Value::as_str) == Some("iframe") && url_set {
                if let Some(id) = t.get("targetId").and_then(Value::as_str) {
                    oopifs.push(id.to_string());
                }
            }
        }
    }
    Ok(same_process
        .into_iter()
        .map(|f| (f, false))
        .chain(oopifs.into_iter().map(|f| (f, true)))
        .collect())
}

/// The frame's own `<iframe>`
/// border box in viewport space, from CDP; `None` when it has none now.
pub async fn frame_box(cdp: &CdpClient, sid: &str, frame_id: &str) -> Option<BoxRect> {
    let owner = send(cdp, "DOM.getFrameOwner", json!({"frameId": frame_id}), Some(sid))
        .await
        .ok()?;
    let backend = owner.get("backendNodeId").cloned()?;
    let model = send(cdp, "DOM.getBoxModel", json!({"backendNodeId": backend}), Some(sid))
        .await
        .ok()?;
    let b = BoxRect::from_quad(&quad(model.pointer("/model/border")))?;
    if b.w.le(PyNum::Int(0)) || b.h.le(PyNum::Int(0)) {
        return None;
    }
    Some(b)
}

/// The innermost frame whose
/// box contains the point (edges inclusive; smallest area wins, first found
/// on ties): `(frame_id, is_oopif, box)`.
pub async fn deepest_frame_at(
    cdp: &CdpClient,
    sid: &str,
    x: PyNum,
    y: PyNum,
) -> Result<Option<(String, bool, BoxRect)>, ActionError> {
    let mut best: Option<(String, bool, PyNum, BoxRect)> = None;
    for (frame_id, is_oopif) in descendant_frame_ids(cdp, sid).await? {
        let Some(b) = frame_box(cdp, sid, &frame_id).await else {
            continue;
        };
        let inside = b.x.le(x) && x.le(b.x.py_add(b.w)) && b.y.le(y) && y.le(b.y.py_add(b.h));
        if inside {
            let area = b.w.py_mul(b.h);
            if best.as_ref().is_none_or(|(_, _, a, _)| area.lt(*a)) {
                best = Some((frame_id, is_oopif, area, b));
            }
        }
    }
    Ok(best.map(|(f, o, _, b)| (f, o, b)))
}

fn param<'a>(params: &'a Map<String, Value>, k: &str) -> Result<&'a Value, ActionError> {
    params.get(k).ok_or_else(|| key_error(k))
}

/// `click`/`input` on a
/// `frame_id` + CSS `selector` target (not a registry action; the dispatcher
/// routes there for `frame_id`+`selector`, or for a synthetic index with the
/// entry's `frame_id`/`selector`). Params are raw (not validated); errors
/// are returned unwrapped (`ValueError: selector '#q' matched nothing ...`).
///
/// A straight trusted click on the main session (no WindMouse; the cursor
/// position is not updated), then for `input`: optional select-all + Delete
/// (`commands:['selectAll']` with meta on macOS, ctrl elsewhere), then one
/// real keystroke per character (never one bulk `insertText`: React-style
/// controlled inputs need N input events, issue #64).
pub async fn frame_act(ctx: &ActionCtx, name: &str, params: &Map<String, Value>) -> Result<ActionResult, ActionError> {
    let frame_id = param(params, "frame_id")?;
    let selector = param(params, "selector")?;
    let t = frame_target(&ctx.page, frame_id, selector).await?;
    let (cdp, sid) = cdp_for(ctx).await;
    let mods = combined_mods_value(held_mods(ctx), params.get("modifiers"))?;
    crate::cursor::approach(ctx, &CdpSession::of_page(&ctx.page), t.cx.f(), t.cy.f(), std::time::Duration::ZERO).await;
    let text = |v: &Value| v.as_str().map(str::to_string);
    let to = TargetArgs { frame_id: text(frame_id), selector: text(selector), ..TargetArgs::default() };
    let (cx, cy, ear) = reach(ctx, &cdp, &sid, &to, t.cx, t.cy, 0, mods).await?;
    let (x, y) = (cx.to_json(), cy.to_json());
    send(
        &cdp,
        "Input.dispatchMouseEvent",
        json!({"type": "mouseMoved", "x": x, "y": y, "buttons": 0, "modifiers": mods}),
        Some(&sid),
    )
    .await?;
    send(
        &cdp,
        "Input.dispatchMouseEvent",
        json!({"type": "mousePressed", "x": x, "y": y, "button": "left", "buttons": 1, "clickCount": 1, "modifiers": mods}),
        Some(&sid),
    )
    .await?;
    send(
        &cdp,
        "Input.dispatchMouseEvent",
        json!({"type": "mouseReleased", "x": x, "y": y, "button": "left", "buttons": 0, "clickCount": 1, "modifiers": mods}),
        Some(&sid),
    )
    .await?;
    pressed(&ear, cx, cy).await?;
    let mut report = json!({"x": x, "y": y, "frame_id": frame_id, "selector": selector});
    if name == "input" {
        // Deliberate fix (not in the contract): hold the caret in the clicked
        // element, or a focus-stealing ad gets part of the text.
        let caret = key_session_at_caret(ctx, frame_id, selector).await;
        let (cdp, sid) = match &caret {
            Some(ks) => (ks.cdp.clone(), ks.session_id.clone()),
            None => (cdp, sid),
        };
        let hold = || async {
            if let Some(ks) = &caret {
                let _ = ks.refocus_for(2).await;
            }
        };
        if params.get("clear").is_none_or(truthy) {
            let select_all = if cfg!(target_os = "macos") {
                mod_bit("meta").unwrap_or(4)
            } else {
                mod_bit("ctrl").unwrap_or(2)
            };
            hold().await;
            raw_key(&cdp, &sid, "a", select_all, Some(&["selectAll"])).await?;
            hold().await;
            raw_key(&cdp, &sid, "delete", 0, None).await?;
        }
        let text = super::secret::text_param(params);
        let secret = super::secret::selected(&ctx.page, frame_id, selector).await;
        let hands = ctx.state.ext::<super::hands::Hands>();
        let mut typed = text.chars().count();
        for (i, ch) in text.chars().enumerate() {
            if hands.held() {
                typed = i;
                break;
            }
            hold().await;
            // One unmappable character must not abort the rest.
            let _ = raw_key(&cdp, &sid, &ch.to_string(), 0, None).await;
        }
        if secret {
            super::secret::typed(&ctx.state, &text);
        }
        if typed < text.chars().count() {
            return Ok(ActionResult::content(super::hands::typed_told(typed, text.chars().count())));
        }
        report["typed"] = Value::String(if secret { super::secret::DOTS.into() } else { text });
    }
    Ok(ActionResult::content(py_json(&report)))
}
