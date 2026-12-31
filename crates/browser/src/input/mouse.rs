//! Raw mouse: `move_to`, button and modifier
//! bookkeeping (`combined_mods`), and the mouse actions: move, click,
//! down/up, drag, native HTML5 drag, hold, wheel with frame chaining.
//!
//! Every action foregrounds the page first ([`cdp_for`]) and dispatches
//! trusted `Input.dispatchMouseEvent`s on the focused page's session at
//! viewport coordinates from [`resolve_target_ctx`].

use super::super::pyfmt::{py_json, py_repr_str, py_round, truthy};
use super::super::traits::{ActionCtx, ActionError, ActionResult};
use super::heard::{after, listen, listening, on_page, Heard};
use super::frames::{deepest_frame_at, frame_world, py_type};
use super::num::PyNum;
use super::reach::{pressed, reach};
use super::state::{held_mods, mouse_pos, set_mouse_pos};
use super::stealth_timer::report_stealth_delay;
use super::targeting::{cdp_for, resolve_target_ctx, send};
use super::windmouse::{tick_delay, wind_mouse_path};
use super::keys::MAX_HOLD_SECONDS;
use serde_json::{json, Value};
use std::time::{Duration, Instant};

pub const MOD_BITS: &[(&str, i64)] = &[("alt", 1), ("ctrl", 2), ("meta", 4), ("shift", 8)];
pub const BUTTON_BITS: &[(&str, i64)] = &[("left", 1), ("right", 2), ("middle", 4)];

/// `MOD_BITS.get(name)`.
pub fn mod_bit(name: &str) -> Option<i64> {
    MOD_BITS.iter().find(|(n, _)| *n == name).map(|(_, b)| *b)
}

/// `BUTTON_BITS[button]`: a `KeyError` for anything else (`'Left'` too).
pub fn button_bit(button: &str) -> Result<i64, ActionError> {
    BUTTON_BITS
        .iter()
        .find(|(n, _)| *n == button)
        .map(|(_, b)| *b)
        .ok_or_else(|| ActionError::new("KeyError", py_repr_str(button)))
}

/// `sorted(m for m, b in MOD_BITS.items() if bits & b)`.
pub fn mod_names(bits: i64) -> Vec<&'static str> {
    let mut v: Vec<&'static str> = MOD_BITS
        .iter()
        .filter(|(_, b)| bits & b != 0)
        .map(|(n, _)| *n)
        .collect();
    v.sort_unstable();
    v
}

/// `sum(MOD_BITS[m.lower()] for m in (modifiers or []))`: a SUM, so a
/// repeated name adds its bit twice (the contract's own behaviour; `held | extra`
/// then folds it). Iterates like Python: a list's items, a string's
/// characters, a dict's keys.
pub fn modifiers_sum(modifiers: Option<&Value>) -> Result<i64, ActionError> {
    let Some(m) = modifiers.filter(|v| truthy(v)) else {
        return Ok(0);
    };
    let items: Vec<Value> = match m {
        Value::Array(a) => a.clone(),
        Value::String(s) => s.chars().map(|c| Value::String(c.to_string())).collect(),
        Value::Object(o) => o.keys().map(|k| Value::String(k.clone())).collect(),
        other => {
            return Err(ActionError::new(
                "TypeError",
                format!("'{}' object is not iterable", py_type(other)),
            ))
        }
    };
    let mut sum = 0i64;
    for it in &items {
        let Value::String(s) = it else {
            return Err(ActionError::new(
                "AttributeError",
                format!("'{}' object has no attribute 'lower'", py_type(it)),
            ));
        };
        let k = s.to_lowercase();
        sum += mod_bit(&k).ok_or_else(|| ActionError::new("KeyError", py_repr_str(&k)))?;
    }
    Ok(sum)
}

/// The held `key_down`
/// bits OR'd with this call's one-shot `modifiers`. Neither present is 0.
pub fn combined_mods_value(held: i64, modifiers: Option<&Value>) -> Result<i64, ActionError> {
    Ok(held | modifiers_sum(modifiers)?)
}

/// [`combined_mods_value`] for an action context.
pub fn combined_mods(ctx: &ActionCtx, modifiers: Option<&Value>) -> Result<i64, ActionError> {
    combined_mods_value(held_mods(ctx), modifiers)
}

