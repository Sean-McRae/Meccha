//! The mouse in frames of other sites.
//!
//! Such a frame lives in a process of its own, and Chrome looks up the
//! process a mouse event belongs to in the picture it drew last, not in the
//! page as it is now (viz hit testing: `RenderWidgetHostInputEventRouter::
//! FindViewAtLocation`). A frame that appeared or moved a moment ago is not in
//! that picture: the event goes to the page around it, where it does nothing,
//! and Chrome reports success. Measured without a graphics card: up to 0.6 s
//! after the frame's document was complete, and a press could go to the page
//! while its release went to the frame. The other way round too: a banner the
//! page has just laid over such a frame does not get the click, the frame
//! below it does.
//!
//! So on a page with such frames, before a button goes down, the harmless
//! mouse move is repeated until the document that is really on top has heard
//! it where it should ([`reach`]). Only then the button is pressed, once: a
//! press is never repeated. Afterwards the frame is asked whether the press
//! came ([`Ear::pressed`]). A page without such frames costs nothing here, not
//! even a question to Chrome.

use super::super::cdp::CdpClient;
use super::super::session::BrowserInstance;
use super::super::traits::{ActionCtx, ActionError};
use super::mouse::{mouse_event, TargetArgs};
use super::num::PyNum;
use super::targeting::{quad, send, BoxRect};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

/// How long a frame may take to hear the mouse. Drawing a new one took 0.6 s
/// on a slow machine; a busy one takes longer.
const PATIENCE: Duration = Duration::from_secs(5);
/// How long the frame is listened to before the move is sent again, and how
/// long it has to say that the press came (it was handled before Chrome
/// answered, so the answer is normally there at once).
const LISTEN: Duration = Duration::from_millis(100);
const LISTEN_PRESS: Duration = Duration::from_millis(500);
/// After this, a frame that keeps moving under the mouse is taken as it comes,
/// and the page itself is pressed even if it keeps its mouse moves to itself.
const ENOUGH: Duration = Duration::from_secs(1);

/// Listens in the frame's isolated world, where the page cannot see it.
const EAR: &str = "(() => { let h = globalThis.__mecchaEar; if (!h) { h = globalThis.__mecchaEar = {wake: () => {}}; \
const hear = (e) => { if (!e.isTrusted) return; if (e.type.endsWith('move')) h.at = [e.clientX, e.clientY]; else h.press++; h.wake(); }; \
for (const t of ['pointermove', 'mousemove', 'pointerdown', 'mousedown', 'pointerup', 'mouseup', 'click', 'touchstart', 'touchend']) \
addEventListener(t, hear, {capture: true, passive: true}); } h.at = null; h.press = 0; return true; })()";

/// What the ear has heard, as soon as `what` is there or `for_` is over:
/// `[[x, y] | null, presses, pointer locked]`.
fn heard(what: &str, for_: Duration) -> String {
    format!(
        "new Promise((r) => {{ const h = globalThis.__mecchaEar; \
const say = () => r([h.at, h.press, !!document.pointerLockElement]); \
h.wake = () => {{ if (h.{what}) say(); }}; h.wake(); setTimeout(say, {}); }})",
        for_.as_millis()
    )
}

/// The document that is on top at a point.
pub(super) struct Place {
    /// The session of its process: the page's own, or that of a frame of
    /// another site.
    pub(super) session: String,
    /// The innermost frame at the point.
    pub(super) frame_id: String,
    /// The point as that frame counts; `None` where the frame is turned or
    /// scaled and no simple sum gives it.
    pub(super) at: Option<(f64, f64)>,
    /// The element there, in that session; `None` where nothing is.
    pub(super) node: Option<i64>,
}

/// The content box of a frame's `<iframe>`, and whether it is drawn upright
/// and at its own size.
async fn content_box(cdp: &CdpClient, session: &str, backend: &Value) -> Option<(BoxRect, bool)> {
    let r = send(cdp, "DOM.getBoxModel", json!({"backendNodeId": backend}), Some(session)).await.ok()?;
    let inner = BoxRect::from_quad(&quad(r.pointer("/model/content")))?;
    let outer = BoxRect::from_quad(&quad(r.pointer("/model/border")))?;
    let own = |k: &str| r.pointer(k).and_then(Value::as_f64).unwrap_or(0.0);
    let plain = (outer.w.f() - own("/model/width")).abs() <= 1.0 && (outer.h.f() - own("/model/height")).abs() <= 1.0;
    Some((inner, plain))
}

