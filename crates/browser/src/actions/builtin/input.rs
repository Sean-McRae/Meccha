//! `input` with `on_TypeTextEvent` / `_input_text_element_node_impl`
//!: scrollIntoView, focus (DOM.focus, else a click at the
//! element centre), direct value assignment [B.3] for date-like inputs,
//! clear strategies [B.2], per-character key events, framework events
//! [B.4], value readback and the concatenation retry [B.5]; `_type_to_page`
//! when there is no node or the element path fails.

use super::click::{check_element_occlusion, click_element_node_impl};
use super::keys::type_char;
use super::{bu_action, spec};
use crate::actions::common::{
    dom_node, element_by_index, element_coordinates, focused_session, handle_browser_error, not_available, session_for_node,
    spawn_highlight, with_event_timeout, BuError, BuResult, CdpSession,
};
use crate::actions::js;
use crate::actions::model::{Field, ParamModel, Ty};
use crate::actions::registry::py_strip;
use crate::input::hands::{typed_told, Hands};
use crate::input::heard::{has_moved, AtOnce, Heard, Meant, Put, MOVED, NOT_TYPED};
use crate::input::secret::{is_secret_node, DOTS};
use crate::pyfmt::{py_json, py_str, truthy};
use crate::traits::{ActionCtx, ActionResult, EnhancedNode, ParamKind, ParamSpec};
use serde_json::{json, Map, Value};
use std::time::Duration;

const DESCRIPTION: &str =
    "Input text into element by index. Clears existing text by default; pass text=\"\" to clear only, or clear=False to append.";

const PARAMS: &[ParamSpec] = &[
    spec("index", ParamKind::Int, false, None, "from browser_state"),
    spec("text", ParamKind::Str, false, None, "Text to enter. With clear=True, text=\"\" clears the field without typing."),
    spec("clear", ParamKind::Bool, false, Some("true"), "Clear existing text before typing. Set to False to append instead."),
];

/// browser-use: InputTextAction
pub fn model() -> ParamModel {
    ParamModel::type1(
        "InputTextAction",
        vec![
            Field::required("index", Ty::Int).ge(0.0, "0").desc(PARAMS[0].description),
            Field::required("text", Ty::Str).desc(PARAMS[1].description),
            Field::with_default("clear", Ty::Bool, json!(true)).desc(PARAMS[2].description),
        ],
    )
}

bu_action!(Input, "input", DESCRIPTION, PARAMS, false, input);

const READBACK_JS: &str = "function() { return this.value !== undefined ? this.value : this.textContent; }";

fn sleep(secs: f64) -> tokio::time::Sleep {
    tokio::time::sleep(Duration::from_secs_f64(secs))
}

/// browser-use: tools.service._is_autocomplete_field
pub fn is_autocomplete_field(node: &EnhancedNode) -> bool {
    let a = |k: &str| node.attr(k).unwrap_or("");
    if a("role") == "combobox" {
        return true;
    }
    let ac = a("aria-autocomplete");
    if !ac.is_empty() && ac != "none" {
        return true;
    }
    if !a("list").is_empty() {
        return true;
    }
    let hp = a("aria-haspopup");
    !hp.is_empty() && hp != "false" && (!a("aria-controls").is_empty() || !a("aria-owns").is_empty())
}

