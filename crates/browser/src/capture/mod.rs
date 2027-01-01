//! The capture package Capture and vision: `/shot`, `/decode`,
//! `/diff`, `/align` and the `screenshot` action.
//!
//! | The contract | Rust |
//! |---|---|
//! | `_flatten`, `_flatten_png`, `_upscale` | [`img::Opened::flatten`], [`shot::flatten_png`], [`shot::upscale`] |
//! | `_is_blank`, `_alt_captures`, `ALT_CAPTURE_PATHS` | [`blank::is_blank`], [`blank::alt_captures`], [`blank::ALT_CAPTURE_PATHS`] |
//! | `_capture_region`, `scroll_offset`, `take_screenshot` | [`region::capture_region`], [`region::scroll_offset`], [`region::take_screenshot`] |
//! | `_marks_overlay`, `_main_viewport` | [`marks::marks_overlay`], [`marks::main_viewport`] |
//! | `shot`, `_visual_track`, `_active_url`, `_tab_lost_note` | [`shot::shot`], [`shot::visual_track`], [`shot::active_url`], [`shot::tab_lost_note`] |
//! | `decode` | [`decode::decode`] |
//! | `_safe_shot_path`, `_connected_components`, `diff` | [`diff::safe_shot_path`], [`diff::connected_components`], [`diff::diff`] |
//! | `align` | [`align::align`] |
//! | `screenshot` action (the input package) | [`shot::screenshot_action`], [`shot::ScreenshotAction`] |
//!
//! # Wiring
//!
//! [`register`] installs the four routes on a [`Router`]. The handlers find
//! what they need from other packages through [`CaptureLinks`], which the
//! control plane sets with [`link`]:
//!
//! - `index` ([`IndexSource`], the dom package): the selector map for `marks=1` and the
//!   default `clip_index` resolver.
//! - `resolver` ([`BoxResolver`]): the contract's `_resolve_target(index=N)` (the input package
//!   owns it; synthetic indices need it). Unset, [`EngineResolver`] handles
//!   engine indices exactly as `_resolve_target` does.
//! - `project_dir`: the contract's `PROJECT_DIR`, the second root `/diff` and
//!   `/align` accept files under (default: the process working directory).
//!
//! The handlers return `Result<Response, ActionError>`: an `Err` is a
//! Python exception escaping the handler, which the contract's `bounded_read`
//! turns into its 500 body after a `stop_loading`. [`register`] performs that
//! conversion with [`exception_response`] (same text as `bounded_read`);
//! The control package's `bounded_read` (timeout, 504, latency log) wraps the route around
//! it.

pub mod align;
pub mod blank;
pub mod canvas;
pub mod change;
pub mod decode;
pub mod diff;
pub mod drive;
pub mod hold;
pub mod img;
pub mod marks;
pub mod region;
pub mod rest;
pub mod shot;
pub mod still;

use super::daemon_state::DaemonState;
use super::dispatch::{handler, Request, Response, Router};
use super::error::BrowserError;
use super::session::Page;
use super::traits::{ActionError, IndexSource};
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

/// `_resolve_target(session, index=N)` as `/shot?clip_index=` and the
/// Set-of-Mark calibration use it: the element's true (unclamped) viewport
/// border box `[x, y, w, h]`. Scrolls the element into view first (a side
/// effect callers rely on).
pub trait BoxResolver: Send + Sync {
    fn resolve_index<'a>(&'a self, page: &'a Page, index: i64) -> BoxFuture<'a, Result<[f64; 4], ActionError>>;
}

/// What the capture handlers use from the other packages.
#[derive(Clone, Default)]
pub struct CaptureLinks {
    pub index: Option<Arc<dyn IndexSource>>,
    pub resolver: Option<Arc<dyn BoxResolver>>,
    /// `PROJECT_DIR`.
    pub project_dir: Option<PathBuf>,
}

impl CaptureLinks {
    /// The `_resolve_target` in effect: the linked one, else
    /// [`EngineResolver`] over the linked index.
    pub fn resolver(&self) -> Option<Arc<dyn BoxResolver>> {
        if let Some(r) = &self.resolver {
            return Some(r.clone());
        }
        self.index
            .clone()
            .map(|index| Arc::new(EngineResolver { index }) as Arc<dyn BoxResolver>)
    }