pub(super) async fn mouse_event(cdp: &super::super::cdp::CdpClient, sid: &str, params: Value) -> Result<(), ActionError> {
    send(cdp, "Input.dispatchMouseEvent", params, Some(sid)).await.map(|_| ())
}

async fn sleep_s(s: f64) {
    if s > 0.0 && s.is_finite() {
        tokio::time::sleep(Duration::from_secs_f64(s)).await;
    }
}

/// modifiers)`: a WindMouse curve from the last known cursor position (each
/// tick's 2-6 ms sleep reported as stealth delay), or one instant jump when
/// `straight`, when there is no known position yet, or when the curve
/// yields nothing (within 1 px). Always dispatches at least one
/// `mouseMoved`; records the new position.
#[allow(clippy::too_many_arguments)] // The contract's `_move_to` signature, one to one
pub async fn move_to(
    ctx: &ActionCtx,
    cdp: &super::super::cdp::CdpClient,
    sid: &str,
    ex: PyNum,
    ey: PyNum,
    buttons: i64,
    straight: bool,
    modifiers: i64,
) -> Result<(), ActionError> {
    let last = mouse_pos(ctx);
    let mut dispatched = false;
    if let (false, Some((sx, sy))) = (straight, last) {
        for (px, py) in wind_mouse_path(sx.f(), sy.f(), ex.f(), ey.f()) {
            mouse_event(
                cdp,
                sid,
                json!({"type": "mouseMoved", "x": px, "y": py, "buttons": buttons, "modifiers": modifiers}),
            )
            .await?;
            let delay = tick_delay();
            sleep_s(delay).await;
            report_stealth_delay(delay);
            dispatched = true;
        }
    }
    if !dispatched {
        mouse_event(
            cdp,
            sid,
            json!({"type": "mouseMoved", "x": ex.to_json(), "y": ey.to_json(), "buttons": buttons, "modifiers": modifiers}),
        )
        .await?;
    }
    set_mouse_pos(ctx, ex, ey);
    Ok(())
}

/// A target given as `index` | `x,y` | `frame_id`+`selector`.
#[derive(Debug, Clone, Default)]
pub struct TargetArgs {
    pub x: Option<PyNum>,
    pub y: Option<PyNum>,
    pub index: Option<i64>,
    pub frame_id: Option<String>,
    pub selector: Option<String>,
}

impl TargetArgs {
    pub(super) async fn resolve(&self, ctx: &ActionCtx) -> Result<super::targeting::Target, ActionError> {
        resolve_target_ctx(
            ctx,
            self.index,
            self.x,
            self.y,
            self.frame_id.as_deref(),
            self.selector.as_deref(),
        )
        .await
    }
}

/// `mouseMoved to ({cx},{cy})`.
pub async fn mouse_move(ctx: &ActionCtx, t: &TargetArgs, straight: bool) -> Result<ActionResult, ActionError> {
    let (cdp, sid) = cdp_for(ctx).await;
    let tgt = t.resolve(ctx).await?;
    let (cx, cy) = (tgt.cx, tgt.cy);
    move_to(ctx, &cdp, &sid, cx, cy, 0, straight, 0).await?;
    let (cx, cy, _) = reach(ctx, &cdp, &sid, t, cx, cy, 0, 0).await?;
    Ok(ActionResult::content(format!("mouseMoved to ({cx},{cy})")))
}

/// Approach, then `max(1, clicks)` press/release
/// pairs with rising `clickCount`.
pub async fn mouse_click(
    ctx: &ActionCtx,
    t: &TargetArgs,
    button: &str,
    clicks: i64,
    straight: bool,
    modifiers: Option<&Value>,
) -> Result<ActionResult, ActionError> {
    let (cdp, sid) = cdp_for(ctx).await;
    let tgt = t.resolve(ctx).await?;
    let (cx, cy) = (tgt.cx, tgt.cy);
    let bit = button_bit(button)?;
    let mods = combined_mods(ctx, modifiers)?;
    on_page(&cdp, &sid, cx.f(), cy.f()).await.map_err(ActionError::value)?;
    let heard = listen(ctx, &cdp, &sid, t, cx.f(), cy.f(), false).await;
    move_to(ctx, &cdp, &sid, cx, cy, 0, straight, mods).await?;
    let (cx, cy, ear) = reach(ctx, &cdp, &sid, t, cx, cy, 0, mods).await?;
    let (x, y) = (cx.to_json(), cy.to_json());
    for n in 1..=clicks.max(1) {
        mouse_event(
            &cdp,
            &sid,
            json!({"type": "mousePressed", "x": x, "y": y, "button": button, "buttons": bit, "clickCount": n, "modifiers": mods}),
        )
        .await?;
        super::focus::drawn(&cdp, &sid, None).await;
        mouse_event(
            &cdp,
            &sid,
            json!({"type": "mouseReleased", "x": x, "y": y, "button": button, "buttons": 0, "clickCount": n, "modifiers": mods}),
        )
        .await?;
    }
    let after = after(heard).await.map_err(ActionError::value)?;
    pressed(&ear, cx, cy).await?;
    Ok(ActionResult::content(format!("mouse {button} click x{clicks} at ({cx},{cy}){after}")))
}

