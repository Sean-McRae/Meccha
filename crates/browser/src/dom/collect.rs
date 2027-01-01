//! The CDP calls that collect one target's trees (browser-use `DomService._get_all_trees`) and the frame hierarchy used for
//! the cross-origin iframe fan-out (`BrowserSession.get_all_frames`).

use super::snapshot::REQUIRED_COMPUTED_STYLES;
use crate::cdp::{CdpClient, CdpError};
use crate::session::{BrowserInstance, TargetInfo};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::time::Duration;

/// browser-use `_MAX_JS_CLICK_LISTENER_ELEMENTS`.
pub const MAX_JS_CLICK_LISTENER_ELEMENTS: usize = 100;
/// browser-use `_DESCRIBE_NODE_BATCH_SIZE`.
pub const DESCRIBE_NODE_BATCH_SIZE: usize = 20;
/// browser-use `_JS_CLICK_LISTENER_OVERFLOW`.
pub const JS_CLICK_LISTENER_OVERFLOW: &str = "__browser_use_too_many_click_listeners__";
/// The parallel CDP calls' first window, then the retry window.
pub const CDP_PARALLEL_TIMEOUT: Duration = Duration::from_secs(10);
pub const CDP_RETRY_TIMEOUT: Duration = Duration::from_secs(2);
/// A frame that has not said by then what it is does not answer.
pub const FRAME_ANSWERS: Duration = Duration::from_millis(1_500);

/// browser-use's JS click-listener probe (`%d` -> 100, `%r` -> the sentinel
/// as a single-quoted JS string).
pub fn js_click_listener_expression() -> String {
    format!(
        r#"
					(() => {{
						// getEventListeners is only available in DevTools context via includeCommandLineAPI
						if (typeof getEventListeners !== 'function') {{
							return null;
						}}

						const allElements = document.querySelectorAll('*');
						// Skip on heavy pages — listener detection is too expensive
						if (allElements.length > 10000) {{
							return null;
						}}
						const elementsWithListeners = [];

						for (const el of allElements) {{
							try {{
								const listeners = getEventListeners(el);
								// Check for click-related event listeners
								if (listeners.click || listeners.mousedown || listeners.mouseup || listeners.pointerdown || listeners.pointerup) {{
									elementsWithListeners.push(el);
									if (elementsWithListeners.length > {max}) {{
										return '{sentinel}';
									}}
								}}
							}} catch (e) {{
								// Ignore errors for individual elements (e.g., cross-origin)
							}}
						}}

						return elementsWithListeners;
					}})()
					"#,
        max = MAX_JS_CLICK_LISTENER_ELEMENTS,
        sentinel = JS_CLICK_LISTENER_OVERFLOW
    )
}

/// browser-use `TargetAllTrees`.
#[derive(Debug, Clone)]
pub struct TargetAllTrees {
    pub snapshot: Value,
    pub dom_tree: Value,
    pub ax_tree: Value,
    pub device_pixel_ratio: f64,
    pub js_click_listener_backend_ids: HashSet<i64>,
    /// Frames of the page's own site that were more than are read.
    pub left_out: usize,
}

/// A failed collection (browser-use raises; the watchdog turns any DOM build
/// failure into the empty DOM text).
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error("{0}")]
pub struct CollectError(pub String);

/// browser-use `DomService._get_viewport_ratio`. Never fails: any
/// error gives 1.0.
pub async fn get_viewport_ratio(cdp: &CdpClient, sid: &str) -> f64 {
    let Ok(metrics) = cdp.send("Page.getLayoutMetrics", Value::Null, Some(sid)).await else {
        return 1.0;
    };
    let get = |obj: &str, key: &str| metrics.get(obj).and_then(|o| o.get(key)).and_then(Value::as_f64);
    let width = get("cssVisualViewport", "clientWidth")
        .or_else(|| get("cssLayoutViewport", "clientWidth"))
        .unwrap_or(1920.0);
    let device_width = get("visualViewport", "clientWidth").unwrap_or(width);
    let css_width = get("cssVisualViewport", "clientWidth").unwrap_or(width);
    if css_width > 0.0 {
        device_width / css_width
    } else {
        1.0
    }
}