/// browser-use: Tools.input
async fn input(ctx: &ActionCtx, p: Map<String, Value>) -> BuResult<ActionResult> {
    let index = p["index"].as_i64().unwrap_or(0);
    let text = p["text"].as_str().unwrap_or_default().to_string();
    let clear = p["clear"].as_bool().unwrap_or(true);
    let Some(node) = element_by_index(ctx, index) else {
        if index == 0 {
            return type_where_the_focus_is(ctx, &text).await;
        }
        return Ok(ActionResult::content(not_available(index)));
    };
    if let Ok(s) = session_for_node(ctx, &node).await {
        spawn_highlight(s, node.backend_node_id);
    }
    let r: BuResult<ActionResult> = async {
        let mut metadata = with_event_timeout(
            "TypeTextEvent",
            "DefaultActionWatchdog.on_TypeTextEvent",
            60.0,
            on_type_text(ctx, &node, &text, clear),
        )
        .await?;
        let secret = is_secret_node(&node);
        if secret {
            crate::input::secret::typed(&ctx.state, &text);
        }
        if let Some(held) = metadata.as_ref().and_then(|m| m.get(HOW_FAR)).and_then(Value::as_str) {
            return Ok(ActionResult::content(held));
        }
        let quoted = |t: &str| if secret { DOTS.to_string() } else { format!("'{t}'") };
        let mut msg = format!("Typed {}", quoted(&text));
        let actual = metadata.as_mut().and_then(|m| m.remove("actual_value"));
        if let Some(actual) = actual.filter(|v| !v.is_null()) {
            if actual == "" && !text.is_empty() {
                msg.push_str("\n\u{26a0}\u{fe0f} Note: the field is empty now. Either the page took the text out of it, or it never kept it: look at the page before you go on.");
            } else if actual.as_str() != Some(text.as_str()) {
                msg.push_str(&format!(
                    "\n\u{26a0}\u{fe0f} Note: the field's actual value {} differs from typed text {}. The page may have reformatted or autocompleted your input.",
                    quoted(&py_str(&actual)),
                    quoted(&text)
                ));
            }
        }
        if is_autocomplete_field(&node) {
            msg.push_str("\n\u{1f4a1} This is an autocomplete field. Wait for suggestions to appear, then click the correct suggestion instead of pressing Enter.");
            let ac = node.attr("aria-autocomplete").unwrap_or("");
            if node.attr("role") == Some("combobox") || !(ac.is_empty() || ac == "none") {
                sleep(0.4).await;
            }
        }
        Ok(ActionResult {
            extracted_content: Some(msg.clone()),
            long_term_memory: Some(msg),
            metadata: metadata.map(Value::Object),
            ..Default::default()
        })
    }
    .await;
    match r {
        Ok(r) => Ok(r),
        Err(e @ BuError::Browser { .. }) => handle_browser_error(e),
        Err(e) => Ok(ActionResult {
            error: Some(format!("Failed to type text into element {index}: {}", e.message())),
            ..Default::default()
        }),
    }
}

/// Where the answer has how far a text came whose typing was held.
const HOW_FAR: &str = "held";

/// What [`type_to_page`] says, as an answer has it.
fn how_far(typed: Option<usize>, text: &str) -> Option<Map<String, Value>> {
    typed.map(|n| [(HOW_FAR.to_string(), json!(typed_told(n, text.chars().count())))].into_iter().collect())
}

/// Whether something has the keyboard.
const FOCUS_JS: &str = "!!document.activeElement && document.activeElement !== document.body && document.activeElement !== document.documentElement";

/// Index 0: no element, but whatever has the keyboard.
async fn type_where_the_focus_is(ctx: &ActionCtx, text: &str) -> BuResult<ActionResult> {
    let secret = crate::input::secret::focused(&ctx.state, &ctx.instance).await;
    if secret {
        crate::input::secret::typed(&ctx.state, text);
    }
    let page = &ctx.page;
    let heard = Heard::active(page.cdp(), &ctx.instance, page.session_id()).await;
    if let Some(typed) = type_guarded(ctx, text, &heard).await? {
        return Ok(ActionResult::content(typed_told(typed, text.chars().count())));
    }
    let said = if secret { DOTS.to_string() } else { format!("'{text}'") };
    Ok(ActionResult::content(format!("Typed {said} where the focus was")))
}

/// Whether the page has given something the keyboard.
pub async fn something_has_the_focus(page: &crate::session::Page) -> bool {
    page.evaluate(FOCUS_JS).await.is_ok_and(|v| v == true)
}

