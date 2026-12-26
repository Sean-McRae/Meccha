//! `upload_file` with `find_file_input_near_element`,
//! the scroll-position fallback and `on_UploadFileEvent`.

use super::click::is_file_input;
use super::{bu_action, spec};
use crate::actions::common::{
    dom_node, downloaded_files, focused_session, selector_index, session_for_node, spawn_highlight, with_event_timeout, BuError,
    BuResult, CdpSession,
};
use crate::actions::fs::with_fs;
use crate::dom::selector_map::enhanced_node;
use crate::dom::tree::{DomNode, DomTree, NodeIdx};
use crate::net;
use crate::actions::model::{Field, ParamModel, Ty};
use crate::pyfmt::py_repr_str;
use crate::traits::{ActionCtx, ActionResult, EnhancedNode, ParamKind, ParamSpec};
use serde_json::{json, Map, Value};

const PARAMS: &[ParamSpec] = &[
    spec("index", ParamKind::Int, false, None, ""),
    spec("path", ParamKind::Str, false, None, ""),
];

/// browser-use: UploadFileAction
pub fn model() -> ParamModel {
    ParamModel::type1(
        "UploadFileAction",
        vec![Field::required("index", Ty::Int), Field::required("path", Ty::Str)],
    )
}

bu_action!(UploadFile, "upload_file", "", PARAMS, false, upload_file);

/// browser-use `find_file_input_near_element(node, max_height=3,
/// max_descendant_depth=3)` over the live DOM: the node, its descendants
/// (3 deep) and its siblings' subtrees, walking up 3 parents.
const FIND_FILE_INPUT_JS: &str = "function() { const isFile = (n) => n && n.nodeType === 1 && n.nodeName.toUpperCase() === 'INPUT' && (n.getAttribute('type') || '').toLowerCase() === 'file'; const find = (n, depth) => { if (depth < 0) return null; if (isFile(n)) return n; for (const c of n.childNodes) { const r = find(c, depth - 1); if (r) return r; } return null; }; let cur = this; for (let i = 0; i < 4; i++) { if (!cur) break; if (isFile(cur)) return cur; const r = find(cur, 3); if (r) return r; const parent = cur.parentNode; if (parent) { for (const s of parent.childNodes) { if (s === cur) continue; if (isFile(s)) return s; const r2 = find(s, 3); if (r2) return r2; } } cur = parent; } return null; }";

/// A node for a live element found by JS, in the same document as `near`.
async fn node_from_object(s: &CdpSession, object_id: &str, near: &EnhancedNode) -> Option<EnhancedNode> {
    let d = s.send("DOM.describeNode", json!({"objectId": object_id})).await.ok()?;
    let n = d.get("node")?;
    let attrs = n.get("attributes").and_then(Value::as_array).cloned().unwrap_or_default();
    let attributes = attrs
        .chunks(2)
        .map(|p| {
            (
                p[0].as_str().unwrap_or_default().to_string(),
                p.get(1).and_then(Value::as_str).unwrap_or_default().to_string(),
            )
        })
        .collect();
    Some(EnhancedNode {
        node_id: n.get("nodeId").and_then(Value::as_i64).unwrap_or(0),
        backend_node_id: n.get("backendNodeId").and_then(Value::as_i64)?,
        node_type: n.get("nodeType").and_then(Value::as_i64).unwrap_or(1),
        tag: n.get("nodeName").and_then(Value::as_str).unwrap_or_default().to_lowercase(),
        attributes,
        frame_id: near.frame_id.clone(),
        target_id: near.target_id.clone(),
        session_id: near.session_id.clone(),
        ..Default::default()
    })
}

/// browser-use `DOMWatchdog.is_file_input` on a tree node.
fn tree_is_file_input(n: &DomNode) -> bool {
    n.node_name.to_uppercase() == "INPUT" && n.attr("type").unwrap_or("").to_lowercase() == "file"
}