/// Whether the button that is down now was taken by what was meant. If not,
/// it is let go again, of which the page hears as little.
async fn came(cdp: &super::super::cdp::CdpClient, sid: &str, heard: &Option<Heard>, button: &str, x: PyNum, y: PyNum) -> Result<(), ActionError> {
    let Some(h) = heard else { return Ok(()) };
    let Err(why) = h.arrived().await else { return Ok(()) };
    let up = json!({"type": "mouseReleased", "x": x.to_json(), "y": y.to_json(), "button": button, "buttons": 0, "clickCount": 1});
    mouse_event(cdp, sid, up).await?;
    Err(ActionError::value(why))
}

/// Approach, press, leave held.
pub async fn mouse_down(
    ctx: &ActionCtx,
    t: &TargetArgs,
    button: &str,
    straight: bool,
    modifiers: Option<&Value>,
) -> Result<ActionResult, ActionError> {
    let (cdp, sid) = cdp_for(ctx).await;
    let tgt = t.resolve(ctx).await?;
    let (cx, cy) = (tgt.cx, tgt.cy);
    let bit = button_bit(button)?;
    let mods = combined_mods(ctx, modifiers)?;
    on_page(&cdp, &sid, cx.f(), cy.f()).await.map_err(ActionError::value)?;
    let heard = listen(ctx, &cdp, &sid, t, cx.f(), cy.f(), true).await;
    move_to(ctx, &cdp, &sid, cx, cy, 0, straight, mods).await?;
    let (cx, cy, ear) = reach(ctx, &cdp, &sid, t, cx, cy, 0, mods).await?;
    mouse_event(
        &cdp,
        &sid,
        json!({"type": "mousePressed", "x": cx.to_json(), "y": cy.to_json(), "button": button, "buttons": bit, "clickCount": 1, "modifiers": mods}),
    )
    .await?;
    came(&cdp, &sid, &heard, button, cx, cy).await?;
    pressed(&ear, cx, cy).await?;
    // Whether it was a whole click is seen when it is let go.
    listening(&ctx.state, heard);
    Ok(ActionResult::content(format!("mouse {button} down at ({cx},{cy})")))
}

/// Approach with the button still held, release.
pub async fn mouse_up(
    ctx: &ActionCtx,
    t: &TargetArgs,
    button: &str,
    straight: bool,
    modifiers: Option<&Value>,
) -> Result<ActionResult, ActionError> {
    let (cdp, sid) = cdp_for(ctx).await;
    let tgt = t.resolve(ctx).await?;
    let (cx, cy) = (tgt.cx, tgt.cy);
    let bit = button_bit(button)?;
    let mods = combined_mods(ctx, modifiers)?;
    move_to(ctx, &cdp, &sid, cx, cy, bit, straight, mods).await?;
    let (cx, cy, _) = reach(ctx, &cdp, &sid, t, cx, cy, bit, mods).await?;
    mouse_event(
        &cdp,
        &sid,
        json!({"type": "mouseReleased", "x": cx.to_json(), "y": cy.to_json(), "button": button, "buttons": 0, "clickCount": 1, "modifiers": mods}),
    )
    .await?;
    let after = after(listening(&ctx.state, None)).await.map_err(ActionError::value)?;
    Ok(ActionResult::content(format!("mouse {button} up at ({cx},{cy}){after}")))
}

/// `a + (b - a) * i / steps` with Python's typing (and ZeroDivisionError).
fn lerp(a: PyNum, b: PyNum, i: i64, steps: i64) -> Result<PyNum, ActionError> {
    b.py_sub(a).py_mul(PyNum::Int(i)).py_div(PyNum::Int(steps)).map(|d| a.py_add(d))
}

