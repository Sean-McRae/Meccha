//! Shared pieces of the built-in actions: browser-use's exception shapes
//! (`BrowserError(message, long_term_memory, short_term_memory)` and plain
//! Python exceptions), `handle_browser_error`, node -> session resolution
//!, `get_element_coordinates`, `get_tabs`,
//! `get_click_description`, `highlight_interaction_element`
//! and bubus handler-timeout emulation.

use super::model::param_f64;
use super::registry::{py_strip, BROWSER_ERROR_LTM};
use crate::cdp::{CdpClient, CdpError};
use crate::dom::selector_map::DomState;
use crate::dom::tree::{DomNode, DomTree, NodeIdx};
use crate::error::BrowserError;
use crate::pyfmt::py_json;
use crate::session::{Page, TargetInfo};
use crate::traits::{ActionCtx, ActionError, ActionResult, EnhancedNode, IndexError};
use serde_json::{json, Map, Value};
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

// ---------------------------------------------------------------------------
// Exceptions

/// A Python exception raised inside a browser-use action or handler.
#[derive(Debug, Clone, PartialEq)]
pub enum BuError {
    /// `browser_use.browser.views.BrowserError`.
    Browser {
        message: String,
        long_term_memory: Option<String>,
        short_term_memory: Option<String>,
    },
    /// Any other exception: `type(e).__name__`, `str(e)`.
    Py { type_name: String, message: String },
}

pub type BuResult<T> = Result<T, BuError>;

impl BuError {
    pub fn browser(message: impl Into<String>) -> BuError {
        BuError::Browser {
            message: message.into(),
            long_term_memory: None,
            short_term_memory: None,
        }
    }
    pub fn browser_ltm(message: impl Into<String>, ltm: impl Into<String>) -> BuError {
        BuError::Browser {
            message: message.into(),
            long_term_memory: Some(ltm.into()),
            short_term_memory: None,
        }
    }
    pub fn py(type_name: &str, message: impl Into<String>) -> BuError {
        BuError::Py {
            type_name: type_name.to_string(),
            message: message.into(),
        }
    }
    pub fn exception(message: impl Into<String>) -> BuError {
        BuError::py("Exception", message)
    }
    pub fn value(message: impl Into<String>) -> BuError {
        BuError::py("ValueError", message)
    }
    pub fn runtime(message: impl Into<String>) -> BuError {
        BuError::py("RuntimeError", message)
    }
    pub fn timeout(message: impl Into<String>) -> BuError {
        BuError::py("TimeoutError", message)
    }

    /// `str(e)`.
    pub fn message(&self) -> &str {
        match self {
            BuError::Browser { message, .. } | BuError::Py { message, .. } => message,
        }
    }

    pub fn is_timeout(&self) -> bool {
        matches!(self, BuError::Py { type_name, .. } if type_name == "TimeoutError")
    }

    pub fn is_browser_error(&self) -> bool {
        matches!(self, BuError::Browser { .. })
    }

    /// What `Action::run` returns (see the registry's error contract).
    pub fn into_action_error(self) -> ActionError {
        match self {
            BuError::Browser {
                message,
                long_term_memory: Some(_),
                ..
            } => ActionError::new(BROWSER_ERROR_LTM, message),
            BuError::Browser { message, .. } => ActionError::new("BrowserError", message),
            BuError::Py { type_name, message } => ActionError::new(type_name, message),
        }
    }
}

impl std::fmt::Display for BuError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

impl From<CdpError> for BuError {
    fn from(e: CdpError) -> BuError {
        match e {
            CdpError::Timeout { .. } => BuError::timeout(e.to_string()),
            CdpError::Protocol { message, .. } => BuError::exception(message),
            CdpError::Closed(_) | CdpError::Refused(_) => BuError::exception(e.to_string()),
        }
    }
}

impl From<BrowserError> for BuError {
    fn from(e: BrowserError) -> BuError {
        match e {
            BrowserError::Cdp(c) => c.into(),
            BrowserError::Timeout(m) => BuError::timeout(m),
            other => BuError::exception(other.to_string()),
        }
    }
}

