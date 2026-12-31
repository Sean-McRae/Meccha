//! `scroll` with `DefaultActionWatchdog.on_ScrollEvent`,
//! `_scroll_element_container` ([B.6] for iframes, a mouse wheel at the
//! content-quad centre otherwise) and `_scroll_with_cdp_gesture`.

use super::{bu_action, spec};
use crate::actions::common::{
    element_by_index, error_result, focused_session, layout_viewport, memory_result, session_for_node,
    with_event_timeout, BuError, BuResult,
};
use crate::actions::hooks::EngineHooks;
use crate::actions::js;
use crate::actions::model::{param_f64, Field, ParamModel, Ty};
use crate::pyfmt::{py_float_str, py_round};
use crate::traits::{ActionCtx, ActionResult, EnhancedNode, ParamKind, ParamSpec};
use serde_json::{json, Map, Value};
use std::time::Duration;

const DESCRIPTION: &str = "Scroll by pages. REQUIRED: down=True/False (True=scroll down, False=scroll up, default=True). Optional: pages=0.5-10.0 (default 1.0). Use index for scroll elements (dropdowns/custom UI). High pages (10) reaches bottom. Multi-page scrolls sequentially. Viewport-based height, fallback 1000px/page.";

const PARAMS: &[ParamSpec] = &[
    spec("down", ParamKind::Bool, false, Some("true"), "down=True=scroll down, down=False scroll up"),
    spec("pages", ParamKind::Float, false, Some("1.0"), "0.5=half page, 1=full page, 10=to bottom/top"),
    spec("index", ParamKind::Int, true, Some("null"), "Optional element index to scroll within specific element"),
];

/// browser-use: ScrollAction
pub fn model() -> ParamModel {
    ParamModel::type1(
        "ScrollAction",
        vec![
            Field::with_default("down", Ty::Bool, json!(true)).desc(PARAMS[0].description),
            Field::with_default("pages", Ty::Float, json!(1.0)).desc(PARAMS[1].description),
            Field::with_default("index", Ty::Int, Value::Null).nullable().desc(PARAMS[2].description),
        ],
    )
}

bu_action!(Scroll, "scroll", DESCRIPTION, PARAMS, false, scroll);

/// browser-use: DefaultActionWatchdog._scroll_element_container
async fn scroll_element_container(ctx: &ActionCtx, node: &EnhancedNode, pixels: i64) -> bool {
    let r: BuResult<bool> = async {
        let s = session_for_node(ctx, node).await?;
        if node.tag.eq_ignore_ascii_case("iframe") {
            if let Some(oid) = s.resolve_node(node.backend_node_id).await? {
                let decl = js::IFRAME_SCROLL.replace("__PIXELS__", &pixels.to_string());
                let r = s
                    .send(
                        "Runtime.callFunctionOn",
                        json!({"functionDeclaration": decl, "objectId": oid, "returnByValue": true}),
                    )
                    .await?;
                if let Some(v) = r.pointer("/result/value") {
                    if v.get("success").is_some_and(crate::pyfmt::truthy) {
                        return Ok(true);
                    }
                }
            }
        }
        let bm = s.send("DOM.getBoxModel", json!({"backendNodeId": node.backend_node_id})).await?;
        let q: Vec<f64> = bm
            .pointer("/model/content")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_f64).collect())
            .unwrap_or_default();
        if q.len() < 8 {
            return Err(BuError::py("IndexError", "list index out of range"));
        }
        let cx = (q[0] + q[2] + q[4] + q[6]) / 4.0;
        let cy = (q[1] + q[3] + q[5] + q[7]) / 4.0;
        s.send(
            "Input.dispatchMouseEvent",
            json!({"type": "mouseWheel", "x": cx, "y": cy, "deltaX": 0, "deltaY": pixels}),
        )
        .await?;
        Ok(true)
    }
    .await;
    r.unwrap_or(false)
}

