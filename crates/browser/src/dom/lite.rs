//! GET /state?lite=1 (`_LITE_WALK_JS`, `_probe_eval`,
//! `_state_lite`): one native DOM walk of the main frame in the daemon's
//! isolated world, plus the main-world pointer pass.

use super::page_index::{
    frame_tree, frame_world, pointer_pass_main, state_substep_timeout, wait_for, Elapsed, HandlerError,
};
use super::selector_map::DomState;
use crate::daemon_state::DaemonState;
use crate::dispatch::Response;
use crate::pyfmt;
use crate::session::BrowserInstance;
use serde_json::{json, Map, Value};
use std::sync::{Arc, OnceLock};

/// `_LITE_WALK_JS` (verbatim template: `%d` is the element cap,
/// `%%` a literal percent sign).
pub const LITE_WALK_JS: &str = r##"(() => {
  const t0 = performance.now();
  const vw = innerWidth, vh = innerHeight;
  const sel = 'a,button,input,select,textarea,summary,[role=button],[role=link],[role=checkbox],' +
    '[role=radio],[role=tab],[role=menuitem],[role=option],[role=switch],[onclick],[contenteditable=true],' +
    '[tabindex]:not([tabindex="-1"]),label';
  const out = [], seen = new Set();
  for (const el of document.querySelectorAll(sel)) {
    const r = el.getBoundingClientRect();
    if (!r.width || !r.height || r.bottom < 0 || r.right < 0 || r.top > vh || r.left > vw) continue;
    const cs = getComputedStyle(el);
    if (cs.visibility === 'hidden' || cs.display === 'none' || cs.pointerEvents === 'none') continue;
    const cx = r.left + r.width / 2, cy = r.top + r.height / 2;
    const top = document.elementFromPoint(cx, cy);
    if (!top || !(el === top || el.contains(top) || top.contains(el))) continue;
    const key = Math.round(cx) + ',' + Math.round(cy);
    if (seen.has(key)) continue;
    seen.add(key);
    const text = (el.innerText || el.value || el.getAttribute('aria-label') || el.getAttribute('placeholder') ||
                  el.title || el.alt || '').trim().replace(/\s+/g, ' ').slice(0, 80);
    const e = {tag: el.tagName.toLowerCase(), text, x: Math.round(r.left), y: Math.round(r.top),
               w: Math.round(r.width), h: Math.round(r.height), cx: Math.round(cx), cy: Math.round(cy)};
    if (el.id) e.id = el.id;
    if (el.type) e.type = el.type;
    const role = el.getAttribute('role'); if (role) e.role = role;
    if (el.disabled) e.disabled = true;
    out.push(e);
    if (out.length >= %d) break;
  }
  // Overlays: a modal, interstitial, consent banner or ad layer sitting on
  // top of the page -- the thing a human sees first and an element list
  // hides (its buttons are just more boxes). Reported as data: fixed/
  // sticky or positioned elements covering >= 25%% of the viewport, or
  // role=dialog / aria-modal, visible, with the text they show. Confirmed
  // live 2026-10-28: an unassisted run's guesses were swallowed for minutes
  // by a win/loss modal it never noticed.
  const overlays = [];
  for (const el of document.body ? document.body.getElementsByTagName('*') : []) {
    if (overlays.length >= 5) break;
    if (el.tagName === 'SCRIPT' || el.tagName === 'STYLE' || el.tagName === 'HTML' || el.tagName === 'BODY') continue;
    const r = el.getBoundingClientRect();
    const ix = Math.max(0, Math.min(r.right, vw) - Math.max(r.left, 0));
    const iy = Math.max(0, Math.min(r.bottom, vh) - Math.max(r.top, 0));
    const cover = (ix * iy) / (vw * vh);
    const dialog = el.matches('[role=dialog],[aria-modal=true],dialog[open]');
    if (!dialog && cover < 0.25) continue;            // cheap rect filter first
    if (dialog && (!r.width || !r.height)) continue;
    const cs = getComputedStyle(el);
    if (!dialog && cs.position !== 'fixed' && cs.position !== 'sticky' && cs.position !== 'absolute') continue;
    if (cs.visibility === 'hidden' || cs.display === 'none' || parseFloat(cs.opacity) === 0) continue;
    if (!dialog && cs.pointerEvents === 'none') continue;
    if (overlays.some(o => o.el.contains(el))) continue;   // keep the outermost layer
    const top = document.elementFromPoint(Math.max(0, r.left) + ix / 2, Math.max(0, r.top) + iy / 2);
    if (!top || !(el === top || el.contains(top))) continue;   // something else is on top of it
    overlays.push({el, o: {tag: el.tagName.toLowerCase(), id: el.id || undefined, role: el.getAttribute('role') || undefined,
      x: Math.round(r.left), y: Math.round(r.top), w: Math.round(r.width), h: Math.round(r.height),
      covers: Math.round(cover * 100) / 100, z: cs.zIndex === 'auto' ? undefined : parseInt(cs.zIndex),
      text: (el.innerText || '').trim().replace(/\s+/g, ' ').slice(0, 160)}});
  }
  return JSON.stringify({url: location.href, title: document.title, scroll: [scrollX, scrollY],
    viewport: [vw, vh], nodes: document.getElementsByTagName('*').length, elements: out,
    overlays: overlays.map(x => x.o),
    ms: Math.round((performance.now() - t0) * 10) / 10});
})()"##;