/// browser-use: BrowserSession.find_file_input_near_element over the enhanced
/// DOM tree (`children_nodes`, `parent_node`).
pub fn find_file_input_in_tree(
    tree: &DomTree,
    node: NodeIdx,
    max_height: usize,
    max_descendant_depth: i64,
) -> Option<NodeIdx> {
    fn in_descendants(tree: &DomTree, n: NodeIdx, depth: i64) -> Option<NodeIdx> {
        if depth < 0 {
            return None;
        }
        if tree_is_file_input(tree.node(n)) {
            return Some(n);
        }
        tree.children(n).iter().find_map(|&c| in_descendants(tree, c, depth - 1))
    }
    let mut current = Some(node);
    for _ in 0..=max_height {
        let cur = current?;
        if tree_is_file_input(tree.node(cur)) {
            return Some(cur);
        }
        if let Some(r) = in_descendants(tree, cur, max_descendant_depth) {
            return Some(r);
        }
        let parent = tree.node(cur).parent;
        if let Some(p) = parent {
            for &sib in tree.children(p) {
                if sib == cur {
                    continue;
                }
                if tree_is_file_input(tree.node(sib)) {
                    return Some(sib);
                }
                if let Some(r) = in_descendants(tree, sib, max_descendant_depth) {
                    return Some(r);
                }
            }
        }
        current = parent;
    }
    None
}

/// browser-use: BrowserSession.find_file_input_near_element
async fn find_file_input_near_element(ctx: &ActionCtx, node: &EnhancedNode) -> Option<EnhancedNode> {
    if is_file_input(node) {
        return Some(node.clone());
    }
    if let Some((tree, i)) = dom_node(ctx, node) {
        return find_file_input_in_tree(&tree, i, 3, 3).map(|f| enhanced_node(&tree, f));
    }
    // A node no enhanced tree backs: the same walk over the live DOM.
    let s = session_for_node(ctx, node).await.ok()?;
    let oid = s.resolve_node(node.backend_node_id).await.ok()??;
    let r = s.call_on(&oid, FIND_FILE_INPUT_JS, &[], false).await.ok()?;
    let found = r.pointer("/result/objectId").and_then(Value::as_str)?;
    node_from_object(&s, found, node).await
}