    /// `PROJECT_DIR`: the linked one, else the working directory.
    pub fn project_dir(&self) -> PathBuf {
        self.project_dir
            .clone()
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."))
    }
}

/// The package's own state in [`DaemonState::ext`].
#[derive(Default)]
pub struct CaptureState {
    links: RwLock<CaptureLinks>,
    /// The `screenshot` action's `_shot_seq['n']`.
    pub shot_seq: AtomicU64,
    /// `/shot`'s own count, and the files it still keeps.
    pub(crate) pictures: Mutex<(u64, VecDeque<PathBuf>)>,
    /// What stood where in the last ones, while it is being read.
    pub(crate) read: Mutex<VecDeque<(PathBuf, tokio::task::JoinHandle<Option<Read>>)>>,
}

/// What a page showed in a picture of it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Read {
    pub page: String,
    /// Its words, and where: x, y, width, height in the picture's pixels.
    pub words: Vec<(String, [f64; 4])>,
}

/// What stood in this picture, where it is known: once, when it was read.
pub async fn words_in(state: &DaemonState, picture: &std::path::Path) -> Option<Read> {
    let reading = {
        let cap = state.ext::<CaptureState>();
        let mut read = cap.read.lock().unwrap();
        let at = read.iter().position(|(p, _)| p == picture)?;
        read.remove(at)?.1
    };
    reading.await.ok()?
}

/// Set the links (the control package calls this when it composes the packages, and again
/// whenever a source changes).
pub fn link(state: &DaemonState, links: CaptureLinks) {
    *state.ext::<CaptureState>().links.write().unwrap() = links;
}

/// The current links.
pub fn links(state: &DaemonState) -> CaptureLinks {
    state.ext::<CaptureState>().links.read().unwrap().clone()
}

/// Install `GET /shot`, `/decode`, `/diff` and `/align`.
pub fn register(router: &mut Router) {
    router.set("GET", "/shot", handler(|st, req| guarded(st, req, shot::shot)));
    router.set("GET", "/decode", handler(|st, req| guarded(st, req, decode::decode)));
    router.set("GET", "/diff", handler(|st, req| guarded(st, req, diff::diff)));
    router.set("GET", "/align", handler(|st, req| guarded(st, req, align::align)));
}

async fn guarded<F, Fut>(st: Arc<DaemonState>, req: Request, f: F) -> Response
where
    F: FnOnce(Arc<DaemonState>, Request) -> Fut,
    Fut: Future<Output = Result<Response, ActionError>>,
{
    match f(st.clone(), req.clone()).await {
        Ok(r) => r,
        Err(e) => exception_response(&st, &req, &e).await,
    }
}

/// `bounded_read`'s answer to an exception escaping a handler: a best-effort
/// `stop_loading`, then 500 with the contract's text (and the dead-browser note
/// when the browser is gone).
pub async fn exception_response(state: &DaemonState, req: &Request, e: &ActionError) -> Response {
    best_effort_stop_loading(state).await;
    let error = e.to_string();
    let mut body = json!({
        "ok": false,
        "error": error,
        "message": format!(
            "{} {} failed: {}. A stop_loading was issued automatically in case the browser session was left in a bad state; retry now.",
            req.method, req.path, error
        ),
    });
    if e.type_name == "BrowserDead" {
        state.session.lock().unwrap().browser_dead = true;
        body["browser_dead"] = Value::Bool(true);
        body["message"] = Value::String(format!("{} {} failed: {}", req.method, req.path, DEAD_BROWSER_NOTE));
    }
    Response::json(500, body)
}

/// `_dead_browser_note` text.
pub const DEAD_BROWSER_NOTE: &str = "the browser behind this session is gone (Chrome exited or its CDP socket closed and reconnection failed): no action or read can succeed until the session is recreated -- POST /stop, then POST /start, then navigate again (page state is lost).";

/// `Page.stopLoading` then
/// `Runtime.terminateExecution` on the focused tab, 5 s each, errors ignored.
pub async fn best_effort_stop_loading(state: &DaemonState) {
    let Some(inst) = state.instance() else { return };
    let Ok(Ok(page)) = tokio::time::timeout(Duration::from_secs(5), inst.focused_page()).await else {
        return;
    };
    let five = Duration::from_secs(5);
    let _ = page.send_timeout("Page.stopLoading", Value::Null, five).await;
    let _ = page.send_timeout("Runtime.terminateExecution", Value::Null, five).await;
}