/// browser-use: tools.service.handle_browser_error
pub fn handle_browser_error(e: BuError) -> BuResult<ActionResult> {
    if let BuError::Browser {
        long_term_memory: Some(ltm),
        short_term_memory,
        ..
    } = &e
    {
        return Ok(match short_term_memory {
            Some(stm) => ActionResult {
                extracted_content: Some(stm.clone()),
                error: Some(ltm.clone()),
                ..Default::default()
            },
            None => ActionResult {
                error: Some(ltm.clone()),
                ..Default::default()
            },
        });
    }
    Err(e)
}

/// `ActionResult(error=msg)`.
pub fn error_result(msg: impl Into<String>) -> ActionResult {
    ActionResult {
        error: Some(msg.into()),
        ..Default::default()
    }
}

/// `ActionResult(extracted_content=msg, long_term_memory=ltm)`.
pub fn memory_result(content: impl Into<String>, ltm: impl Into<String>) -> ActionResult {
    ActionResult {
        extracted_content: Some(content.into()),
        long_term_memory: Some(ltm.into()),
        ..Default::default()
    }
}

/// Run a builtin body and convert its exception at the `Action::run`
/// boundary.
pub async fn run_bu<F>(f: F) -> Result<ActionResult, ActionError>
where
    F: Future<Output = BuResult<ActionResult>>,
{
    f.await.map_err(BuError::into_action_error)
}

// ---------------------------------------------------------------------------
// bubus emulation

/// bubus's handler timeout: the handler is cancelled and the awaiting
/// action sees `TimeoutError('Event handler ... timed out after {t}s')`.
pub async fn with_event_timeout<T, F>(event: &str, handler: &str, secs: f64, f: F) -> BuResult<T>
where
    F: Future<Output = BuResult<T>>,
{
    match tokio::time::timeout(Duration::from_secs_f64(secs), f).await {
        Ok(r) => r,
        Err(_) => Err(BuError::timeout(format!(
            "Event handler {handler}#{}(?\u{25b6} {event}#{} \u{1f3c3}) timed out after {}s",
            short_id(),
            short_id(),
            crate::pyfmt::py_float_str(secs)
        ))),
    }
}

fn short_id() -> String {
    format!("{:04x}", rand::random::<u16>())
}

// ---------------------------------------------------------------------------
// Params

pub fn p_str(p: &Map<String, Value>, k: &str) -> String {
    p.get(k).and_then(Value::as_str).unwrap_or_default().to_string()
}
pub fn p_opt_str(p: &Map<String, Value>, k: &str) -> Option<String> {
    p.get(k).and_then(Value::as_str).map(str::to_string)
}
pub fn p_bool(p: &Map<String, Value>, k: &str) -> bool {
    p.get(k).and_then(Value::as_bool).unwrap_or(false)
}
pub fn p_i64(p: &Map<String, Value>, k: &str) -> Option<i64> {
    p.get(k).and_then(|v| v.as_i64().or_else(|| v.as_u64().map(|u| u as i64)))
}
pub fn p_f64(p: &Map<String, Value>, k: &str) -> Option<f64> {
    param_f64(p, k)
}

// ---------------------------------------------------------------------------
// Sessions

/// A flattened CDP session (browser-use `CDPSession`).
#[derive(Clone)]
pub struct CdpSession {
    pub cdp: CdpClient,
    pub session_id: String,
    pub target_id: String,
}

impl CdpSession {
    pub fn of_page(page: &Page) -> CdpSession {
        CdpSession {
            cdp: page.cdp().clone(),
            session_id: page.session_id().to_string(),
            target_id: page.target_id().to_string(),
        }
    }

    pub async fn send(&self, method: &str, params: Value) -> Result<Value, CdpError> {
        self.cdp.send(method, params, Some(&self.session_id)).await
    }

    pub async fn send_timeout(&self, method: &str, params: Value, secs: f64) -> Result<Value, CdpError> {
        self.cdp
            .send_timeout(method, params, Some(&self.session_id), Duration::from_secs_f64(secs))
            .await
    }

    /// `DOM.resolveNode({backendNodeId})` -> objectId (`None` if absent).
    pub async fn resolve_node(&self, backend_node_id: i64) -> Result<Option<String>, CdpError> {
        let r = self
            .send("DOM.resolveNode", json!({"backendNodeId": backend_node_id}))
            .await?;
        Ok(r.pointer("/object/objectId").and_then(Value::as_str).map(str::to_string))
    }