/// browser-use: DefaultActionWatchdog.on_TypeTextEvent
pub async fn on_type_text(
    ctx: &ActionCtx,
    node: &EnhancedNode,
    text: &str,
    clear: bool,
) -> BuResult<Option<Map<String, Value>>> {
    if node.backend_node_id == 0 {
        return Ok(how_far(type_to_page(ctx, text).await?, text));
    }
    match input_text_element_node_impl(ctx, node, text, clear || text.is_empty()).await {
        Ok(m) => Ok(m),
        // Its text is there; only the press after it was not made. Or what
        // is there now is another field.
        Err(e) if told(&e) => Err(e),
        // One that takes no keyboard by itself is pressed first, and whatever
        // that gives the keyboard to is written in: nothing else.
        Err(_) => {
            tokio::time::timeout(Duration::from_secs(10), click_element_node_impl(ctx, node))
                .await
                .map_err(|_| BuError::browser("the field did not answer in time; nothing was typed"))??;
            let page = &ctx.page;
            let heard = Heard::active(page.cdp(), &ctx.instance, page.session_id()).await;
            if heard.is_none() && matches!(node.tag.as_str(), "input" | "textarea") && !something_has_the_focus(page).await {
                return Err(moved(format!("{MOVED}typed: nothing has the keyboard after a click on the field. Look at the page as it is now and decide")));
            }
            Ok(how_far(type_guarded(ctx, text, &heard).await?, text))
        }
    }
}

/// Whether an error says what the agent has to decide next.
fn told(e: &BuError) -> bool {
    crate::input::press::is_refused(e.message()) || has_moved(e.message()) || e.message().contains(NOT_TYPED)
}

fn moved(why: String) -> BuError {
    BuError::browser_ltm(why.clone(), why)
}

/// [`type_to_page`], where the listener keeps the text out of another field
/// than the one that is meant.
async fn type_guarded(ctx: &ActionCtx, text: &str, heard: &Option<Heard>) -> BuResult<Option<usize>> {
    let typed = type_to_page(ctx, text).await?;
    if let Some(h) = heard {
        h.written(text.chars().count()).await.map_err(moved)?;
    }
    Ok(typed)
}

/// browser-use: DefaultActionWatchdog._type_to_page
///
/// `Some`: the hands were held after so many characters.
pub async fn type_to_page(ctx: &ActionCtx, text: &str) -> BuResult<Option<usize>> {
    let hands = ctx.state.ext::<Hands>();
    let r: BuResult<Option<usize>> = async {
        let (_, s) = focused_session(ctx).await?;
        for (i, c) in text.chars().enumerate() {
            if hands.held() {
                return Ok(Some(i));
            }
            if c == '\n' {
                s.send(
                    "Input.dispatchKeyEvent",
                    json!({"type": "keyDown", "key": "Enter", "code": "Enter", "windowsVirtualKeyCode": 13}),
                )
                .await?;
                s.send("Input.dispatchKeyEvent", json!({"type": "char", "text": "\r"})).await?;
                s.send(
                    "Input.dispatchKeyEvent",
                    json!({"type": "keyUp", "key": "Enter", "code": "Enter", "windowsVirtualKeyCode": 13}),
                )
                .await?;
            } else {
                type_char(&s, c, Some(Duration::from_millis(5))).await?;
            }
            sleep(0.001).await;
        }
        Ok(None)
    }
    .await;
    r.map_err(|e| BuError::exception(format!("Failed to type to page: {}", e.message())))
}

/// browser-use: DefaultActionWatchdog._requires_direct_value_assignment
pub fn requires_direct_value_assignment(node: &EnhancedNode) -> bool {
    if node.tag.is_empty() || node.attributes.is_empty() {
        return false;
    }
    if node.tag.to_lowercase() != "input" {
        return false;
    }
    let ty = node.attr("type").unwrap_or("").to_lowercase();
    if ["date", "time", "datetime-local", "month", "week", "color", "range"].contains(&ty.as_str()) {
        return true;
    }
    if ty == "text" || ty.is_empty() {
        let class = node.attr("class").unwrap_or("").to_lowercase();
        if ["datepicker", "daterangepicker", "datetimepicker", "bootstrap-datepicker"]
            .iter()
            .any(|i| class.contains(i))
        {
            return true;
        }
        if ["data-datepicker", "data-date-format", "data-provide"].iter().any(|a| node.attr(a).is_some()) {
            return true;
        }
    }
    false
}