/// browser-use: DefaultActionWatchdog._scroll_with_cdp_gesture
async fn scroll_with_cdp_gesture(ctx: &ActionCtx, pixels: i64) -> bool {
    let r: BuResult<()> = async {
        let (_, s) = focused_session(ctx).await?;
        let (w, h) = match ctx.state.ext::<EngineHooks>().original_viewport_size() {
            Some(v) => v,
            None => layout_viewport(&s).await?,
        };
        s.send(
            "Input.synthesizeScrollGesture",
            json!({"x": w / 2.0, "y": h / 2.0, "xDistance": 0, "yDistance": -pixels, "speed": 50000}),
        )
        .await?;
        Ok(())
    }
    .await;
    r.is_ok()
}

/// browser-use: DefaultActionWatchdog.on_ScrollEvent
pub async fn on_scroll(ctx: &ActionCtx, down: bool, amount: i64, node: Option<&EnhancedNode>) -> BuResult<()> {
    if ctx.instance.focused_target().is_none() {
        return Err(BuError::browser("No active target for scrolling"));
    }
    let pixels = if down { amount } else { -amount };
    if let Some(node) = node {
        if scroll_element_container(ctx, node, pixels).await {
            if node.tag.eq_ignore_ascii_case("iframe") {
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            return Ok(());
        }
    }
    scroll_with_cdp_gesture(ctx, pixels).await;
    Ok(())
}

/// `ScrollEvent(direction, amount, node)` awaited with `raise_if_any=True`.
pub async fn scroll_event(ctx: &ActionCtx, down: bool, amount: i64, node: Option<&EnhancedNode>) -> BuResult<()> {
    with_event_timeout("ScrollEvent", "DefaultActionWatchdog.on_ScrollEvent", 8.0, on_scroll(ctx, down, amount, node)).await
}

/// browser-use: Tools.scroll
async fn scroll(ctx: &ActionCtx, p: Map<String, Value>) -> BuResult<ActionResult> {
    let down = p["down"].as_bool().unwrap_or(true);
    let pages = param_f64(&p, "pages").unwrap_or(1.0);
    let index = p.get("index").and_then(Value::as_i64);
    let mut node = None;
    if let Some(i) = index.filter(|&i| i != 0) {
        node = element_by_index(ctx, i);
        if node.is_none() {
            return Ok(error_result(format!("Element index {i} not found in browser state")));
        }
    }
    let direction = if down { "down" } else { "up" };
    let target = match index.filter(|&i| i != 0) {
        Some(i) => format!("element {i}"),
        None => String::new(),
    };
    let viewport_height: i64 = async {
        let (_, s) = focused_session(ctx).await.ok()?;
        let m = s.send("Page.getLayoutMetrics", Value::Null).await.ok()?;
        let visual = m.pointer("/cssVisualViewport/clientHeight").and_then(Value::as_f64).filter(|h| *h != 0.0);
        let layout = m.pointer("/cssLayoutViewport/clientHeight").and_then(Value::as_f64);
        Some(visual.or(layout).unwrap_or(1000.0).trunc() as i64)
    }
    .await
    .unwrap_or(1000);
    // `int()` of a non-finite page count raises; the action reports it.
    if !pages.is_finite() {
        return Ok(error_result("Failed to execute scroll action."));
    }
    let long_term_memory = if pages >= 1.0 {
        let full = pages.trunc() as i64;
        let fraction = pages - full as f64;
        let mut completed = 0.0f64;
        for _ in 0..full {
            if scroll_event(ctx, down, viewport_height, node.as_ref()).await.is_ok() {
                completed += 1.0;
                if completed as i64 == full && fraction == 0.0 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
        }
        if fraction > 0.0 {
            let pixels = (fraction * viewport_height as f64).trunc() as i64;
            if scroll_event(ctx, down, pixels.abs(), node.as_ref()).await.is_ok() {
                completed += fraction;
            }
        }
        if pages == 1.0 {
            format!("Scrolled {direction} {target} {viewport_height}px").replace("  ", " ")
        } else {
            format!("Scrolled {direction} {target} {:.1} pages", py_round(completed, 1)).replace("  ", " ")
        }
    } else {
        let pixels = (pages * viewport_height as f64).trunc() as i64;
        if scroll_event(ctx, down, pixels, node.as_ref()).await.is_err() {
            return Ok(error_result("Failed to execute scroll action."));
        }
        format!("Scrolled {direction} {target} {} pages", py_float_str(pages)).replace("  ", " ")
    };
    Ok(memory_result(format!("\u{1f50d} {long_term_memory}"), long_term_memory))
}