/// A [`BrowserError`] as the exception name the contract reports.
pub fn browser_exc(e: BrowserError) -> ActionError {
    if e.is_browser_dead() {
        ActionError::new("BrowserDead", e.to_string())
    } else if e.is_timeout() {
        ActionError::new("TimeoutError", e.to_string())
    } else {
        ActionError::new("Exception", e.to_string())
    }
}

/// The agent-focused tab (`get_or_create_cdp_session(focus=True)`).
pub async fn focused_page(state: &DaemonState) -> Result<Page, ActionError> {
    let inst = state.instance().ok_or_else(|| {
        ActionError::new(
            "AttributeError",
            "'NoneType' object has no attribute 'get_or_create_cdp_session'",
        )
    })?;
    inst.focused_page().await.map_err(browser_exc)
}

/// `_resolve_target` for engine indices ,
/// over an [`IndexSource`]. Synthetic indices (>= 100000) are resolved
/// through frames by the input package's `_frame_target`; link the input package's resolver for those.
pub struct EngineResolver {
    pub index: Arc<dyn IndexSource>,
}

impl BoxResolver for EngineResolver {
    fn resolve_index<'a>(&'a self, page: &'a Page, index: i64) -> BoxFuture<'a, Result<[f64; 4], ActionError>> {
        Box::pin(async move {
            let stale = || {
                ActionError::value(format!(
                    "stale index {index}: not in the current selector map. Call /state to refresh the index, then retry."
                ))
            };
            if index >= 0 && self.index.is_synthetic(index as u64) {
                if self.index.synthetic(index as u64).is_none() {
                    return Err(ActionError::value(format!(
                        "stale synthetic index {index}: cross-origin frames were re-indexed since that /state (or the frame is gone). Call /state to refresh -- do NOT just retry this same integer, since a fresh /state can reassign it to a DIFFERENT element. If the page re-renders too fast for /state to keep up, target the element directly instead: frame_id+selector, or an evaluate/`/js` click."
                    )));
                }
                return Err(ActionError::value(format!(
                    "synthetic index {index} is resolved through its frame by the input package's _frame_target, which is not linked"
                )));
            }
            // browser-use's selector map starts as `{}`, so "no /state yet"
            // reads as a stale index too.
            let node = u64::try_from(index)
                .ok()
                .and_then(|i| self.index.engine_node(i).ok())
                .ok_or_else(stale)?;
            // browser-use `cdp_client_for_node`: the node's session, else its
            // frame's, else its target's, else the focused page.
            let inst = page.instance();
            let sid = node
                .session_id
                .clone()
                .or_else(|| node.frame_id.as_deref().and_then(|f| inst.session_for_target(f)))
                .or_else(|| node.target_id.as_deref().and_then(|t| inst.session_for_target(t)))
                .unwrap_or_else(|| page.session_id().to_string());
            let cdp = page.cdp();
            let backend = json!({"backendNodeId": node.backend_node_id});
            let measured = async {
                cdp.send("DOM.scrollIntoViewIfNeeded", backend.clone(), Some(&sid))
                    .await?;
                cdp.send("DOM.getBoxModel", backend.clone(), Some(&sid)).await
            }
            .await;
            let model = match measured {
                Ok(m) => m,
                Err(e) => {
                    if node_connected(page, &sid, node.backend_node_id).await {
                        return Err(ActionError::value(format!(
                            "element for index {index} has no visible box (zero-size or display:none): it is present but not hittable — no re-index needed."
                        )));
                    }
                    return Err(ActionError::value(format!(
                        "element for index {index} is gone (detached since last /state): {e}. Call /state to re-index."
                    )));
                }
            };
            let q = quad(&model["model"]["border"]);
            let mut b = quad_box(&q);
            if b[2] <= 0.0 || b[3] <= 0.0 {
                return Err(ActionError::value(format!(
                    "element for index {index} has no visible box (zero-size): it is present but not hittable — no re-index needed."
                )));
            }
            if sid != page.session_id() {
                if let Some(fid) = node.target_id.clone().or_else(|| node.frame_id.clone()) {
                    let owner = async {
                        let o = page.send("DOM.getFrameOwner", json!({"frameId": fid})).await.ok()?;
                        let id = o.get("backendNodeId")?.clone();
                        page.send("DOM.getBoxModel", json!({"backendNodeId": id})).await.ok()
                    }
                    .await;
                    if let Some(m) = owner {
                        let fq = quad(&m["model"]["border"]);
                        if fq.len() >= 8 {
                            let fb = quad_box(&fq);
                            b[0] += fb[0];
                            b[1] += fb[1];
                        }
                    }
                }
            }
            // `_resolve_target` reads the viewport for its aim-point clamp.
            marks::main_viewport(page).await?;
            Ok(b)
        })
    }
}