/// Approach the start, press, then a WindMouse curve
/// to the end (each tick reported as stealth delay; at least one held move)
/// or, with `straight`, `max(2, steps)` straight-line moves dividing by
/// `steps` itself (the contract's own arithmetic: `steps=1` overshoots, `steps=0`
/// raises after the press), then release. Only the curved path records the
/// end as the new cursor position.
pub async fn mouse_drag(
    ctx: &ActionCtx,
    from: &TargetArgs,
    to: &TargetArgs,
    steps: i64,
    straight: bool,
    modifiers: Option<&Value>,
) -> Result<ActionResult, ActionError> {
    let (cdp, sid) = cdp_for(ctx).await;
    let start = from.resolve(ctx).await?;
    let end = to.resolve(ctx).await?;
    let (sx, sy) = (start.cx, start.cy);
    let mods = combined_mods(ctx, modifiers)?;
    let heard = listen(ctx, &cdp, &sid, from, sx.f(), sy.f(), true).await;
    // The end first: with the button down it is too late to wait for it.
    let (ex, ey, _) = reach(ctx, &cdp, &sid, to, end.cx, end.cy, 0, mods).await?;
    move_to(ctx, &cdp, &sid, sx, sy, 0, straight, mods).await?;
    let (sx, sy, ear) = reach(ctx, &cdp, &sid, from, sx, sy, 0, mods).await?;
    let _along = cdp.gates().takes_along((ex.f() - sx.f()).hypot(ey.f() - sy.f()));
    let mut hold = Hold::arm(&cdp, &sid, mods).await?;
    let body = async {
        mouse_event(
            &cdp,
            &sid,
            json!({"type": "mousePressed", "x": sx.to_json(), "y": sy.to_json(), "button": "left", "buttons": 1, "clickCount": 1, "modifiers": mods}),
        )
        .await?;
        came(&cdp, &sid, &heard, "left", sx, sy).await?;
        if straight {
            for i in 1..=steps.max(2) {
                hold.to(lerp(sx, ex, i, steps)?.to_json(), lerp(sy, ey, i, steps)?.to_json()).await?;
            }
        } else {
            let mut dispatched = false;
            for (px, py) in wind_mouse_path(sx.f(), sy.f(), ex.f(), ey.f()) {
                hold.to(json!(px), json!(py)).await?;
                let delay = tick_delay();
                sleep_s(delay).await;
                report_stealth_delay(delay);
                dispatched = true;
            }
            if !dispatched {
                hold.to(ex.to_json(), ey.to_json()).await?;
            }
            set_mouse_pos(ctx, ex, ey);
        }
        hold.release(ex.to_json(), ey.to_json()).await
    }
    .await;
    hold.disarm().await?;
    body?;
    pressed(&ear, sx, sy).await?;
    let took = if hold.data.is_some() { "; the page took it as its own drag and drop" } else { "" };
    Ok(ActionResult::content(format!("dragged ({sx},{sy})->({ex},{ey}){took}")))
}

/// A button held down while the pointer moves. What the page lets be dragged
/// (a `draggable` card, a link, a picture) the browser drags itself: it sends
/// no more mouse events then, and with a window the system would take the
/// drag over. So the drag is caught where it starts and carried to its end.
struct Hold<'a> {
    cdp: &'a super::super::cdp::CdpClient,
    sid: &'a str,
    mods: i64,
    events: super::super::cdp::EventStream,
    /// What the page put into its drag, once it has started one.
    data: Option<Value>,
}

