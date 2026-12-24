//! `GET /frames` (spec Part C §4): every frame of the focused tab, the
//! cross-origin (OOPIF) ones included, so `/js` can be pointed at one.

use super::super::daemon_state::DaemonState;
use super::super::dispatch::{Request, Response};
use super::super::net::{no_session, report_provenance, PyException, ReadResult};
use super::super::pyfmt;
use super::super::session::Page;
use super::focused_session;
use indexmap::IndexMap;
use serde_json::{json, Value};
use std::sync::Arc;

fn s(v: Option<&Value>) -> String {
    match v {
        Some(v) if pyfmt::truthy(v) => pyfmt::py_str(v),
        _ => String::new(),
    }
}

/// pyris: `_frame_tree`: `Page.getFrameTree`, depth first, `{frame_id, url
/// (160 chars), name}`.
pub async fn frame_tree(page: &Page) -> Result<Vec<Value>, PyException> {
    let r = page.send("Page.getFrameTree", Value::Null).await?;
    let tree = r
        .get("frameTree")
        .ok_or_else(|| PyException::key_error("frameTree"))?;
    let mut out = Vec::new();
    fn walk(node: &Value, out: &mut Vec<Value>) -> Result<(), PyException> {
        let f = node
            .get("frame")
            .ok_or_else(|| PyException::key_error("frame"))?;
        let id = f.get("id").ok_or_else(|| PyException::key_error("id"))?;
        out.push(json!({
            "frame_id": id,
            "url": pyfmt::py_trunc_chars(&s(f.get("url")), 160),
            "name": s(f.get("name")),
        }));
        if let Some(children) = node.get("childFrames").and_then(Value::as_array) {
            for c in children {
                walk(c, out)?;
            }
        }
        Ok(())
    }
    walk(tree, &mut out)?;
    Ok(out)
}

/// `Target.getTargets` on the tab's session.
async fn target_infos(page: &Page) -> Result<Vec<Value>, PyException> {
    let r = page.send("Target.getTargets", Value::Null).await?;
    match r.get("targetInfos") {
        Some(Value::Array(a)) => Ok(a.clone()),
        _ => Err(PyException::key_error("targetInfos")),
    }
}

fn is_iframe(t: &Value) -> bool {
    t.get("type").and_then(Value::as_str) == Some("iframe")
}

/// pyris: `_oopif_target_frames`: iframe targets whose URL has settled
/// (Chrome gives an OOPIF target the frame's own id).
pub async fn oopif_target_frames(page: &Page) -> Result<Vec<Value>, PyException> {
    Ok(target_infos(page)
        .await?
        .iter()
        .filter(|t| is_iframe(t) && t.get("url").is_some_and(pyfmt::truthy))
        .map(|t| {
            json!({
                "frame_id": t.get("targetId").cloned().unwrap_or(Value::Null),
                "url": pyfmt::py_trunc_chars(&s(t.get("url")), 160),
                "name": s(t.get("title")),
            })
        })
        .collect())
}

/// pyris: `_frame_targets`: every iframe target.
pub async fn frame_targets(page: &Page) -> Result<Vec<Value>, PyException> {
    Ok(target_infos(page)
        .await?
        .into_iter()
        .filter(is_iframe)
        .collect())
}

/// pyris: `frames` (GET /frames).
pub async fn frames(state: Arc<DaemonState>, _req: Request) -> ReadResult {
    let Some(inst) = state.instance() else {
        return Ok(no_session());
    };
    let page = focused_session(&inst).await?;
    let mut tree = frame_tree(&page).await?;
    let seen: Vec<Value> = tree.iter().map(|f| f["frame_id"].clone()).collect();
    for f in oopif_target_frames(&page).await? {
        if !seen.contains(&f["frame_id"]) {
            tree.push(f);
        }
    }
    // `{t['url']: t['targetId']}`: a later target with the same URL wins.
    let mut oopifs: IndexMap<String, Value> = IndexMap::new();
    for t in frame_targets(&page).await? {
        let url = t
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        oopifs.insert(url, t.get("targetId").cloned().unwrap_or(Value::Null));
    }
    for f in tree.iter_mut() {
        let url = f["url"].as_str().unwrap_or("").to_string();
        if let Some(tid) = oopifs.get(&url) {
            f["target_id"] = tid.clone();
        }
    }
    let sources = tree
        .iter()
        .filter_map(|f| f["url"].as_str())
        .filter(|u| !u.is_empty())
        .map(str::to_string)
        .collect();
    report_provenance(&state, "GET /frames", sources);
    Ok(Response::ok(Value::Array(tree)))
}