fn collect_frame_ids(node: &Value, out: &mut Vec<String>) {
    if let Some(id) = node.get("frame").and_then(|f| f.get("id")).and_then(Value::as_str) {
        out.push(id.to_string());
    }
    for child in node.get("childFrames").and_then(Value::as_array).into_iter().flatten() {
        collect_frame_ids(child, out);
    }
}

/// browser-use `DomService._get_ax_tree_for_all_frames`: the AX trees
/// of the target's root frame and every same-process child frame (pre-order),
/// merged root first. A failed child frame is skipped; a failed root raises.
pub async fn get_ax_tree_for_all_frames(cdp: &CdpClient, sid: &str) -> Result<Value, CdpError> {
    let tree = cdp.send("Page.getFrameTree", Value::Null, Some(sid)).await?;
    let mut ids = Vec::new();
    if let Some(ft) = tree.get("frameTree") {
        collect_frame_ids(ft, &mut ids);
    }
    let requests = ids.iter().map(|id| {
        cdp.send("Accessibility.getFullAXTree", json!({ "frameId": id }), Some(sid))
    });
    let results = futures_util::future::join_all(requests).await;
    let mut it = results.into_iter();
    // Moved, not copied: on a page of a few thousand elements the trees are
    // several megabytes.
    let nodes = |mut r: Value| match r.get_mut("nodes").map(Value::take) {
        Some(Value::Array(a)) => a,
        _ => Vec::new(),
    };
    let root = match it.next() {
        Some(r) => r?,
        None => {
            return Err(CdpError::Protocol {
                method: "Page.getFrameTree".into(),
                code: 0,
                message: "frame tree has no root frame".into(),
                data: None,
            })
        }
    };
    let mut merged = nodes(root);
    for r in it.flatten() {
        merged.extend(nodes(r));
    }
    Ok(json!({ "nodes": merged }))
}

/// The JS click-listener set of the target's main document (browser-use
/// step 3 of `_get_all_trees`). Any failure gives an empty set.
pub async fn js_click_listener_backend_ids(cdp: &CdpClient, sid: &str) -> HashSet<i64> {
    let mut ids = HashSet::new();
    let Ok(r) = cdp
        .send(
            "Runtime.evaluate",
            json!({
                "expression": js_click_listener_expression(),
                "includeCommandLineAPI": true,
                "returnByValue": false,
            }),
            Some(sid),
        )
        .await
    else {
        return ids;
    };
    let Some(object_id) = r
        .get("result")
        .and_then(|x| x.get("objectId"))
        .and_then(Value::as_str)
        .map(str::to_string)
    else {
        return ids;
    };
    let Ok(props) = cdp
        .send(
            "Runtime.getProperties",
            json!({"objectId": object_id, "ownProperties": true}),
            Some(sid),
        )
        .await
    else {
        return ids;
    };
    let element_object_ids: Vec<String> = props
        .get("result")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|p| {
            p.get("name")
                .and_then(Value::as_str)
                .is_some_and(super::py::isdigit)
        })
        .filter_map(|p| p.get("value").and_then(|v| v.get("objectId")).and_then(Value::as_str))
        .map(str::to_string)
        .collect();
    for batch in element_object_ids.chunks(DESCRIBE_NODE_BATCH_SIZE) {
        let found = futures_util::future::join_all(batch.iter().map(|oid| async move {
            cdp.send("DOM.describeNode", json!({ "objectId": oid }), Some(sid))
                .await
                .ok()
                .and_then(|n| n.get("node").and_then(|n| n.get("backendNodeId")).and_then(Value::as_i64))
        }))
        .await;
        ids.extend(found.into_iter().flatten());
    }
    let _ = cdp
        .send("Runtime.releaseObject", json!({ "objectId": object_id }), Some(sid))
        .await;
    ids
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Key {
    Snapshot,
    DomTree,
    AxTree,
    Dpr,
}