    /// `Runtime.callFunctionOn` on an object; the raw CDP result.
    pub async fn call_on(
        &self,
        object_id: &str,
        declaration: &str,
        args: &[Value],
        return_by_value: bool,
    ) -> Result<Value, CdpError> {
        let mut params = json!({
            "functionDeclaration": declaration,
            "objectId": object_id,
        });
        if !args.is_empty() {
            params["arguments"] = Value::Array(args.iter().map(|v| json!({"value": v})).collect());
        }
        if return_by_value {
            params["returnByValue"] = Value::Bool(true);
        }
        self.send("Runtime.callFunctionOn", params).await
    }

    /// `result.value` of a `callFunctionOn(returnByValue)`.
    pub async fn call_value(
        &self,
        object_id: &str,
        declaration: &str,
        args: &[Value],
    ) -> Result<Value, CdpError> {
        let r = self.call_on(object_id, declaration, args, true).await?;
        Ok(r.pointer("/result/value").cloned().unwrap_or(Value::Null))
    }
}

/// browser-use `get_or_create_cdp_session()` / `(focus=True)`: the agent
/// focus target's session.
pub async fn focused_session(ctx: &ActionCtx) -> BuResult<(Page, CdpSession)> {
    let page = ctx.instance.focused_page().await?;
    let s = CdpSession::of_page(&page);
    Ok((page, s))
}

/// browser-use: BrowserSession.cdp_client_for_node
pub async fn session_for_node(ctx: &ActionCtx, node: &EnhancedNode) -> BuResult<CdpSession> {
    let reg = ctx.instance.registry();
    if let Some(sid) = node.session_id.as_deref() {
        if let Some(t) = reg.by_session(sid) {
            return Ok(CdpSession {
                cdp: ctx.instance.cdp().clone(),
                session_id: sid.to_string(),
                target_id: t.target_id,
            });
        }
    }
    if let Some(fid) = node.frame_id.as_deref() {
        // `cdp_client_for_frame`: the focused session unless the engine
        // follows cross-origin frames; then the frame's OOPIF target (whose
        // id is its frame id).
        if !ctx.state.browser.config().engine_cross_origin {
            return Ok(focused_session(ctx).await?.1);
        }
        if let Some(t) = reg.get(fid).filter(|t| t.kind == "iframe") {
            if let Some(sid) = t.session_id {
                return Ok(CdpSession {
                    cdp: ctx.instance.cdp().clone(),
                    session_id: sid,
                    target_id: t.target_id,
                });
            }
        }
    }
    if let Some(tid) = node.target_id.as_deref() {
        if let Some(sid) = ctx.instance.session_for_target(tid) {
            return Ok(CdpSession {
                cdp: ctx.instance.cdp().clone(),
                session_id: sid,
                target_id: tid.to_string(),
            });
        }
    }
    Ok(focused_session(ctx).await?.1)
}

/// browser-use: BrowserSession.get_element_by_index (None for a stale index)
pub fn element_by_index(ctx: &ActionCtx, index: i64) -> Option<EnhancedNode> {
    if index < 0 {
        return None;
    }
    match ctx.index.engine_node(index as u64) {
        Ok(n) => Some(n),
        Err(IndexError::NotAvailable(_)) | Err(IndexError::NoState) => None,
    }
}

/// browser-use: BrowserSession.get_selector_index: the node's index in the
/// cached selector map (the dom package `DomState`), keyed by `(session, backend id)`,
/// else its backend node id.
pub fn selector_index(ctx: &ActionCtx, node: &EnhancedNode) -> i64 {
    ctx.state
        .ext::<DomState>()
        .selector_index(node.session_id.as_deref(), node.backend_node_id) as i64
}

/// The `'Element index {i} not available ...'` text (`IndexError`'s).
pub fn not_available(index: i64) -> String {
    format!(
        "Element index {index} not available - page may have changed. Try refreshing browser state."
    )
}

/// A DOMRect.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

fn quad_rect(q: &[f64]) -> Option<Rect> {
    if q.len() < 8 {
        return None;
    }
    let xs = [q[0], q[2], q[4], q[6]];
    let ys = [q[1], q[3], q[5], q[7]];
    let min_x = xs.iter().cloned().fold(f64::INFINITY, f64::min);
    let max_x = xs.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    let min_y = ys.iter().cloned().fold(f64::INFINITY, f64::min);
    let max_y = ys.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    let (w, h) = (max_x - min_x, max_y - min_y);
    (w > 0.0 && h > 0.0).then_some(Rect {
        x: min_x,
        y: min_y,
        width: w,
        height: h,
    })
}