async fn node_connected(page: &Page, sid: &str, backend_node_id: i64) -> bool {
    let cdp = page.cdp();
    let Ok(r) = cdp
        .send("DOM.resolveNode", json!({"backendNodeId": backend_node_id}), Some(sid))
        .await
    else {
        return false;
    };
    let Some(obj) = r.pointer("/object/objectId").and_then(Value::as_str) else {
        return false;
    };
    let Ok(v) = cdp
        .send(
            "Runtime.callFunctionOn",
            json!({"objectId": obj, "functionDeclaration": "function() { return this.isConnected; }", "returnByValue": true}),
            Some(sid),
        )
        .await
    else {
        return false;
    };
    v.pointer("/result/value").and_then(Value::as_bool).unwrap_or(false)
}

fn quad(v: &Value) -> Vec<f64> {
    v.as_array()
        .map(|a| a.iter().filter_map(Value::as_f64).collect())
        .unwrap_or_default()
}

/// `{x: min xs, y: min ys, w: max-min, h: max-min}` of a CDP quad.
fn quad_box(q: &[f64]) -> [f64; 4] {
    let xs = q.iter().step_by(2);
    let ys = q.iter().skip(1).step_by(2);
    let (x0, x1) = xs.fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), v| (a.min(*v), b.max(*v)));
    let (y0, y1) = ys.fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), v| (a.min(*v), b.max(*v)));
    if !x0.is_finite() || !y0.is_finite() {
        return [0.0; 4];
    }
    [x0, y0, x1 - x0, y1 - y0]
}

/// Python `float(s)` for a query string (`ValueError` is `None`).
pub fn py_float_parse(s: &str) -> Option<f64> {
    super::pyfmt::py_float(&Value::String(s.to_string()))
}

/// Python `int(s)` for a string: optional sign and whitespace, decimal
/// digits (with single `_` separators); anything else is a `ValueError`.
pub fn py_int_parse(s: &str) -> Option<i64> {
    let t = s.trim();
    let (neg, digits) = match t.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, t.strip_prefix('+').unwrap_or(t)),
    };
    if digits.is_empty() || digits.starts_with('_') || digits.ends_with('_') || digits.contains("__") {
        return None;
    }
    let cleaned = digits.replace('_', "");
    if !cleaned.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    // Python ints are unbounded; saturate (only reachable with absurd input).
    let v = cleaned.parse::<i64>().unwrap_or(i64::MAX);
    Some(if neg { -v } else { v })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_number_parsing() {
        assert_eq!(py_int_parse(" 24 "), Some(24));
        assert_eq!(py_int_parse("1_000"), Some(1000));
        assert_eq!(py_int_parse("-3"), Some(-3));
        assert_eq!(py_int_parse("24.5"), None);
        assert_eq!(py_int_parse(""), None);
        assert_eq!(py_int_parse("high"), None);
        assert_eq!(py_float_parse("2"), Some(2.0));
        assert_eq!(py_float_parse(" 1e1 "), Some(10.0));
        assert_eq!(py_float_parse("inf"), Some(f64::INFINITY));
        assert!(py_float_parse("nan").unwrap().is_nan());
        assert_eq!(py_float_parse("x"), None);
        assert_eq!(py_float_parse(""), None);
    }

    #[test]
    fn quad_box_is_min_max() {
        assert_eq!(
            quad_box(&[10.0, 20.0, 30.0, 20.0, 30.0, 45.0, 10.0, 45.0]),
            [10.0, 20.0, 20.0, 25.0]
        );
    }
}
