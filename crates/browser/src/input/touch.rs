//! Touch: `touch_tap`, `touch_swipe`, trusted
//! `Input.dispatchTouchEvent`s for touch-only canvases and overlays.

use super::super::traits::{ActionCtx, ActionError, ActionResult};
use super::heard::{after, listen, on_page};
use super::mouse::TargetArgs;
use super::num::PyNum;
use super::reach::{pressed, reach};
use super::targeting::{cdp_for, resolve_target_ctx, send};
use serde_json::{json, Value};

async fn touch(cdp: &super::super::cdp::CdpClient, sid: &str, params: Value) -> Result<(), ActionError> {
    send(cdp, "Input.dispatchTouchEvent", params, Some(sid)).await.map(|_| ())
}

/// TouchStart at (x1,y1), `max(2, steps)` touchMoves
/// at `p1 + (p2 - p1) * i / steps` (dividing by `steps` itself, the contract's
/// arithmetic: `steps=0` raises after the touchStart), touchEnd.
pub async fn touch_swipe(
    ctx: &ActionCtx,
    x1: PyNum,
    y1: PyNum,
    x2: PyNum,
    y2: PyNum,
    steps: i64,
) -> Result<ActionResult, ActionError> {
    let (cdp, sid) = cdp_for(ctx).await;
    let (_, _, ear) = reach(ctx, &cdp, &sid, &TargetArgs::default(), x1, y1, 0, 0).await?;
    let _along = cdp.gates().takes_along((x2.f() - x1.f()).hypot(y2.f() - y1.f()));
    touch(
        &cdp,
        &sid,
        json!({"type": "touchStart", "touchPoints": [{"x": x1.to_json(), "y": y1.to_json(), "id": 1}]}),
    )
    .await?;
    for i in 1..=steps.max(2) {
        let px = x1.py_add(x2.py_sub(x1).py_mul(PyNum::Int(i)).py_div(PyNum::Int(steps))?);
        let py = y1.py_add(y2.py_sub(y1).py_mul(PyNum::Int(i)).py_div(PyNum::Int(steps))?);
        touch(
            &cdp,
            &sid,
            json!({"type": "touchMove", "touchPoints": [{"x": px.to_json(), "y": py.to_json(), "id": 1}]}),
        )
        .await?;
    }
    touch(&cdp, &sid, json!({"type": "touchEnd", "touchPoints": []})).await?;
    pressed(&ear, x1, y1).await?;
    Ok(ActionResult::content(format!(
        "touch swiped ({x1},{y1})->({x2},{y2})"
    )))
}

/// One trusted tap (touchStart + touchEnd) at (x,y) or
/// on an indexed element, the touch sibling of `mouse_click`.
pub async fn touch_tap(
    ctx: &ActionCtx,
    x: Option<PyNum>,
    y: Option<PyNum>,
    index: Option<i64>,
) -> Result<ActionResult, ActionError> {
    let (cdp, sid) = cdp_for(ctx).await;
    let t = resolve_target_ctx(ctx, index, x, y, None, None).await?;
    on_page(&cdp, &sid, t.cx.f(), t.cy.f()).await.map_err(ActionError::value)?;
    let to = TargetArgs { x, y, index, ..TargetArgs::default() };
    let heard = listen(ctx, &cdp, &sid, &to, t.cx.f(), t.cy.f(), false).await;
    let (cx, cy, ear) = reach(ctx, &cdp, &sid, &to, t.cx, t.cy, 0, 0).await?;
    touch(
        &cdp,
        &sid,
        json!({"type": "touchStart", "touchPoints": [{"x": cx.to_json(), "y": cy.to_json(), "id": 1}]}),
    )
    .await?;
    touch(&cdp, &sid, json!({"type": "touchEnd", "touchPoints": []})).await?;
    let after = after(heard).await.map_err(ActionError::value)?;
    pressed(&ear, cx, cy).await?;
    Ok(ActionResult::content(format!("touch tap at ({cx},{cy}){after}")))
}