fn nums(v: Option<&Value>) -> Vec<f64> {
    v.and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_f64).collect())
        .unwrap_or_default()
}

/// browser-use: BrowserSession.get_element_coordinates
pub async fn element_coordinates(s: &CdpSession, backend_node_id: i64) -> Option<Rect> {
    let mut quads: Vec<Vec<f64>> = Vec::new();
    if let Ok(r) = s
        .send("DOM.getContentQuads", json!({"backendNodeId": backend_node_id}))
        .await
    {
        if let Some(a) = r.get("quads").and_then(Value::as_array) {
            quads = a.iter().map(|q| nums(Some(q))).collect();
        }
    }
    if quads.is_empty() {
        if let Ok(r) = s
            .send("DOM.getBoxModel", json!({"backendNodeId": backend_node_id}))
            .await
        {
            let c = nums(r.pointer("/model/content"));
            if c.len() >= 8 {
                quads = vec![c[..8].to_vec()];
            }
        }
    }
    if quads.is_empty() {
        if let Ok(Some(oid)) = s.resolve_node(backend_node_id).await {
            const RECT_JS: &str = "\n\t\t\t\t\t\t\tfunction() {\n\t\t\t\t\t\t\t\tconst rect = this.getBoundingClientRect();\n\t\t\t\t\t\t\t\treturn {\n\t\t\t\t\t\t\t\t\tx: rect.x,\n\t\t\t\t\t\t\t\t\ty: rect.y,\n\t\t\t\t\t\t\t\t\twidth: rect.width,\n\t\t\t\t\t\t\t\t\theight: rect.height\n\t\t\t\t\t\t\t\t};\n\t\t\t\t\t\t\t}\n\t\t\t\t\t\t\t";
            if let Ok(v) = s.call_value(&oid, RECT_JS, &[]).await {
                let g = |k: &str| v.get(k).and_then(Value::as_f64).unwrap_or(0.0);
                if g("width") > 0.0 && g("height") > 0.0 {
                    return Some(Rect {
                        x: g("x"),
                        y: g("y"),
                        width: g("width"),
                        height: g("height"),
                    });
                }
            }
        }
        return None;
    }
    quad_rect(&quads[0])
}

/// `Page.getLayoutMetrics().layoutViewport.client{Width,Height}`.
pub async fn layout_viewport(s: &CdpSession) -> Result<(f64, f64), CdpError> {
    let m = s.send("Page.getLayoutMetrics", Value::Null).await?;
    let w = m.pointer("/layoutViewport/clientWidth").and_then(Value::as_f64).unwrap_or(0.0);
    let h = m.pointer("/layoutViewport/clientHeight").and_then(Value::as_f64).unwrap_or(0.0);
    Ok((w, h))
}

// ---------------------------------------------------------------------------
// Tabs

/// The browser's page targets in SessionManager order (first attached
/// first), browser-use `get_all_page_targets()`.
pub fn page_targets(ctx: &ActionCtx) -> Vec<TargetInfo> {
    let mut pages: Vec<TargetInfo> = ctx
        .instance
        .registry()
        .snapshot_in_order()
        .into_iter()
        .filter(|t| (t.kind == "page" || t.kind == "tab") && ctx.instance.at_hand(t))
        .collect();
    // The session's engine order (the net package `TabOrder`, the one `/tabs` lists);
    // a tab it has not seen yet is the newest.
    if let Some(net) = crate::net::session_net(&ctx.state) {
        let ids = net.tabs.ids();
        pages.sort_by_key(|t| ids.iter().position(|x| *x == t.target_id).unwrap_or(usize::MAX));
    }
    pages
}

/// browser-use: utils.is_new_tab_page
pub fn is_new_tab_page(url: &str) -> bool {
    matches!(
        url,
        "about:blank"
            | "chrome://new-tab-page/"
            | "chrome://new-tab-page"
            | "chrome://newtab/"
            | "chrome://newtab"
    )
}

/// browser-use: BrowserSession.get_target_id_from_tab_id
pub fn target_id_from_tab_id(ctx: &ActionCtx, tab_id: &str) -> BuResult<String> {
    for t in ctx.instance.registry().snapshot_in_order() {
        if t.is_page() && t.target_id.ends_with(tab_id) && !t.crashed {
            return Ok(t.target_id);
        }
    }
    Err(BuError::value(format!("No TargetID found ending in tab_id=...{tab_id}")))
}