async fn run_key(cdp: CdpClient, sid: String, key: Key) -> Result<Value, CdpError> {
    match key {
        Key::Snapshot => {
            cdp.send(
                "DOMSnapshot.captureSnapshot",
                json!({
                    "computedStyles": REQUIRED_COMPUTED_STYLES,
                    "includePaintOrder": true,
                    "includeDOMRects": true,
                    "includeBlendedBackgroundColors": false,
                    "includeTextColorOpacities": false,
                }),
                Some(&sid),
            )
            .await
        }
        Key::DomTree => {
            cdp.send("DOM.getDocument", json!({"depth": -1, "pierce": true}), Some(&sid))
                .await
        }
        Key::AxTree => get_ax_tree_for_all_frames(&cdp, &sid).await,
        Key::Dpr => Ok(json!(get_viewport_ratio(&cdp, &sid).await)),
    }
}

/// browser-use `DomService._get_all_trees(target_id)`, on the
/// target's own flat session `sid`.
pub async fn get_all_trees(cdp: &CdpClient, sid: &str, max_iframes: usize) -> Result<TargetAllTrees, CollectError> {
    // 1. readyState (result ignored, errors swallowed).
    let _ = cdp
        .send("Runtime.evaluate", json!({"expression": "document.readyState"}), Some(sid))
        .await;
    // 2. browser-use reads same-origin iframe scroll positions here and only
    // logs them; skipped (no effect on any output).
    // 3. JS click listeners.
    let js_ids = js_click_listener_backend_ids(cdp, sid).await;

    // 4. The four requests in parallel, 10 s, then one 2 s retry of the
    // stragglers.
    let keys = [Key::Snapshot, Key::DomTree, Key::AxTree, Key::Dpr];
    let spawn = |k: Key| tokio::spawn(run_key(cdp.clone(), sid.to_string(), k));
    let mut handles: Vec<_> = keys.iter().map(|&k| spawn(k)).collect();
    let mut results: Vec<Option<Result<Value, CdpError>>> = vec![None, None, None, None];
    let deadline = tokio::time::Instant::now() + CDP_PARALLEL_TIMEOUT;
    for (i, h) in handles.iter_mut().enumerate() {
        if let Ok(joined) = tokio::time::timeout_at(deadline, h).await {
            results[i] = Some(joined.unwrap_or_else(|e| {
                Err(CdpError::Closed(format!("collection task failed: {e}")))
            }));
        }
    }
    if results.iter().any(Option::is_none) {
        for (i, h) in handles.iter().enumerate() {
            if results[i].is_none() {
                h.abort();
            }
        }
        let mut retry: Vec<(usize, tokio::task::JoinHandle<Result<Value, CdpError>>)> = Vec::new();
        for (i, k) in keys.iter().enumerate() {
            if results[i].is_none() {
                retry.push((i, spawn(*k)));
            }
        }
        let deadline = tokio::time::Instant::now() + CDP_RETRY_TIMEOUT;
        for (i, h) in retry.iter_mut() {
            match tokio::time::timeout_at(deadline, &mut *h).await {
                Ok(joined) => {
                    results[*i] = Some(joined.unwrap_or_else(|e| {
                        Err(CdpError::Closed(format!("collection task failed: {e}")))
                    }))
                }
                Err(_) => h.abort(),
            }
        }
    }
    let mut failed = Vec::new();
    let mut take = |i: usize, name: &str| -> Option<Value> {
        match results[i].take() {
            Some(Ok(v)) => Some(v),
            _ => {
                if name == "ax_tree" {
                    Some(json!({"nodes": []}))
                } else {
                    failed.push(name.to_string());
                    None
                }
            }
        }
    };
    let snapshot = take(0, "snapshot");
    let dom_tree = take(1, "dom_tree");
    let ax_tree = take(2, "ax_tree");
    let dpr = take(3, "device_pixel_ratio");
    if !failed.is_empty() {
        return Err(CollectError(format!(
            "CDP requests failed or timed out: {}",
            failed.join(", ")
        )));
    }
    let mut snapshot = snapshot.unwrap_or(Value::Null);
    // 5. Cap the snapshot documents.
    let mut left_out = 0;
    if let Some(docs) = snapshot.get_mut("documents").and_then(Value::as_array_mut) {
        left_out = docs.len().saturating_sub(max_iframes);
        docs.truncate(max_iframes);
    }
    Ok(TargetAllTrees {
        snapshot,
        dom_tree: dom_tree.unwrap_or(Value::Null),
        ax_tree: ax_tree.unwrap_or_else(|| json!({"nodes": []})),
        device_pixel_ratio: dpr.and_then(|v| v.as_f64()).unwrap_or(1.0),
        js_click_listener_backend_ids: js_ids,
        left_out,
    })
}