impl<'a> Hold<'a> {
    async fn arm(cdp: &'a super::super::cdp::CdpClient, sid: &'a str, mods: i64) -> Result<Hold<'a>, ActionError> {
        let events = cdp.subscribe(super::super::cdp::EventFilter::method("Input.dragIntercepted").session(sid.to_string()));
        send(cdp, "Input.setInterceptDrags", json!({"enabled": true}), Some(sid)).await?;
        Ok(Hold { cdp, sid, mods, events, data: None })
    }

    async fn disarm(&self) -> Result<(), ActionError> {
        send(self.cdp, "Input.setInterceptDrags", json!({"enabled": false}), Some(self.sid)).await.map(|_| ())
    }

    async fn drag(&self, kind: &str, x: &Value, y: &Value) -> Result<(), ActionError> {
        let event = json!({"type": kind, "x": x, "y": y, "data": self.data, "modifiers": self.mods});
        send(self.cdp, "Input.dispatchDragEvent", event, Some(self.sid)).await.map(|_| ())
    }

    async fn to(&mut self, x: Value, y: Value) -> Result<(), ActionError> {
        if self.data.is_some() {
            return self.drag("dragOver", &x, &y).await;
        }
        mouse_event(self.cdp, self.sid, json!({"type": "mouseMoved", "x": x, "y": y, "button": "left", "buttons": 1, "modifiers": self.mods})).await?;
        self.data = self.events.try_recv().and_then(|e| e.params.get("data").cloned());
        if self.data.is_some() {
            self.drag("dragEnter", &x, &y).await?;
        }
        Ok(())
    }

    async fn release(&mut self, x: Value, y: Value) -> Result<(), ActionError> {
        if self.data.is_none() {
            // One that started with the last move.
            self.data = self.events.wait_for(Duration::from_millis(30), |_| true).await.ok().flatten().and_then(|e| e.params.get("data").cloned());
            if self.data.is_some() {
                self.drag("dragEnter", &x, &y).await?;
            }
        }
        if self.data.is_some() {
            self.drag("dragOver", &x, &y).await?;
            self.drag("drop", &x, &y).await?;
        }
        mouse_event(self.cdp, self.sid, json!({"type": "mouseReleased", "x": x, "y": y, "button": "left", "buttons": 0, "clickCount": 1, "modifiers": self.mods})).await
    }
}

/// What the page put into its drag (`dataTransfer.setData` and the rest),
/// as Chromium hands it over when the drag starts; `None` when no drag
/// started, because nothing under the press is draggable.
async fn intercepted(events: &mut super::super::cdp::EventStream) -> Option<Value> {
    let ev = events.wait_for(Duration::from_millis(400), |_| true).await.ok()??;
    ev.params.get("data").cloned()
}

/// `drag_native`'s synthesized DataTransfer, for an element that
/// starts no drag of its own.
fn drag_data() -> Value {
    json!({"items": [{"mimeType": "text/plain", "data": "meccha-drag"}], "dragOperationsMask": 1})
}