/// browser-use: BrowserSession.downloaded_files (kept by the net package's DownloadsWatchdog;
/// empty before the session's watchdogs start).
pub fn downloaded_files(ctx: &ActionCtx) -> Vec<String> {
    crate::net::session_net(&ctx.state)
        .map(|n| n.downloads.downloaded_files())
        .unwrap_or_default()
}

/// `Path(browser_profile.downloads_path).expanduser().resolve()`.
pub fn downloads_dir(ctx: &ActionCtx) -> PathBuf {
    match crate::net::session_net(&ctx.state) {
        Some(n) => n.downloads.dir().to_path_buf(),
        None => ctx.instance.downloads_dir(),
    }
}

/// browser-use `event_bus.dispatch(TabCreatedEvent(url='about:blank'))`
/// without `await`: the net package's watchdogs run in the background.
pub fn spawn_tab_created(ctx: &ActionCtx, target_id: &str) {
    let state = ctx.state.clone();
    let id = target_id.to_string();
    tokio::spawn(async move { crate::net::on_tab_created(&state, &id, "about:blank").await });
}

/// browser-use: BrowserSession.on_SwitchTabEvent — focus the tab (attaching if
/// needed) and activate it; `None` switches to the most recently opened tab
/// (or a new about:blank one).
pub async fn switch_tab(ctx: &ActionCtx, target_id: Option<&str>) -> BuResult<String> {
    let target_id = match target_id {
        Some(t) => t.to_string(),
        None => match page_targets(ctx).last() {
            Some(t) => t.target_id.clone(),
            None => {
                let p = ctx.instance.new_page(None).await?;
                ctx.instance.set_focus(p.target_id());
                // `self.event_bus.dispatch(TabCreatedEvent(...))`, not awaited.
                spawn_tab_created(ctx, p.target_id());
                return Ok(p.target_id().to_string());
            }
        },
    };
    let page = ctx.instance.page(&target_id).await?;
    ctx.instance.set_focus(&target_id);
    if ctx.instance.headless() {
        ctx.instance
            .cdp()
            .send("Target.activateTarget", json!({"targetId": target_id}), None)
            .await?;
    } else {
        page.bring_to_front().await?;
    }
    Ok(page.target_id().to_string())
}

// ---------------------------------------------------------------------------
// Node facts read from the live DOM

/// `node.get_all_children_text(max_depth)` over the live node: text-node
/// values of element descendants, `'\n'`-joined, stripped.
pub const CHILDREN_TEXT_JS: &str = "function(maxDepth) { const parts = []; const walk = (n, d) => { if (maxDepth !== -1 && d > maxDepth) return; if (n.nodeType === 3) { parts.push(n.nodeValue); } else if (n.nodeType === 1) { for (const c of n.childNodes) walk(c, d + 1); } }; walk(this, 0); return parts.join('\\n'); }";

/// The first direct `input[type=checkbox]` child of a label/span/div that is
/// hidden (computed opacity `0`, or not visible).
const HIDDEN_CHECKBOX_JS: &str = "function() { for (const c of this.children) { if (c.tagName && c.tagName.toLowerCase() === 'input' && c.getAttribute('type') === 'checkbox') { const cs = getComputedStyle(c); const r = c.getBoundingClientRect(); const visible = cs.display !== 'none' && cs.visibility !== 'hidden' && r.width > 0 && r.height > 0; if (cs.opacity === '0' || cs.opacity === '0.0' || !visible) { return c; } } } return null; }";

/// The AX `checked` property of a node, if the AX tree has it.
async fn ax_checked(s: &CdpSession, backend_node_id: Option<i64>, object_id: Option<&str>) -> Option<bool> {
    let mut params = json!({"fetchRelatives": false});
    if let Some(b) = backend_node_id {
        params["backendNodeId"] = json!(b);
    } else {
        params["objectId"] = json!(object_id?);
    }
    let r = s.send("Accessibility.getPartialAXTree", params).await.ok()?;
    let node = r.get("nodes")?.as_array()?.first()?;
    for p in node.get("properties")?.as_array()? {
        if p.get("name").and_then(Value::as_str) == Some("checked") {
            let v = p.pointer("/value/value");
            return Some(v == Some(&Value::Bool(true)) || v == Some(&json!("true")));
        }
    }
    None
}