/// browser-use: DefaultActionWatchdog._focus_element_simple
async fn focus_element_simple(s: &CdpSession, backend: i64, coords: Option<(f64, f64)>) -> bool {
    if s.send("DOM.focus", json!({"backendNodeId": backend})).await.is_ok() {
        return true;
    }
    if let Some((x, y)) = coords {
        let r = async {
            s.send(
                "Input.dispatchMouseEvent",
                json!({"type": "mousePressed", "x": x, "y": y, "button": "left", "clickCount": 1}),
            )
            .await?;
            s.send(
                "Input.dispatchMouseEvent",
                json!({"type": "mouseReleased", "x": x, "y": y, "button": "left", "clickCount": 1}),
            )
            .await
        }
        .await;
        return r.is_ok();
    }
    false
}

async fn key(s: &CdpSession, kind: &str, key: &str, code: &str, modifiers: Option<u32>) -> BuResult<()> {
    let mut p = json!({"type": kind, "key": key, "code": code});
    if let Some(m) = modifiers {
        p["modifiers"] = json!(m);
    }
    s.send("Input.dispatchKeyEvent", p).await?;
    Ok(())
}

/// browser-use: DefaultActionWatchdog._clear_text_field
async fn clear_text_field(s: &CdpSession, oid: &str) -> bool {
    // Strategy 1: JS clear [B.2].
    if let Ok(v) = s.call_value(oid, js::CLEAR_FIELD, &[]).await {
        if v.get("cleared").is_some_and(truthy) {
            let final_text = v.get("finalText").map(py_str).unwrap_or_default();
            if py_strip(&final_text).is_empty() {
                return true;
            }
        }
    }
    // Strategy 2: triple-click + Delete.
    let r: BuResult<bool> = async {
        let b = s.call_value(oid, "function() { return this.getBoundingClientRect(); }", &[]).await?;
        if !truthy(&b) {
            return Ok(false);
        }
        let g = |k: &str| b.get(k).and_then(Value::as_f64).ok_or_else(|| BuError::py("KeyError", format!("'{k}'")));
        let (x, y) = (g("x")? + g("width")? / 2.0, g("y")? + g("height")? / 2.0);
        s.send(
            "Input.dispatchMouseEvent",
            json!({"type": "mousePressed", "x": x, "y": y, "button": "left", "clickCount": 3}),
        )
        .await?;
        s.send(
            "Input.dispatchMouseEvent",
            json!({"type": "mouseReleased", "x": x, "y": y, "button": "left", "clickCount": 3}),
        )
        .await?;
        key(s, "keyDown", "Delete", "Delete", None).await?;
        key(s, "keyUp", "Delete", "Delete", None).await?;
        Ok(true)
    }
    .await;
    if let Ok(true) = r {
        return true;
    }
    // Strategy 3: select all + Backspace (Meta on macOS, Ctrl elsewhere).
    let modifier = if cfg!(target_os = "macos") { 4 } else { 2 };
    let r: BuResult<()> = async {
        key(s, "keyDown", "a", "KeyA", Some(modifier)).await?;
        key(s, "keyUp", "a", "KeyA", Some(modifier)).await?;
        key(s, "keyDown", "Backspace", "Backspace", None).await?;
        key(s, "keyUp", "Backspace", "Backspace", None).await?;
        Ok(())
    }
    .await;
    r.is_ok()
}

/// browser-use `repr(EnhancedDOMTreeNode)`.
async fn node_repr(ctx: &ActionCtx, s: &CdpSession, node: &EnhancedNode) -> String {
    let py_opt_bool = |b: Option<bool>| match b {
        Some(true) => "True",
        Some(false) => "False",
        None => "None",
    };
    if let Some((tree, i)) = dom_node(ctx, node) {
        let n = tree.node(i);
        let attrs: Vec<String> = n.attributes.iter().map(|(k, v)| format!("{k}={v}")).collect();
        return format!(
            "<{} {} is_scrollable={} num_children={} >{}</{}>",
            n.tag,
            attrs.join(", "),
            py_opt_bool(n.is_scrollable),
            tree.children(i).len(),
            n.node_value,
            n.tag
        );
    }
    // A node no enhanced tree backs: the child count from the live DOM.
    let attrs: Vec<String> = node.attributes.iter().map(|(k, v)| format!("{k}={v}")).collect();
    let mut children = 0;
    if let Ok(Some(oid)) = s.resolve_node(node.backend_node_id).await {
        if let Ok(v) = s.call_value(&oid, "function() { return this.childNodes.length; }", &[]).await {
            children = v.as_i64().unwrap_or(0);
        }
    }
    format!(
        "<{} {} is_scrollable={} num_children={children} ></{}>",
        node.tag,
        attrs.join(", "),
        py_opt_bool(node.is_scrollable),
        node.tag
    )
}