/// A REAL HTML5 drag through Chromium's drag machinery
/// (`Input.setInterceptDrags` + `Input.dispatchDragEvent`). A press plus
/// three small held moves (carrying `button: 'left'`, 30 ms apart) cross the
/// drag-start threshold and fire the genuine `dragstart`; then dragEnter,
/// `max(2, steps)` dragOvers and a drop with the data the page's own
/// `dragstart` set (not a fixed `text/plain` item, which a page that
/// reads its data cannot use), and the release. Interception is always disabled again, on failure too.
pub async fn drag_native(ctx: &ActionCtx, from: &TargetArgs, to: &TargetArgs, steps: i64) -> Result<ActionResult, ActionError> {
    let (cdp, sid) = cdp_for(ctx).await;
    let start = from.resolve(ctx).await?;
    let end = to.resolve(ctx).await?;
    let heard = listen(ctx, &cdp, &sid, from, start.cx.f(), start.cy.f(), true).await;
    let (ex, ey, _) = reach(ctx, &cdp, &sid, to, end.cx, end.cy, 0, 0).await?;
    let (sx, sy, ear) = reach(ctx, &cdp, &sid, from, start.cx, start.cy, 0, 0).await?;
    let steps = steps.max(2);
    let _along = cdp.gates().takes_along((ex.f() - sx.f()).hypot(ey.f() - sy.f()));
    let mut drags = cdp.subscribe(super::super::cdp::EventFilter::method("Input.dragIntercepted").session(sid.clone()));
    let mut own = false;
    send(&cdp, "Input.setInterceptDrags", json!({"enabled": true}), Some(&sid)).await?;
    let body = async {
        mouse_event(
            &cdp,
            &sid,
            json!({"type": "mouseMoved", "x": sx.to_json(), "y": sy.to_json(), "buttons": 0, "modifiers": 0}),
        )
        .await?;
        mouse_event(
            &cdp,
            &sid,
            json!({"type": "mousePressed", "x": sx.to_json(), "y": sy.to_json(), "button": "left", "buttons": 1, "clickCount": 1, "modifiers": 0}),
        )
        .await?;
        came(&cdp, &sid, &heard, "left", sx, sy).await?;
        let dirx = if ex.f() >= sx.f() { 1 } else { -1 };
        let diry = if ey.f() >= sy.f() { 1 } else { -1 };
        let (mx, my) = (sx.py_add(PyNum::Int(dirx * 15)), sy.py_add(PyNum::Int(diry * 15)));
        for i in 1..=3 {
            let px = lerp(sx, mx, i, 3)?;
            let py = lerp(sy, my, i, 3)?;
            mouse_event(
                &cdp,
                &sid,
                json!({"type": "mouseMoved", "x": px.to_json(), "y": py.to_json(), "button": "left", "buttons": 1, "modifiers": 0}),
            )
            .await?;
            sleep_s(0.03).await;
        }
        let data = match intercepted(&mut drags).await {
            Some(d) => {
                own = true;
                d
            }
            None => drag_data(),
        };
        send(
            &cdp,
            "Input.dispatchDragEvent",
            json!({"type": "dragEnter", "x": mx.to_json(), "y": my.to_json(), "data": data, "modifiers": 0}),
            Some(&sid),
        )
        .await?;
        for i in 1..=steps {
            let px = lerp(sx, ex, i, steps)?;
            let py = lerp(sy, ey, i, steps)?;
            // What follows the mouse is moved by the mouse.
            if !own {
                let held = json!({"type": "mouseMoved", "x": px.to_json(), "y": py.to_json(), "button": "left", "buttons": 1, "modifiers": 0});
                mouse_event(&cdp, &sid, held).await?;
            }
            send(
                &cdp,
                "Input.dispatchDragEvent",
                json!({"type": "dragOver", "x": px.to_json(), "y": py.to_json(), "data": data, "modifiers": 0}),
                Some(&sid),
            )
            .await?;
        }
        send(
            &cdp,
            "Input.dispatchDragEvent",
            json!({"type": "drop", "x": ex.to_json(), "y": ey.to_json(), "data": data, "modifiers": 0}),
            Some(&sid),
        )
        .await?;
        mouse_event(
            &cdp,
            &sid,
            json!({"type": "mouseReleased", "x": ex.to_json(), "y": ey.to_json(), "button": "left", "buttons": 0, "clickCount": 1, "modifiers": 0}),
        )
        .await
    }
    .await;
    // `finally:` an error here replaces the body's, as in Python.
    send(&cdp, "Input.setInterceptDrags", json!({"enabled": false}), Some(&sid)).await?;
    body?;
    pressed(&ear, sx, sy).await?;
    set_mouse_pos(ctx, ex, ey);
    Ok(ActionResult::content(py_json(&json!({
        "from": [sx.to_json(), sy.to_json()],
        "to": [ex.to_json(), ey.to_json()],
        "steps": steps,
        "page_started_drag": own,
    }))))
}

/// Approach on the same curve, press, hold dead still
/// for `min(max(seconds, 0), 30)` seconds, release. Reports and
/// stealth-accounts the MEASURED hold.
pub async fn mouse_hold(
    ctx: &ActionCtx,
    seconds: PyNum,
    t: &TargetArgs,
    button: &str,
    straight: bool,
    modifiers: Option<&Value>,
) -> Result<ActionResult, ActionError> {
    let (cdp, sid) = cdp_for(ctx).await;
    let tgt = t.resolve(ctx).await?;
    let (cx, cy) = (tgt.cx, tgt.cy);
    let bit = button_bit(button)?;
    let mods = combined_mods(ctx, modifiers)?;
    on_page(&cdp, &sid, cx.f(), cy.f()).await.map_err(ActionError::value)?;
    let heard = listen(ctx, &cdp, &sid, t, cx.f(), cy.f(), false).await;
    move_to(ctx, &cdp, &sid, cx, cy, 0, straight, mods).await?;
    let (cx, cy, ear) = reach(ctx, &cdp, &sid, t, cx, cy, 0, mods).await?;
    mouse_event(
        &cdp,
        &sid,
        json!({"type": "mousePressed", "x": cx.to_json(), "y": cy.to_json(), "button": button, "buttons": bit, "clickCount": 1, "modifiers": mods}),
    )
    .await?;
    let secs = PyNum::py_min(PyNum::py_max(seconds, PyNum::Int(0)), PyNum::Int(MAX_HOLD_SECONDS));
    let start = Instant::now();
    sleep_s(secs.f()).await;
    let held = start.elapsed().as_secs_f64();
    report_stealth_delay(held);
    mouse_event(
        &cdp,
        &sid,
        json!({"type": "mouseReleased", "x": cx.to_json(), "y": cy.to_json(), "button": button, "buttons": 0, "clickCount": 1, "modifiers": mods}),
    )
    .await?;
    // What is held may well be drawn anew meanwhile.
    if let Some(h) = &heard {
        h.arrived().await.map_err(ActionError::value)?;
    }
    pressed(&ear, cx, cy).await?;
    Ok(ActionResult::content(py_json(&json!({
        "held": py_round(held, 3),
        "x": cx.to_json(),
        "y": cy.to_json(),
        "button": button,
    }))))
}