/// browser-use: tools.utils.get_click_description
pub async fn click_description(ctx: &ActionCtx, s: &CdpSession, node: &EnhancedNode) -> String {
    if let Some((tree, i)) = dom_node(ctx, node) {
        return click_description_from_tree(&tree, i);
    }
    click_description_live(s, node).await
}

/// The enhanced DOM tree node behind `node` (the dom package's cached selector map),
/// when the action's node came from it.
pub fn dom_node(ctx: &ActionCtx, node: &EnhancedNode) -> Option<(Arc<DomTree>, NodeIdx)> {
    let dom = ctx.state.ext::<DomState>();
    let index = dom.selector_index(node.session_id.as_deref(), node.backend_node_id);
    let (tree, i) = dom.node_for_index(index)?;
    let n = tree.node(i);
    (n.backend_node_id == node.backend_node_id && n.session_id == node.session_id).then_some((tree, i))
}

/// `prop.value is True or prop.value == 'true'` over `ax_node.properties`
/// named `checked`; `None` without such a property.
fn ax_checked_prop(n: &DomNode) -> Option<bool> {
    let ax = n.ax_node.as_ref()?;
    let props = ax.properties.as_ref().filter(|p| !p.is_empty())?;
    let p = props.iter().find(|p| p.name == "checked")?;
    Some(p.value == Value::Bool(true) || p.value == json!("true"))
}

/// browser-use: tools.utils.get_click_description over the enhanced DOM tree.
pub fn click_description_from_tree(tree: &DomTree, i: NodeIdx) -> String {
    let node = tree.node(i);
    let mut parts: Vec<String> = vec![node.tag.clone()];
    let attr = |n: &DomNode, k: &str| n.attr(k).filter(|v| !v.is_empty()).map(str::to_string);
    let state = |checked: bool| format!("checkbox-state={}", if checked { "checked" } else { "unchecked" });
    if node.tag == "input" {
        if let Some(t) = attr(node, "type") {
            parts.push(format!("type={t}"));
            if t == "checkbox" {
                let mut checked = matches!(
                    node.attr("checked").unwrap_or("false").to_lowercase().as_str(),
                    "true" | "checked" | ""
                );
                if let Some(c) = ax_checked_prop(node) {
                    checked = c;
                }
                parts.push(state(checked));
            }
        }
    }
    if let Some(role) = attr(node, "role") {
        parts.push(format!("role={role}"));
        if role == "checkbox" {
            let mut checked = matches!(
                node.attr("aria-checked").unwrap_or("false").to_lowercase().as_str(),
                "true" | "checked"
            );
            if let Some(c) = ax_checked_prop(node) {
                checked = c;
            }
            parts.push(state(checked));
        }
    }
    if matches!(node.tag.as_str(), "label" | "span" | "div") && !parts.join(" ").contains("type=") {
        for &c in tree.children(i) {
            let child = tree.node(c);
            if child.tag == "input" && child.attr("type") == Some("checkbox") {
                let opacity = child
                    .snapshot
                    .as_ref()
                    .and_then(|sn| sn.computed_styles.as_ref())
                    .filter(|cs| !cs.is_empty())
                    .map(|cs| cs.get("opacity").map(String::as_str).unwrap_or("1").to_string());
                let is_hidden = matches!(opacity.as_deref(), Some("0") | Some("0.0"));
                if is_hidden || child.is_visible != Some(true) {
                    let mut checked = matches!(
                        child.attr("checked").unwrap_or("false").to_lowercase().as_str(),
                        "true" | "checked" | ""
                    );
                    if let Some(c) = ax_checked_prop(child) {
                        checked = c;
                    }
                    parts.push(state(checked));
                    break;
                }
            }
        }
    }
    let text = py_strip(&tree.get_all_children_text(i)).to_string();
    if !text.is_empty() {
        let n = text.chars().count();
        let short: String = text.chars().take(30).collect();
        parts.push(format!("\"{}{}\"", short, if n > 30 { "..." } else { "" }));
    }
    for a in ["id", "name", "aria-label"] {
        if let Some(v) = attr(node, a) {
            parts.push(format!("{a}={}", v.chars().take(20).collect::<String>()));
        }
    }
    parts.join(" ")
}