/// The document a click at the point belongs to by the page as it is now;
/// `None` when that cannot be told.
pub(super) async fn on_top(inst: &BrowserInstance, cdp: &CdpClient, sid: &str, x: f64, y: f64) -> Option<Place> {
    let (mut session, mut x, mut y, mut plain) = (sid.to_string(), x, y, true);
    let mut place = Place { session: session.clone(), frame_id: inst.registry().by_session(sid)?.target_id, at: Some((x, y)), node: None };
    // A frame of another site can hold one of a third site.
    for _ in 0..8 {
        // The point is asked for in the document, not in the window.
        let m = send(cdp, "Page.getLayoutMetrics", Value::Null, Some(&session)).await.ok()?;
        let scrolled = |k: &str| m.pointer(k).and_then(Value::as_f64).unwrap_or(0.0);
        let p = json!({
            "x": (x + scrolled("/cssLayoutViewport/pageX")).floor() as i64,
            "y": (y + scrolled("/cssLayoutViewport/pageY")).floor() as i64,
        });
        let Ok(node) = send(cdp, "DOM.getNodeForLocation", p, Some(&session)).await else {
            place.node = None;
            break;
        };
        let backend = node.get("backendNodeId")?.clone();
        place.node = backend.as_i64();
        let d = send(cdp, "DOM.describeNode", json!({"backendNodeId": backend}), Some(&session)).await.ok()?;
        // Only the element that holds a frame carries a frame id.
        let inside = d.pointer("/node/frameId").and_then(Value::as_str);
        let next = inside.and_then(|f| Some((f.to_string(), inst.session_for_target(f).filter(|s| *s != session)?)));
        if let Some((frame_id, s)) = next {
            let (b, p) = content_box(cdp, &session, &backend).await?;
            (x, y, plain) = (x - b.x.f(), y - b.y.f(), plain && p);
            session = s;
            place = Place { session: session.clone(), frame_id, at: plain.then_some((x, y)), node: None };
            continue;
        }
        // The innermost frame may be one of the same process.
        if let Some(f) = node.get("frameId").and_then(Value::as_str).filter(|f| *f != place.frame_id) {
            let owner = send(cdp, "DOM.getFrameOwner", json!({"frameId": f}), Some(&session)).await.ok();
            let frame = match owner.as_ref().and_then(|o| o.get("backendNodeId")) {
                Some(b) => content_box(cdp, &session, b).await,
                None => None,
            };
            place.at = frame.filter(|(_, p)| plain && *p).map(|(b, _)| (x - b.x.f(), y - b.y.f()));
            place.frame_id = f.to_string();
        }
        break;
    }
    Some(place)
}

/// Listens in one document for the mouse.
pub struct Ear {
    cdp: CdpClient,
    session: String,
    world: i64,
    /// Whose frame it is, for a message.
    whose: String,
}

enum Move {
    Unheard,
    Elsewhere,
    Here,
}

impl Ear {
    async fn open(ctx: &ActionCtx, cdp: &CdpClient, place: &Place) -> Option<Ear> {
        let w = json!({"frameId": place.frame_id, "worldName": "meccha-ear"});
        let w = send(cdp, "Page.createIsolatedWorld", w, Some(&place.session)).await.ok()?;
        let ear = Ear {
            cdp: cdp.clone(),
            session: place.session.clone(),
            world: w.get("executionContextId").and_then(Value::as_i64)?,
            whose: whose(ctx, &place.session),
        };
        (ear.ask(EAR.into(), PATIENCE).await?.ok()? == Value::Bool(true)).then_some(ear)
    }

    /// `None`: no answer in time. An error: the document is gone.
    async fn ask(&self, code: String, patience: Duration) -> Option<Result<Value, ActionError>> {
        let p = json!({"expression": code, "contextId": self.world, "awaitPromise": true, "returnByValue": true});
        let r = tokio::time::timeout(patience, send(&self.cdp, "Runtime.evaluate", p, Some(&self.session))).await.ok()?;
        Some(r.map(|v| v.pointer("/result/value").cloned().unwrap_or(Value::Null)))
    }

    async fn moved(&self, want: Option<(f64, f64)>) -> Move {
        let Some(Ok(v)) = self.ask(heard("at", LISTEN), PATIENCE).await else {
            return Move::Unheard;
        };
        let at = |i: usize| v.pointer(&format!("/0/{i}")).and_then(Value::as_f64);
        match (at(0), at(1), want) {
            (Some(x), Some(y), Some((wx, wy))) if v[2] != true && ((x - wx).abs() > 1.5 || (y - wy).abs() > 1.5) => Move::Elsewhere,
            (Some(_), Some(_), _) => Move::Here,
            _ => Move::Unheard,
        }
    }