/// browser-use `is_new_tab_page`.
pub fn is_new_tab_page(url: &str) -> bool {
    matches!(
        url,
        "about:blank" | "chrome://new-tab-page/" | "chrome://new-tab-page" | "chrome://newtab/" | "chrome://newtab"
    )
}

/// browser-use `BrowserSession._is_valid_target` (the flags
/// `get_all_frames` uses: http, about and pages on; iframes and chrome-error
/// pages only with cross-origin support; workers, chrome:// and extensions
/// off).
pub fn is_valid_target(t: &TargetInfo, include_iframes: bool, include_chrome_error: bool) -> bool {
    let url = t.url.as_str();
    let mut url_allowed = is_new_tab_page(url)
        || (url.starts_with("chrome-error://") && include_chrome_error)
        || url == "about:blank"
        || url.starts_with("http://")
        || url.starts_with("https://")
        // One that may not be opened never gets this far (`net::files`).
        || url.starts_with("file://");
    let mut type_allowed = false;
    if matches!(t.kind.as_str(), "page" | "tab") {
        type_allowed = true;
    }
    if matches!(t.kind.as_str(), "iframe" | "webview") && include_iframes {
        type_allowed = true;
        if url.is_empty() {
            url_allowed = true;
        }
    }
    url_allowed && type_allowed
}

/// One `all_frames` entry (the fields the OOPIF fan-out reads).
#[derive(Debug, Clone, PartialEq)]
pub struct FrameInfo {
    pub frame_id: String,
    pub url: String,
    pub parent_frame_id: Option<String>,
    /// The target whose session can reach the frame (the OOPIF's own target
    /// for a site-isolated frame).
    pub frame_target_id: String,
    pub is_cross_origin: bool,
}