/// browser-use: DefaultActionWatchdog._input_text_element_node_impl
pub async fn input_text_element_node_impl(
    ctx: &ActionCtx,
    node: &EnhancedNode,
    text: &str,
    clear: bool,
) -> BuResult<Option<Map<String, Value>>> {
    let s = session_for_node(ctx, node).await?;
    match input_inner(ctx, &s, node, text, clear).await {
        Ok(m) => Ok(m),
        Err(e) if told(&e) => Err(e),
        Err(_) => Err(BuError::browser(format!(
            "Failed to input text into element: {}",
            node_repr(ctx, &s, node).await
        ))),
    }
}

async fn input_inner(ctx: &ActionCtx, s: &CdpSession, node: &EnhancedNode, text: &str, clear: bool) -> BuResult<Option<Map<String, Value>>> {
    let backend = node.backend_node_id;
    // What is meant, before the page can move on.
    let was = ctx.state.ext::<Meant>().take(backend);
    let heard = Heard::node(&s.cdp, &ctx.instance, &s.session_id, backend, was, true, false).await;
    let still = || async {
        match &heard {
            Some(h) => h.still("typed").await.map_err(moved),
            None => Ok(()),
        }
    };
    let one_line = !text.is_empty() && !text.contains('\n');
    // The page has interrupted it before.
    let mut at_once = ctx.state.ext::<AtOnce>().0.swap(false, std::sync::atomic::Ordering::Relaxed) && one_line;
    let plain = clear && one_line && !requires_direct_value_assignment(node) && matches!(node.tag.as_str(), "input" | "textarea");
    if let Some(h) = heard.as_ref().filter(|_| plain) {
        // Or would, as it draws the field anew right now.
        at_once = at_once || h.redrawn().await;
    }
    if let Some(h) = heard.as_ref().filter(|_| plain && at_once) {
        match h.put(text).await.map_err(moved)? {
            Put::Has(actual) => return Ok(Some([("actual_value".to_string(), json!(actual))].into_iter().collect())),
            Put::ByLetters => at_once = false,
            Put::Not => {}
        }
    }
    if s.send("DOM.scrollIntoViewIfNeeded", json!({"backendNodeId": backend})).await.is_ok() {
        sleep(0.01).await;
    }
    // Drawn anew meanwhile, it is written in where it is now.
    let next = match &heard {
        Some(h) => h.next().await,
        None => None,
    };
    let backend = next.unwrap_or(backend);
    let oid = s.resolve_node(backend).await?.ok_or_else(|| {
        BuError::py(
            "AssertionError",
            "Failed to find DOM element based on backendNodeId, maybe page content changed?",
        )
    })?;
    let mut coords: Option<Map<String, Value>> = None;
    let mut focus_at = None;
    let mut lands = tokio::time::Instant::now();
    if let Some(r) = element_coordinates(s, backend).await {
        let (cx, cy) = (r.x + r.width / 2.0, r.y + r.height / 2.0);
        // Typing begins as the cursor lands, and it slows down on the way:
        // two thirds of the time bring it all but there.
        lands = tokio::time::Instant::now() + crate::cursor::set_off(ctx, s, cx, cy, Duration::ZERO).await * 2 / 3;
        if !check_element_occlusion(s, backend, cx, cy).await {
            let mut m = Map::new();
            m.insert("input_x".into(), json!(cx));
            m.insert("input_y".into(), json!(cy));
            coords = Some(m);
            focus_at = Some((cx, cy));
        }
    }
    still().await?;
    focus_element_simple(s, backend, focus_at).await;
    if let (Some(h), false) = (&heard, requires_direct_value_assignment(node)) {
        h.focus().await.map_err(moved)?;
    }
    if requires_direct_value_assignment(node) {
        tokio::time::sleep_until(lands).await;
        still().await?;
        let decl = js::DIRECT_VALUE_SET.replace("__JSON_DUMPS_TEXT__", &py_json(&json!(text)));
        s.send(
            "Runtime.callFunctionOn",
            json!({"objectId": oid, "functionDeclaration": decl, "returnByValue": true}),
        )
        .await?;
        return Ok(coords);
    }
    if clear {
        still().await?;
        clear_text_field(s, &oid).await;
        // A page may pass the keyboard on for that already.
        if let Some(h) = &heard {
            if h.focus().await.is_err() {
                focus_element_simple(s, backend, focus_at).await;
                h.focus().await.map_err(moved)?;
            }
        }
    }
    let contenteditable = matches!(node.attr("contenteditable"), Some("true") | Some(""))
        || (node.attr("role") == Some("textbox") && node.tag != "input" && node.tag != "textarea");
    let check_first = contenteditable && !text.is_empty() && clear;
    let first_char = if check_first { text.chars().next() } else { None };
    tokio::time::sleep_until(lands).await;
    if at_once {
        s.send("Input.insertText", json!({"text": text})).await?;
        if let Some(h) = &heard {
            h.put_in().await.map_err(moved)?;
        }
    }
    let (hands, mut held) = (ctx.state.ext::<Hands>(), None);
    for (i, c) in text.chars().enumerate().filter(|_| !at_once) {
        if hands.held() {
            held = Some(i);
            break;
        }
        if c == '\n' {
            s.send(
                "Input.dispatchKeyEvent",
                json!({"type": "keyDown", "key": "Enter", "code": "Enter", "windowsVirtualKeyCode": 13}),
            )
            .await?;
            sleep(0.001).await;
            s.send("Input.dispatchKeyEvent", json!({"type": "char", "text": "\r", "key": "Enter"}))
                .await?;
            s.send(
                "Input.dispatchKeyEvent",
                json!({"type": "keyUp", "key": "Enter", "code": "Enter", "windowsVirtualKeyCode": 13}),
            )
            .await?;
        } else {
            type_char(s, c, Some(Duration::from_millis(5))).await?;
        }
        if i == 0 {
            if let Some(fc) = first_char {
                let r = s
                    .send("Runtime.evaluate", json!({"expression": "document.activeElement.textContent"}))
                    .await?;
                let content = r.pointer("/result/value").and_then(Value::as_str).unwrap_or("");
                if !content.contains(fc) {
                    type_char(s, fc, Some(Duration::from_millis(5))).await?;
                }
            }
        }
        // A long text is not written to its end after the page has moved.
        if let Some(h) = heard.as_ref().filter(|_| i % 32 == 31) {
            h.written(text.chars().count()).await.map_err(moved)?;
        }
        sleep(0.001).await;
    }
    if let Some(h) = &heard {
        h.written(text.chars().count()).await.map_err(moved)?;
    }
    drop(heard);
    // browser-use: DefaultActionWatchdog._trigger_framework_events (errors logged)
    let _ = s
        .send(
            "Runtime.callFunctionOn",
            json!({"objectId": oid, "functionDeclaration": js::FRAMEWORK_EVENTS, "returnByValue": true}),
        )
        .await;
    sleep(0.05).await;
    if let Ok(actual) = s.call_value(&oid, READBACK_JS, &[]).await {
        if !actual.is_null() {
            coords.get_or_insert_with(Map::new).insert("actual_value".into(), actual);
        }
    }
    if let Some(far) = how_far(held, text) {
        return Ok(Some(far));
    }
    if clear {
        if let Some(m) = coords.as_mut() {
            if let Some(Value::String(actual)) = m.get("actual_value").cloned() {
                if actual != text
                    && actual.chars().count() > text.chars().count()
                    && (actual.ends_with(text) || actual.starts_with(text))
                {
                    if let Ok(v) = s.call_value(&oid, js::CONCAT_RETRY, &[json!(text)]).await {
                        if !v.is_null() {
                            m.insert("actual_value".into(), v);
                        }
                    }
                }
            }
        }
    }
    Ok(coords)
}