/// A wheel event at (x,y) that scroll-chains into the
/// innermost frame under the point first, like a real hovering mouse. A
/// site-isolated frame (OOPIF) gets the event on its own session in its own
/// coordinate space; a same-process frame shares the main viewport and needs
/// no translation (its id is still reported).
pub async fn mouse_wheel(ctx: &ActionCtx, x: PyNum, y: PyNum, dx: PyNum, dy: PyNum) -> Result<ActionResult, ActionError> {
    let (cdp, sid) = cdp_for(ctx).await;
    let (mut target_sid, mut tx, mut ty, mut frame_id) = (sid.clone(), x, y, None::<String>);
    let found = deepest_frame_at(&cdp, &sid, x, y).await.ok().flatten();
    if let Some((cand, is_oopif, bx)) = found {
        if is_oopif {
            match frame_world(&cdp, &ctx.instance, &sid, &Value::String(cand.clone()), "meccha-wheel").await {
                Ok((psid, _)) => {
                    if psid != sid {
                        target_sid = psid;
                        tx = x.py_sub(bx.x);
                        ty = y.py_sub(bx.y);
                        frame_id = Some(cand);
                    }
                }
                Err(_) => {
                    target_sid = sid.clone();
                    tx = x;
                    ty = y;
                    frame_id = None;
                }
            }
        } else {
            frame_id = Some(cand);
        }
    }
    mouse_event(
        &cdp,
        &target_sid,
        json!({"type": "mouseWheel", "x": tx.to_json(), "y": ty.to_json(), "deltaX": dx.to_json(), "deltaY": dy.to_json()}),
    )
    .await?;
    let mut report = json!({"x": x.to_json(), "y": y.to_json(), "dx": dx.to_json(), "dy": dy.to_json()});
    if let Some(f) = frame_id {
        report["frame_id"] = Value::String(f);
    }
    Ok(ActionResult::content(py_json(&report)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modifier_sums_like_python() {
        assert_eq!(modifiers_sum(None).unwrap(), 0);
        assert_eq!(modifiers_sum(Some(&json!(null))).unwrap(), 0);
        assert_eq!(modifiers_sum(Some(&json!([]))).unwrap(), 0);
        assert_eq!(modifiers_sum(Some(&json!(["Shift", "ctrl"]))).unwrap(), 10);
        // A sum, not an OR: the contract's quirk survives.
        assert_eq!(modifiers_sum(Some(&json!(["shift", "shift"]))).unwrap(), 16);
        assert_eq!(combined_mods_value(8, Some(&json!(["shift"]))).unwrap(), 8);
        assert_eq!(combined_mods_value(1, Some(&json!(["ctrl"]))).unwrap(), 3);
        assert_eq!(modifiers_sum(Some(&json!(["Hyper"]))).unwrap_err().to_string(), "KeyError: 'hyper'");
        assert_eq!(
            modifiers_sum(Some(&json!([1]))).unwrap_err().to_string(),
            "AttributeError: 'int' object has no attribute 'lower'"
        );
        assert_eq!(button_bit("Left").unwrap_err().to_string(), "KeyError: 'Left'");
        assert_eq!(button_bit("middle").unwrap(), 4);
        assert_eq!(mod_names(15), vec!["alt", "ctrl", "meta", "shift"]);
    }

    #[test]
    fn lerp_typing_and_zero_steps() {
        assert_eq!(lerp(PyNum::Int(0), PyNum::Int(10), 1, 2).unwrap(), PyNum::Float(5.0));
        assert_eq!(
            lerp(PyNum::Int(0), PyNum::Int(10), 1, 0).unwrap_err().to_string(),
            "ZeroDivisionError: division by zero"
        );
        assert_eq!(
            lerp(PyNum::Float(0.5), PyNum::Int(10), 1, 0).unwrap_err().to_string(),
            "ZeroDivisionError: float division by zero"
        );
    }
}