/// browser-use: Tools.upload_file
async fn upload_file(ctx: &ActionCtx, p: Map<String, Value>) -> BuResult<ActionResult> {
    let index = p["index"].as_i64().unwrap_or(0);
    let mut path = meccha_sys::path::spelled(p["path"].as_str().unwrap_or_default());
    if !net::downloads::upload_path_available(&path, &ctx.available_file_paths, &downloaded_files(ctx)) {
        // browser_session.is_local and a FileSystem with a dir.
        let resolved = with_fs(ctx, |fs| {
            fs.get_file(&path)
                .map(|f| (fs.get_dir().join(f.full_name()), fs.get_dir().to_path_buf()))
        });
        match resolved {
            Some((file_path, dir)) => {
                let real = meccha_sys::path::canonicalize(&file_path).unwrap_or_else(|_| file_path.clone());
                let real_dir = meccha_sys::path::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
                if !(real == real_dir || real.starts_with(&real_dir)) {
                    return Ok(ActionResult {
                        error: Some(format!(
                            "Upload of {} escapes FileSystem directory; refusing.",
                            py_repr_str(&path)
                        )),
                        ..Default::default()
                    });
                }
                path = file_path.display().to_string();
            }
            None => {
                return Ok(ActionResult {
                    error: Some(net::downloads::upload_not_available_message(&path)),
                    ..Default::default()
                })
            }
        }
    }
    let meta = std::fs::metadata(&path);
    let Ok(meta) = meta.as_ref().map(|m| m.len()) else {
        return Ok(ActionResult {
            error: Some(format!("File {path} does not exist")),
            ..Default::default()
        });
    };
    if meta == 0 {
        return Ok(ActionResult {
            error: Some(format!(
                "File {path} is empty (0 bytes). The file may not have been saved correctly."
            )),
            ..Default::default()
        });
    }
    let items = ctx.index.engine_items();
    let Some(node) = (index >= 0)
        .then(|| items.iter().find(|(i, _)| *i == index as u64).map(|(_, n)| n.clone()))
        .flatten()
    else {
        return Ok(ActionResult {
            error: Some(format!("Element with index {index} does not exist.")),
            ..Default::default()
        });
    };
    let mut file_input = find_file_input_near_element(ctx, &node).await;
    if file_input.is_none() {
        let scroll_y = async {
            let (_, s) = focused_session(ctx).await.ok()?;
            let r = s
                .send("Runtime.evaluate", json!({"expression": "window.scrollY || window.pageYOffset || 0"}))
                .await
                .ok()?;
            Some(r.pointer("/result/value").and_then(Value::as_f64).unwrap_or(0.0))
        }
        .await
        .unwrap_or(0.0);
        let mut best: Option<(f64, EnhancedNode)> = None;
        for (_, el) in &items {
            if is_file_input(el) {
                if let Some(pos) = el.absolute_position {
                    let d = (pos[1] - scroll_y).abs();
                    if best.as_ref().is_none_or(|(bd, _)| d < *bd) {
                        best = Some((d, el.clone()));
                    }
                }
            }
        }
        match best {
            Some((_, el)) => file_input = Some(el),
            None => return Err(BuError::browser("No file upload element found on the page")),
        }
    }
    let file_input = file_input.expect("set above");
    if let Ok(s) = session_for_node(ctx, &file_input).await {
        spawn_highlight(s, file_input.backend_node_id);
    }
    let r = with_event_timeout(
        "UploadFileEvent",
        "DefaultActionWatchdog.on_UploadFileEvent",
        30.0,
        on_upload_file(ctx, &file_input, &path),
    )
    .await;
    match r {
        Ok(()) => Ok(ActionResult {
            extracted_content: Some(format!("Successfully uploaded file to index {index}")),
            long_term_memory: Some(format!("Uploaded file {path} to element {index}")),
            ..Default::default()
        }),
        Err(e) => Err(BuError::browser(format!("Failed to upload file: {}", e.message()))),
    }
}

/// browser-use: DefaultActionWatchdog._get_session_id_for_element
async fn session_for_element(ctx: &ActionCtx, node: &EnhancedNode) -> BuResult<CdpSession> {
    if let Some(fid) = node.frame_id.as_deref() {
        for t in ctx.instance.registry().snapshot_in_order() {
            if t.kind == "iframe" && t.target_id.contains(fid) {
                if let Some(sid) = t.session_id.clone() {
                    return Ok(CdpSession {
                        cdp: ctx.instance.cdp().clone(),
                        session_id: sid,
                        target_id: t.target_id,
                    });
                }
            }
        }
    }
    Ok(focused_session(ctx).await?.1)
}

/// browser-use: DefaultActionWatchdog.on_UploadFileEvent
pub async fn on_upload_file(ctx: &ActionCtx, node: &EnhancedNode, file_path: &str) -> BuResult<()> {
    let idx = selector_index(ctx, node);
    if !is_file_input(node) {
        let msg = format!("Upload failed - element {idx} is not a file input.");
        return Err(BuError::browser_ltm(msg.clone(), msg));
    }
    let s = session_for_element(ctx, node).await?;
    if let Ok(m) = std::fs::metadata(file_path) {
        if m.len() == 0 {
            let msg = format!("Upload failed - file {file_path} is empty (0 bytes).");
            return Err(BuError::browser_ltm(msg.clone(), msg));
        }
    }
    crate::cursor::approach_node(ctx, &s, node.backend_node_id).await;
    s.send(
        "DOM.setFileInputFiles",
        json!({"files": [file_path], "backendNodeId": node.backend_node_id}),
    )
    .await?;
    Ok(())
}