/// get_click_description for a node no enhanced tree backs (an index from
/// elsewhere): the same rules over the live DOM and AX tree.
async fn click_description_live(s: &CdpSession, node: &EnhancedNode) -> String {
    let mut parts: Vec<String> = vec![node.tag.clone()];
    let attr = |k: &str| node.attr(k).filter(|v| !v.is_empty());
    if node.tag == "input" {
        if let Some(t) = attr("type") {
            parts.push(format!("type={t}"));
            if t == "checkbox" {
                let mut checked = matches!(
                    node.attr("checked").unwrap_or("false").to_lowercase().as_str(),
                    "true" | "checked" | ""
                );
                if let Some(ax) = ax_checked(s, Some(node.backend_node_id), None).await {
                    checked = ax;
                }
                parts.push(format!("checkbox-state={}", if checked { "checked" } else { "unchecked" }));
            }
        }
    }
    if let Some(role) = attr("role") {
        parts.push(format!("role={role}"));
        if role == "checkbox" {
            let mut checked = matches!(
                node.attr("aria-checked").unwrap_or("false").to_lowercase().as_str(),
                "true" | "checked"
            );
            if let Some(ax) = ax_checked(s, Some(node.backend_node_id), None).await {
                checked = ax;
            }
            parts.push(format!("checkbox-state={}", if checked { "checked" } else { "unchecked" }));
        }
    }
    let object_id = s.resolve_node(node.backend_node_id).await.ok().flatten();
    if matches!(node.tag.as_str(), "label" | "span" | "div") && !parts.join(" ").contains("type=") {
        if let Some(oid) = &object_id {
            if let Ok(r) = s.call_on(oid, HIDDEN_CHECKBOX_JS, &[], false).await {
                if let Some(child) = r.pointer("/result/objectId").and_then(Value::as_str) {
                    let attr_checked = s
                        .call_value(child, "function() { return this.getAttribute('checked'); }", &[])
                        .await
                        .ok();
                    let mut checked = match attr_checked {
                        Some(Value::String(a)) => matches!(a.to_lowercase().as_str(), "true" | "checked" | ""),
                        _ => false,
                    };
                    if let Some(ax) = ax_checked(s, None, Some(child)).await {
                        checked = ax;
                    }
                    parts.push(format!("checkbox-state={}", if checked { "checked" } else { "unchecked" }));
                }
            }
        }
    }
    let text = match &object_id {
        Some(oid) => s
            .call_value(oid, CHILDREN_TEXT_JS, &[json!(-1)])
            .await
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default(),
        None => String::new(),
    };
    let text = py_strip(&text);
    if !text.is_empty() {
        let n = text.chars().count();
        let short: String = text.chars().take(30).collect();
        parts.push(format!("\"{}{}\"", short, if n > 30 { "..." } else { "" }));
    }
    for a in ["id", "name", "aria-label"] {
        if let Some(v) = attr(a) {
            parts.push(format!("{a}={}", v.chars().take(20).collect::<String>()));
        }
    }
    parts.join(" ")
}

/// browser-use: BrowserSession.highlight_interaction_element — fire and forget.
/// Where the cursor shows what is being used, nothing is put into the page.
pub fn spawn_highlight(s: CdpSession, backend_node_id: i64) {
    if s.cdp.cursor().is_some() {
        return;
    }
    tokio::spawn(async move {
        let Some(rect) = element_coordinates(&s, backend_node_id).await else {
            return;
        };
        let rect_json = py_json(&json!({
            "x": rect.x, "y": rect.y, "width": rect.width, "height": rect.height
        }));
        let script = super::js::HIGHLIGHT_INTERACTION
            .replace("__JSON_DUMPS_RECT__", &rect_json)
            .replace("__JSON_DUMPS_COLOR__", &py_json(&json!("rgb(255, 127, 39)")))
            .replace("__DURATION_MS__", "1000");
        let _ = s
            .send(
                "Runtime.evaluate",
                json!({"expression": script, "returnByValue": true}),
            )
            .await;
    });
}

/// `{n:,}`: thousands separators.
pub fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thousands_like_python() {
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(1000), "1,000");
        assert_eq!(thousands(1234567), "1,234,567");
    }

    #[test]
    fn handle_browser_error_shapes() {
        let r = handle_browser_error(BuError::browser_ltm("m", "l")).unwrap();
        assert_eq!(r.error.as_deref(), Some("l"));
        assert!(r.extracted_content.is_none());
        assert!(handle_browser_error(BuError::browser("m")).is_err());
    }
}