pub fn lite_max_elements() -> usize {
    static V: OnceLock<usize> = OnceLock::new();
    *V.get_or_init(|| {
        std::env::var("MECCHA_BROWSER_LITE_MAX_ELEMENTS")
            .ok()
            .and_then(|v| super::py::strip(&v).parse().ok())
            .unwrap_or(400)
    })
}

pub const PROBE_WORLD: &str = "meccha-probe";

/// Python's `template % n` for a template whose only conversions are `%d`
/// and `%%`.
pub fn percent_d(template: &str, n: usize) -> String {
    let mut out = String::with_capacity(template.len() + 8);
    let mut it = template.chars().peekable();
    while let Some(c) = it.next() {
        if c == '%' {
            match it.peek() {
                Some('%') => {
                    it.next();
                    out.push('%');
                }
                Some('d') => {
                    it.next();
                    out.push_str(&n.to_string());
                }
                _ => out.push('%'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// The lite walk expression with the configured cap.
pub fn lite_walk_expression() -> String {
    percent_d(LITE_WALK_JS, lite_max_elements())
}

/// Evaluate in the daemon's own isolated
/// world (`meccha-probe`) of the focused tab's main frame.
pub async fn probe_eval(inst: &Arc<BrowserInstance>, dom: &DomState, expression: &str) -> Result<Value, HandlerError> {
    let page = inst
        .focused_page()
        .await
        .map_err(|e| HandlerError::exception("RuntimeError", e.to_string()))?;
    let main_sid = page.session_id().to_string();
    let tree = inst.cdp().send("Page.getFrameTree", Value::Null, Some(&main_sid)).await?;
    let frame_id = tree["frameTree"]["frame"]
        .get("id")
        .map(pyfmt::py_str)
        .ok_or_else(|| HandlerError::exception("KeyError", "'frameTree'"))?;
    let (sid, ctx) = frame_world(inst, dom, &main_sid, &frame_id, PROBE_WORLD).await?;
    let r = inst
        .cdp()
        .send(
            "Runtime.evaluate",
            json!({"expression": expression, "contextId": ctx, "returnByValue": true}),
            Some(&sid),
        )
        .await?;
    if let Some(ex) = r.get("exceptionDetails") {
        let desc = ex
            .get("exception")
            .filter(|v| pyfmt::truthy(v))
            .and_then(|e| e.get("description"))
            .filter(|v| pyfmt::truthy(v))
            .or_else(|| ex.get("text").filter(|v| pyfmt::truthy(v)))
            .map(pyfmt::py_str)
            .unwrap_or_else(|| "probe error".into());
        return Err(HandlerError::exception("RuntimeError", desc));
    }
    Ok(r.get("result").and_then(|v| v.get("value")).cloned().unwrap_or(Value::Null))
}

/// `round(x)` of a JSON number as a Python int.
fn round_num(v: f64) -> Value {
    json!(pyfmt::py_round_int(v))
}

pub async fn state_lite(st: &Arc<DaemonState>, inst: &Arc<BrowserInstance>) -> Result<Response, HandlerError> {
    let dom = st.ext::<DomState>();
    let max = lite_max_elements();
    let raw = wait_for(state_substep_timeout(), probe_eval(inst, &dom, &lite_walk_expression())).await??;
    let Some(raw) = raw.as_str() else {
        return Err(HandlerError::exception(
            "TypeError",
            format!(
                "the JSON object must be str, bytes or bytearray, not {}",
                if raw.is_null() { "NoneType" } else { "dict" }
            ),
        ));
    };
    let mut d: Map<String, Value> = match serde_json::from_str::<Value>(raw) {
        Ok(Value::Object(m)) => m,
        Ok(_) => return Err(HandlerError::exception("TypeError", "list indices must be integers or slices, not str")),
        Err(e) => return Err(HandlerError::exception("JSONDecodeError", e.to_string())),
    };
    let text = |k: &str| d.get(k).and_then(Value::as_str).unwrap_or("");
    if crate::pages::start::is_title(text("url"), text("title")) {
        d.insert("title".into(), json!(""));
    }
    let page = inst
        .focused_page()
        .await
        .map_err(|e| HandlerError::exception("RuntimeError", e.to_string()))?;
    let sid = page.session_id().to_string();
    let elements = d
        .get_mut("elements")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| HandlerError::exception("KeyError", "'elements'"))?;
    let skip: Vec<String> = elements
        .iter()
        .map(|e| {
            format!(
                "{},{}",
                e.get("cx").map(pyfmt::py_str).unwrap_or_default(),
                e.get("cy").map(pyfmt::py_str).unwrap_or_default()
            )
        })
        .collect();
    let extra = wait_for(state_substep_timeout(), pointer_pass_main(inst.cdp(), &sid, &skip))
        .await
        .unwrap_or_default();
    for it in extra {
        if elements.len() >= max || it.get("tag").is_none() {
            break;
        }
        let num = |k: &str| it.get(k).and_then(pyfmt::py_float).unwrap_or(0.0);
        let (x, y, w, h) = (num("x"), num("y"), num("w"), num("h"));
        let mut e = Map::new();
        e.insert("tag".into(), it.get("tag").cloned().unwrap_or(Value::Null));
        e.insert("text".into(), it.get("text").cloned().unwrap_or(Value::Null));
        e.insert("x".into(), round_num(x - w / 2.0));
        e.insert("y".into(), round_num(y - h / 2.0));
        e.insert("w".into(), round_num(w));
        e.insert("h".into(), round_num(h));
        e.insert("cx".into(), round_num(x));
        e.insert("cy".into(), round_num(y));
        e.insert("via".into(), it.get("via").cloned().unwrap_or(Value::Null));
        if let Some(id) = it.get("id").filter(|v| pyfmt::truthy(v)) {
            e.insert("id".into(), id.clone());
        }
        elements.push(Value::Object(e));
    }
    let count = elements.len();
    let frames = match wait_for(state_substep_timeout(), frame_tree(inst.cdp(), &sid)).await {
        Ok(Ok(f)) => json!(f.len().saturating_sub(1)),
        Ok(Err(_)) | Err(Elapsed) => Value::Null,
    };
    d.insert("frames".into(), frames);
    d.insert("ok".into(), Value::Bool(true));
    d.insert("lite".into(), Value::Bool(true));
    d.insert("count".into(), json!(count));
    let cut = if count >= max { format!("only the first {max} elements, state shows all; ") } else { String::new() };
    let note = format!("{cut}main frame only; coordinates are viewport px for mouse_click{{x,y}}; use the full GET /state for [index] targets and cross-origin frame contents");
    d.insert("note".into(), Value::String(note));
    if let Some(u) = d.get("url").and_then(Value::as_str).filter(|u| u.starts_with("http")) {
        st.session.lock().unwrap().last_url = Some(u.to_string());
    }
    Ok(Response::ok(Value::Object(d)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_formatting() {
        assert_eq!(percent_d("a %d b 25%% c %x", 7), "a 7 b 25% c %x");
        let e = lite_walk_expression();
        assert!(e.contains("if (out.length >= 400) break;"));
        assert!(e.contains("covering >= 25% of the viewport"));
        assert!(!e.contains("%%"));
    }
}