/// browser-use `get_all_frames`'s nested `process_frame_tree`.
#[allow(clippy::too_many_arguments)] // mirrors browser-use's closure
fn process_frame_tree(
    node: &Value,
    parent_frame_id: Option<&str>,
    target: &TargetInfo,
    include_cross_origin: bool,
    all: &mut indexmap::IndexMap<String, FrameInfo>,
) {
    let Some(frame) = node.get("frame") else {
        return;
    };
    let Some(id) = frame.get("id").and_then(Value::as_str) else {
        return;
    };
    let parent = frame
        .get("parentId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or(parent_frame_id)
        .map(str::to_string);
    let mut is_cross_origin = frame
        .get("crossOriginIsolatedContextType")
        .and_then(Value::as_str)
        .is_some_and(|t| !t.is_empty() && t != "NotIsolated");
    if target.kind == "iframe" {
        is_cross_origin = true;
    }
    if !include_cross_origin && is_cross_origin {
        return;
    }
    let info = FrameInfo {
        frame_id: id.to_string(),
        url: frame.get("url").and_then(Value::as_str).unwrap_or("").to_string(),
        parent_frame_id: parent,
        frame_target_id: target.target_id.clone(),
        is_cross_origin,
    };
    match all.get_mut(id) {
        Some(existing) => {
            if target.kind == "iframe" {
                existing.frame_target_id = target.target_id.clone();
                existing.is_cross_origin = true;
            }
        }
        None => {
            all.insert(id.to_string(), info);
        }
    }
    if include_cross_origin || !is_cross_origin {
        for child in node.get("childFrames").and_then(Value::as_array).into_iter().flatten() {
            process_frame_tree(child, Some(id), target, include_cross_origin, all);
        }
    }
}

/// browser-use `BrowserSession.get_all_frames()`: frame id -> frame
/// info over every known target (pages, plus iframe targets with
/// cross-origin support), each target's `Page.getFrameTree` on its own
/// session. browser-use's second pass (`_populate_frame_metadata`: owner
/// backend ids via `DOM.getFrameOwner`) feeds nothing the index reads and
/// is not run.
pub async fn get_all_frames(
    inst: &BrowserInstance,
    focus_target: Option<&str>,
    include_cross_origin: bool,
) -> indexmap::IndexMap<String, FrameInfo> {
    let mut all = indexmap::IndexMap::new();
    let targets: Vec<TargetInfo> = inst
        .targets()
        .into_iter()
        .filter(|t| is_valid_target(t, include_cross_origin, include_cross_origin))
        .collect();
    // All at once, and one that hangs does not hold up the others.
    let mut asked = Vec::new();
    for target in &targets {
        if !include_cross_origin && target.kind == "iframe" {
            continue;
        }
        let sid = if include_cross_origin {
            inst.session_for_target(&target.target_id)
        } else {
            if focus_target.is_some_and(|f| f != target.target_id) {
                continue;
            }
            focus_target.and_then(|f| inst.session_for_target(f))
        };
        let Some(sid) = sid else {
            continue;
        };
        asked.push(async move { (target, inst.cdp().send_timeout("Page.getFrameTree", Value::Null, Some(&sid), FRAME_ANSWERS).await) });
    }
    for (target, tree) in futures_util::future::join_all(asked).await {
        if let Some(ft) = tree.as_ref().ok().and_then(|t| t.get("frameTree")) {
            process_frame_tree(ft, None, target, include_cross_origin, &mut all);
        }
    }
    all
}

/// `{frame_id: url}` convenience for tests and diagnostics.
pub fn frame_urls(all: &indexmap::IndexMap<String, FrameInfo>) -> HashMap<String, String> {
    all.iter().map(|(k, v)| (k.clone(), v.url.clone())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listener_probe_interpolates_like_python_percent_format() {
        let js = js_click_listener_expression();
        assert!(js.contains("if (elementsWithListeners.length > 100) {"));
        assert!(js.contains("return '__browser_use_too_many_click_listeners__';"));
        assert!(js.contains("if (allElements.length > 10000) {"));
    }

    fn target(id: &str, kind: &str, url: &str) -> TargetInfo {
        TargetInfo {
            target_id: id.into(),
            kind: kind.into(),
            url: url.into(),
            title: String::new(),
            opener_id: None,
            browser_context_id: None,
            session_id: None,
            parent_session_id: None,
            ready: true,
            crashed: false,
            listed: true,
        }
    }

    #[test]
    fn valid_targets_follow_browser_use_flags() {
        let t = |kind: &str, url: &str| target("T", kind, url);
        assert!(is_valid_target(&t("page", "https://a.test/"), false, false));
        assert!(is_valid_target(&t("page", "about:blank"), false, false));
        assert!(!is_valid_target(&t("page", "chrome://settings"), true, true));
        assert!(!is_valid_target(&t("iframe", "https://b.test/"), false, false));
        assert!(is_valid_target(&t("iframe", "https://b.test/"), true, true));
        assert!(is_valid_target(&t("iframe", ""), true, true));
        assert!(is_valid_target(&t("page", "chrome-error://chromewebdata/"), true, true));
        assert!(!is_valid_target(&t("worker", "https://a.test/w.js"), true, true));
    }

    #[test]
    fn frame_tree_marks_iframe_targets_cross_origin() {
        let page = target("P", "page", "http://a/");
        let oopif = target("F", "iframe", "http://b/");
        let mut all = indexmap::IndexMap::new();
        let tree = json!({"frame": {"id": "P", "url": "http://a/"},
                          "childFrames": [{"frame": {"id": "S", "parentId": "P", "url": "http://a/s"}}]});
        process_frame_tree(&tree, None, &page, true, &mut all);
        process_frame_tree(&json!({"frame": {"id": "F", "url": "http://b/"}}), None, &oopif, true, &mut all);
        assert_eq!(all["S"].parent_frame_id.as_deref(), Some("P"));
        assert_eq!(all["S"].frame_target_id, "P");
        assert_eq!(all["F"].frame_target_id, "F");
        assert!(all["F"].is_cross_origin);
    }
}