    /// An error when the frame says that no press or tap came. A frame that
    /// is gone or busy since then has plainly got it.
    pub async fn pressed(&self, x: PyNum, y: PyNum) -> Result<(), ActionError> {
        match self.ask(heard("press", LISTEN_PRESS), LISTEN_PRESS * 4).await {
            Some(Ok(v)) if v[1] == 0 => Err(ActionError::value(format!(
                "pressed at ({x},{y}), but the frame there ({}) shows no sign of it. Look at the page before trying again: \
it may have been received all the same.",
                self.whose
            ))),
            _ => Ok(()),
        }
    }
}

/// [`Ear::pressed`] where there is a frame to ask.
pub async fn pressed(ear: &Option<Ear>, x: PyNum, y: PyNum) -> Result<(), ActionError> {
    match ear {
        Some(e) => e.pressed(x, y).await,
        None => Ok(()),
    }
}

fn whose(ctx: &ActionCtx, session: &str) -> String {
    let t = ctx.instance.targets().into_iter().find(|t| t.session_id.as_deref() == Some(session));
    t.map(|t| t.url.split(['?', '#']).next().unwrap_or_default().chars().take(120).collect()).unwrap_or_else(|| "of another site".into())
}

/// Whether the target is an element inside a frame of another site.
fn in_other_site(ctx: &ActionCtx, sid: &str, t: &TargetArgs) -> bool {
    let frame = t.frame_id.clone().or_else(|| {
        let i = u64::try_from(t.index?).ok()?;
        if ctx.index.is_synthetic(i) {
            return ctx.index.synthetic(i).map(|e| e.frame_id);
        }
        ctx.index.engine_node(i).ok()?.target_id
    });
    frame.and_then(|f| ctx.instance.session_for_target(&f)).is_some_and(|s| s != sid)
}

/// Make sure that what is pressed next at the point arrives: on a page with
/// frames of other sites the mouse is moved there until the document on top
/// has heard it. An element inside such a frame is measured again each time,
/// so a frame that moves is followed. Gives the point to press, and the ear of
/// the frame to ask afterwards; an error, with nothing pressed, when the frame
/// stays deaf or the element cannot be reached with a mouse.
#[allow(clippy::too_many_arguments)] // `move_to`'s own, and the target
pub async fn reach(
    ctx: &ActionCtx,
    cdp: &CdpClient,
    sid: &str,
    t: &TargetArgs,
    x: PyNum,
    y: PyNum,
    buttons: i64,
    modifiers: i64,
) -> Result<(PyNum, PyNum, Option<Ear>), ActionError> {
    // The page's own ones: another tab's do not matter.
    let of_page = |p: &Option<String>| p.as_deref().is_none_or(|p| p == sid);
    if !ctx.instance.targets().iter().any(|t| t.kind == "iframe" && of_page(&t.parent_session_id)) {
        return Ok((x, y, None));
    }
    let element = in_other_site(ctx, sid, t);
    let (mut x, mut y) = (x, y);
    let start = Instant::now();
    loop {
        if element {
            let now = t.resolve(ctx).await?;
            (x, y) = (now.cx, now.cy);
        }
        let Some(place) = on_top(&ctx.instance, cdp, sid, x.f(), y.f()).await else {
            return Ok((x, y, None));
        };
        let page = place.session == sid;
        let deaf = if page && element {
            "the element is covered by something on the page around its frame, or out of view".to_string()
        } else {
            if let Some(ear) = Ear::open(ctx, cdp, &place).await {
                let p = json!({"type": "mouseMoved", "x": x.to_json(), "y": y.to_json(), "buttons": buttons, "modifiers": modifiers});
                mouse_event(cdp, sid, p).await?;
                let heard = ear.moved(place.at).await;
                if matches!(heard, Move::Here) || matches!(heard, Move::Elsewhere) && start.elapsed() > ENOUGH {
                    return Ok((x, y, (!page).then_some(ear)));
                }
            }
            if page && start.elapsed() > ENOUGH {
                return Ok((x, y, None));
            }
            format!("the frame there ({}) does not react to the mouse; it may still be loading", whose(ctx, &place.session))
        };
        if start.elapsed() > PATIENCE {
            return Err(ActionError::value(format!("nothing was pressed at ({x},{y}): {deaf}. Look at the page, then try again.")));
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}
