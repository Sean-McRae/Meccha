//! `POST /js`: `Runtime.evaluate` with `returnByValue` and
//! `awaitPromise` in the focused tab's main world; in a fresh isolated
//! world inside a frame (`frame_id`, from `/frames`); or in another
//! target's main world (`target_id`).
//!
//! Main-world calls share one execution context for the life of the page,
//! so a bare top-level `const` on a second call throws "Identifier already
//! declared" (as with the contract; wrap the code in an IIFE).

use super::super::cdp::CdpClient;
use super::super::daemon_state::DaemonState;
use super::super::dispatch::{Request, Response};
use super::super::net::{no_session, report_provenance, PyException, ReadResult};
use super::super::pyfmt;
use super::super::session::BrowserInstance;
use super::focused_session;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

///
/// TODO(merge): the input package's `input` module owns `_frame_world` and this map
/// (`frame_interactive`, frame clicks); this is a local copy until it lands.
#[derive(Default)]
pub struct OopifSessions(Mutex<HashMap<String, String>>);

/// `(session_id, execution_context_id)` of a new
/// isolated world named `world_name` inside `frame_id`. Same-process frames
/// answer on the tab's session; a site-isolated frame through its own
/// target's session (the core's auto-attached one when there is one, else
/// The contract's attach).
///
/// `input` owns `_frame_world`; keep the two identical.
pub async fn frame_world(
    state: &DaemonState,
    instance: &BrowserInstance,
    client: &CdpClient,
    main_sid: &str,
    frame_id: &str,
    world_name: &str,
) -> Result<(String, Value), PyException> {
    let cache = state.ext::<OopifSessions>();
    let try_world = |sid: String| {
        let client = client.clone();
        async move {
            let w = client
                .send(
                    "Page.createIsolatedWorld",
                    json!({"frameId": frame_id, "worldName": world_name, "grantUniveralAccess": true}),
                    Some(&sid),
                )
                .await
                .map_err(PyException::from)?;
            let ctx = w
                .get("executionContextId")
                .cloned()
                .ok_or_else(|| PyException::key_error("executionContextId"))?;
            Ok::<_, PyException>((sid, ctx))
        }
    };
    let detach = |sid: String| {
        let client = client.clone();
        let main = main_sid.to_string();
        async move {
            let _ = client
                .send(
                    "Target.detachFromTarget",
                    json!({"sessionId": sid}),
                    Some(&main),
                )
                .await;
        }
    };
    if let Ok(r) = try_world(main_sid.to_string()).await {
        return Ok(r);
    }
    let cached = cache.0.lock().unwrap().get(frame_id).cloned();
    if let Some(sid) = cached {
        match try_world(sid.clone()).await {
            Ok(r) => return Ok(r),
            Err(_) => {
                cache.0.lock().unwrap().remove(frame_id);
                detach(sid).await;
            }
        }
    }
    // The core auto-attaches every OOPIF: its session reaches the frame
    // without a second attach (a second flat session on the same target
    // would replace the core's in its one-session-per-target registry).
    if let Some(t) = instance
        .registry()
        .get(frame_id)
        .filter(|t| t.kind == "iframe")
    {
        if let Some(sid) = t.session_id {
            if let Ok(r) = try_world(sid).await {
                return Ok(r);
            }
        }
    }
    let infos = client
        .send("Target.getTargets", Value::Null, Some(main_sid))
        .await
        .map_err(PyException::from)?;
    let iframe_targets: Vec<String> = infos
        .get("targetInfos")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|t| t.get("type").and_then(Value::as_str) == Some("iframe"))
        .filter_map(|t| {
            t.get("targetId")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .collect();
    let attach = |target: String| {
        let client = client.clone();
        let main = main_sid.to_string();
        async move {
            let att = client
                .send(
                    "Target.attachToTarget",
                    json!({"targetId": target, "flatten": true}),
                    Some(&main),
                )
                .await
                .map_err(PyException::from)?;
            att.get("sessionId")
                .and_then(Value::as_str)
                .map(str::to_string)
                .ok_or_else(|| PyException::key_error("sessionId"))
        }
    };
    if iframe_targets.iter().any(|t| t == frame_id) {
        if let Ok(sid) = attach(frame_id.to_string()).await {
            cache
                .0
                .lock()
                .unwrap()
                .insert(frame_id.to_string(), sid.clone());
            match try_world(sid.clone()).await {
                Ok(r) => return Ok(r),
                Err(_) => {
                    cache.0.lock().unwrap().remove(frame_id);
                    detach(sid).await;
                }
            }
        }
    }
    for t in &iframe_targets {
        let mut attached = None;
        if let Ok(sid) = attach(t.clone()).await {
            attached = Some(sid.clone());
            if let Ok(tree) = client
                .send("Page.getFrameTree", Value::Null, Some(&sid))
                .await
            {
                if tree.pointer("/frameTree/frame/id").and_then(Value::as_str) == Some(frame_id) {
                    cache
                        .0
                        .lock()
                        .unwrap()
                        .insert(frame_id.to_string(), sid.clone());
                    // The contract returns `await _try(sid)` here: its failure is
                    // swallowed by the scan's own `except` and the scan goes on.
                    if let Ok(r) = try_world(sid.clone()).await {
                        return Ok(r);
                    }
                }
            }
        }
        if let Some(sid) = attached {
            detach(sid).await;
        }
    }
    Err(PyException::value_error(format!(
        "unknown frame_id {}; list frames via GET /frames",
        pyfmt::py_repr_str(frame_id)
    )))
}

/// Code written as a function's body (`const n = …; return n`) as an
/// expression with that value, when that is why it was refused. The page
/// refused it before any of it ran, so it can be sent again.
pub fn as_body(code: &str, refused: &Value) -> Option<String> {
    let said = refused.pointer("/exception/description").and_then(Value::as_str)?;
    let returns = || code.split(|c: char| !c.is_alphanumeric() && !matches!(c, '_' | '$')).any(|w| w == "return");
    // Whichever stands first is what the page names.
    let body = said.starts_with("SyntaxError: Illegal return statement") || said.starts_with("SyntaxError: await is only valid") && returns();
    (body && refused.get("stackTrace").is_none())
        .then(|| format!("(async () => {{\n{code}\n}})()"))
}

pub async fn js(state: Arc<DaemonState>, req: Request) -> ReadResult {
    let body = match req.json_body() {
        Ok(b) => b,
        Err(bad) => return Ok(bad),
    };
    let Some(inst) = state.instance() else {
        return Ok(no_session());
    };
    let Some(Value::String(code)) = body.get("code") else {
        return Ok(Response::json(
            400,
            json!({"ok": false, "error": "code (string) is required"}),
        ));
    };
    super::super::capture::still::did(&state, "js", &body);
    let page = focused_session(&inst).await?;
    let client = page.cdp().clone();
    let mut sid = page.session_id().to_string();
    let mut params = json!({"expression": code, "returnByValue": true, "awaitPromise": true});
    let mut source = page.info().map(|t| t.url).unwrap_or_default();
    let target_id = body.get("target_id").filter(|v| pyfmt::truthy(v));
    let frame_id = body.get("frame_id").filter(|v| pyfmt::truthy(v));
    if let Some(tid) = target_id {
        // The contract attaches a fresh flat session per call; the core already
        // holds one for every target it auto-attached, so that one is used
        // and the contract's attach runs only for a target the core has not
        // attached (same context, same errors).
        let known = tid
            .as_str()
            .and_then(|t| inst.registry().get(t))
            .and_then(|t| {
                source = t.url.clone();
                t.session_id
            });
        sid = match known {
            Some(s) => s,
            None => {
                let att = client
                    .send(
                        "Target.attachToTarget",
                        json!({"targetId": tid, "flatten": true}),
                        Some(&sid),
                    )
                    .await
                    .map_err(PyException::from)?;
                att.get("sessionId")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .ok_or_else(|| PyException::key_error("sessionId"))?
            }
        };
    } else if let Some(fid) = frame_id {
        let fid = pyfmt::py_str(fid);
        let (s, ctx) = frame_world(&state, &inst, &client, &sid, &fid, "meccha").await?;
        if let Some(t) = inst.registry().get(&fid) {
            source = t.url;
        }
        sid = s;
        params["contextId"] = ctx;
    }
    if let Err(why) = super::super::input::press::script(&inst, &sid, code).await {
        return Ok(Response::ok(json!({"ok": false, "error": why})));
    }
    let mut r = client
        .send("Runtime.evaluate", params.clone(), Some(&sid))
        .await
        .map_err(PyException::from)?;
    if let Some(body) = r.get("exceptionDetails").and_then(|e| as_body(code, e)) {
        params["expression"] = json!(body);
        r = client.send("Runtime.evaluate", params, Some(&sid)).await.map_err(PyException::from)?;
    }
    report_provenance(&state, "POST /js", vec![source]);
    if let Some(details) = r.get("exceptionDetails") {
        super::super::capture::still::refused(&state);
        return Ok(Response::ok(json!({
            "ok": false,
            "error": pyfmt::py_trunc_chars(&pyfmt::py_repr(details), 300),
        })));
    }
    let value = r
        .get("result")
        .and_then(|res| res.get("value"))
        .cloned()
        .unwrap_or(Value::Null);
    Ok(Response::ok(json!({"ok": true, "result": value})))
}
