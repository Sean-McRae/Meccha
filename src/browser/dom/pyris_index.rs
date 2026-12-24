//! Pyris's GET /state (spec B §2-§4): the engine fetch under
//! `_state_fetch_lock` with its degraded fallback, the live title re-read,
//! cross-origin frame indexing and the main-frame pointer pass under
//! synthetic indices (>= 100000), soft-block diagnostics, and the response
//! shape in Pyris's key order. `?lite=1` is in [`super::lite`].
//!
//! Local ports of helpers other packages own (flagged for integration):
//! `_frame_world` / `frame_interactive` / `_OOPIF_PROBE` (WP3
//! `input::frames`), `_frame_tree` / `_oopif_target_frames` (WP6
//! `pages::frames`), `_loop_signal` / `_memory` / `_tab_lost_note` and the
//! `bounded_read` wrapper (WP7 `control`).

use super::lite::state_lite;
use super::py;
use super::selector_map::{get_browser_state_summary, DomState, StateSummary};
use super::softblock::{soft_block_diag, soft_block_diag_default};
use crate::browser::cdp::{CdpClient, CdpError};
use crate::browser::daemon_state::DaemonState;
use crate::browser::dispatch::{handler, Request, Response, Router};
use crate::browser::pyfmt;
use crate::browser::session::BrowserInstance;
use crate::browser::traits::{SyntheticEntry, SYNTHETIC_BASE};
use futures_util::future::BoxFuture;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

fn env_f64(name: &str, default: f64) -> f64 {
    std::env::var(name)
        .ok()
        .and_then(|v| pyfmt::py_float(&Value::String(v)))
        .unwrap_or(default)
}

fn env_usize(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|v| py::strip(&v).parse::<usize>().ok())
        .unwrap_or(default)
}

macro_rules! env_const {
    ($(#[$m:meta])* $name:ident: $t:ty = $f:ident($var:literal, $def:expr)) => {
        $(#[$m])*
        pub fn $name() -> $t {
            static V: OnceLock<$t> = OnceLock::new();
            *V.get_or_init(|| $f($var, $def))
        }
    };
}

env_const!(
    /// pyris: `STATE_FETCH_TIMEOUT` (`PYRIS_STATE_FETCH_TIMEOUT`, 3 s).
    state_fetch_timeout: f64 = env_f64("PYRIS_STATE_FETCH_TIMEOUT", 3.0)
);
env_const!(
    /// pyris: `STATE_SUBSTEP_TIMEOUT` (`PYRIS_STATE_SUBSTEP_TIMEOUT`, 2 s).
    state_substep_timeout: f64 = env_f64("PYRIS_STATE_SUBSTEP_TIMEOUT", 2.0)
);
env_const!(
    /// pyris: `FRAME_PROBE_CONCURRENCY` (`PYRIS_FRAME_PROBE_CONCURRENCY`, 16).
    frame_probe_concurrency: usize = env_usize("PYRIS_FRAME_PROBE_CONCURRENCY", 16)
);
env_const!(
    /// pyris: `FRAME_PROBE_TIMEOUT` (`PYRIS_FRAME_PROBE_TIMEOUT`, 1.5 s).
    frame_probe_timeout: f64 = env_f64("PYRIS_FRAME_PROBE_TIMEOUT", 1.5)
);
env_const!(
    /// pyris: `DEFAULT_READ_TIMEOUT` (`PYRIS_READ_TIMEOUT`, 25 s).
    default_read_timeout: f64 = env_f64("PYRIS_READ_TIMEOUT", 25.0)
);

/// pyris: `MAX` in `state()`: the DOM text cap in code points.
pub const MAX_DOM_CHARS: usize = 22000;

/// `asyncio.wait_for` timeouts as tokio durations: `None` = unbounded
/// (inf/nan), zero for `<= 0`.
pub fn secs(t: f64) -> Option<Duration> {
    if t.is_nan() || t.is_infinite() && t > 0.0 {
        return None;
    }
    Some(Duration::from_secs_f64(t.max(0.0)))
}

/// `asyncio.wait_for(fut, t)`.
pub async fn wait_for<F: std::future::Future>(t: f64, fut: F) -> Result<F::Output, Elapsed> {
    match secs(t) {
        None => Ok(fut.await),
        Some(d) => tokio::time::timeout(d, fut).await.map_err(|_| Elapsed),
    }
}

/// `asyncio.TimeoutError` from [`wait_for`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Elapsed;

/// What escapes a handler (an exception the `bounded_read` wrapper turns
/// into a 504 or 500).
#[derive(Debug, Clone, PartialEq)]
pub enum HandlerError {
    /// `asyncio.TimeoutError`.
    Timeout,
    /// Any other exception: `type(e).__name__`, `str(e)`.
    Exception { type_name: String, message: String },
}

impl HandlerError {
    pub fn exception(type_name: &str, message: impl Into<String>) -> Self {
        HandlerError::Exception {
            type_name: type_name.into(),
            message: message.into(),
        }
    }
}

impl From<Elapsed> for HandlerError {
    fn from(_: Elapsed) -> Self {
        HandlerError::Timeout
    }
}

/// The Python exception class cdp_use raises for a failed call.
pub fn cdp_exception_name(e: &CdpError) -> &'static str {
    match e {
        CdpError::Protocol { .. } => "RuntimeError",
        CdpError::Timeout { .. } => "TimeoutError",
        CdpError::Closed(_) => "ConnectionError",
    }
}

impl From<CdpError> for HandlerError {
    fn from(e: CdpError) -> Self {
        match e {
            CdpError::Timeout { .. } => HandlerError::Timeout,
            other => HandlerError::exception(cdp_exception_name(&other), other.to_string()),
        }
    }
}

// ---------------------------------------------------------------------------
// Frame enumeration (local ports of WP6's `_frame_tree` / `_oopif_target_frames`)

/// One `_frame_tree` / `_oopif_target_frames` entry.
#[derive(Debug, Clone, PartialEq)]
pub struct FrameEntry {
    pub frame_id: String,
    pub url: String,
    pub name: String,
}

/// pyris: `_frame_tree(cdp)`: every frame of the session's
/// `Page.getFrameTree`, pre-order.
pub async fn frame_tree(cdp: &CdpClient, sid: &str) -> Result<Vec<FrameEntry>, HandlerError> {
    let r = cdp.send("Page.getFrameTree", Value::Null, Some(sid)).await?;
    let tree = r
        .get("frameTree")
        .ok_or_else(|| HandlerError::exception("KeyError", "'frameTree'"))?;
    let mut out = Vec::new();
    fn walk(node: &Value, out: &mut Vec<FrameEntry>) -> Result<(), HandlerError> {
        let f = node
            .get("frame")
            .ok_or_else(|| HandlerError::exception("KeyError", "'frame'"))?;
        let id = f
            .get("id")
            .ok_or_else(|| HandlerError::exception("KeyError", "'id'"))?;
        let url = f.get("url").filter(|v| pyfmt::truthy(v)).map(pyfmt::py_str).unwrap_or_default();
        let name = f.get("name").filter(|v| pyfmt::truthy(v)).map(pyfmt::py_str).unwrap_or_default();
        out.push(FrameEntry {
            frame_id: pyfmt::py_str(id),
            url: py::head(&url, 160),
            name,
        });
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

/// pyris: `_oopif_target_frames(cdp)`: `iframe` targets with a url (an
/// OOPIF target's id is its frame id).
pub async fn oopif_target_frames(cdp: &CdpClient, sid: &str) -> Result<Vec<FrameEntry>, HandlerError> {
    let r = cdp.send("Target.getTargets", Value::Null, Some(sid)).await?;
    let mut out = Vec::new();
    for t in r.get("targetInfos").and_then(Value::as_array).into_iter().flatten() {
        let url = t.get("url").filter(|v| pyfmt::truthy(v)).map(pyfmt::py_str);
        if t.get("type").and_then(Value::as_str) == Some("iframe") {
            if let Some(url) = url {
                out.push(FrameEntry {
                    frame_id: t.get("targetId").map(pyfmt::py_str).unwrap_or_default(),
                    url: py::head(&url, 160),
                    name: t.get("title").filter(|v| pyfmt::truthy(v)).map(pyfmt::py_str).unwrap_or_default(),
                });
            }
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Isolated worlds in frames (local ports of WP3's `_frame_world` / `frame_interactive`)

/// pyris: `_OOPIF_PROBE` (verbatim).
pub const OOPIF_PROBE: &str = r##"() => {
  const sel = 'a,button,input,select,textarea,' +
    '[role=button],[role=checkbox],[role=link],[role=textbox],[onclick],' +
    '[tabindex]:not([tabindex="-1"])';
  const path = (el) => {
    if (el.id) return '#' + CSS.escape(el.id);
    const seg = [];
    for (let n = el; n && n.nodeType === 1 && n !== document.documentElement; n = n.parentElement) {
      let i = 1, s = n;
      while ((s = s.previousElementSibling)) if (s.tagName === n.tagName) i++;
      seg.unshift(n.tagName.toLowerCase() + ':nth-of-type(' + i + ')');
    }
    return seg.join(' > ');
  };
  const out = [], taken = new Set();
  const push = (el, r, via) => {
    taken.add(el);
    out.push({
      tag: el.tagName.toLowerCase(),
      id: el.id || null,
      role: el.getAttribute('role') || null,
      text: ((el.textContent || '') + ' ' + (el.placeholder || '') + ' ' +
             (el.alt || '')).trim().slice(0, 60),
      selector: path(el),
      x: r.x + r.width / 2, y: r.y + r.height / 2, w: r.width, h: r.height,
      via,
    });
  };
  document.querySelectorAll(sel).forEach((el) => {
    const r = el.getBoundingClientRect();
    if (!r || !r.width || !r.height) return;
    push(el, r, 'markup');
  });
  // Second pass: elements no markup marks interactive but a human would click
  // -- a pointer cursor, or a click handler set as a PROPERTY (frameworks and
  // hand-written game/app UIs: tiles, cards, canvases, custom buttons). A
  // clickable element with clickable descendants loses to them (a board
  // with tiles lists the tiles); one whose children merely inherit its
  // cursor keeps them folded in (a card with text).
  const vw = innerWidth, vh = innerHeight;
  const cands = [];
  for (const el of document.body ? document.body.getElementsByTagName('*') : []) {
    if (cands.length >= 160) break;
    if (taken.has(el)) continue;
    const r = el.getBoundingClientRect();
    if (!r.width || !r.height || r.bottom < 0 || r.right < 0 || r.top > vh || r.left > vw) continue;
    const own = typeof el.onclick === 'function';
    if (!own && getComputedStyle(el).cursor !== 'pointer') continue;
    if (!own && el.parentElement && getComputedStyle(el.parentElement).cursor === 'pointer') continue;
    cands.push([el, r, own ? 'onclick' : 'pointer']);
  }
  for (const [el, r, via] of cands) {
    if (cands.some(([o]) => o !== el && el.contains(o))) continue;
    push(el, r, via);
  }
  return JSON.stringify(out);
}"##;

/// pyris: `_frame_world(client, main_sid, frame_id, world_name)`: the
/// `(session_id, executionContextId)` of an isolated world in a frame.
///
/// Order: the main session; a session this function attached earlier
/// (`_OOPIF_SESSIONS`); then — the one addition — the session auto-attach
/// already holds for an OOPIF target (Pyris attached a second session
/// there; here an explicit attach or detach would replace or clear the
/// target registry's session, which the DOM service builds from); then
/// Pyris's direct attach and its detach-every-miss scan, both skipping
/// targets the registry already holds a session for.
pub async fn frame_world(
    inst: &Arc<BrowserInstance>,
    dom: &DomState,
    main_sid: &str,
    frame_id: &str,
    world_name: &str,
) -> Result<(String, i64), HandlerError> {
    let cdp = inst.cdp();
    let try_world = |sid: String| async move {
        let w = cdp
            .send(
                "Page.createIsolatedWorld",
                json!({"frameId": frame_id, "worldName": world_name, "grantUniveralAccess": true}),
                Some(&sid),
            )
            .await?;
        let ctx = w
            .get("executionContextId")
            .and_then(Value::as_i64)
            .ok_or_else(|| HandlerError::exception("KeyError", "'executionContextId'"))?;
        Ok::<_, HandlerError>((sid, ctx))
    };
    let detach = |sid: String| async move {
        let _ = cdp
            .send("Target.detachFromTarget", json!({"sessionId": sid}), Some(main_sid))
            .await;
    };
    if let Ok(r) = try_world(main_sid.to_string()).await {
        return Ok(r);
    }
    if let Some(sid) = dom.oopif_session(frame_id) {
        match try_world(sid.clone()).await {
            Ok(r) => return Ok(r),
            Err(_) => {
                dom.forget_oopif_session(frame_id);
                detach(sid).await;
            }
        }
    }
    let registry_sid = inst.session_for_target(frame_id);
    if let Some(sid) = registry_sid.clone() {
        if let Ok(r) = try_world(sid).await {
            return Ok(r);
        }
    }
    let infos = cdp.send("Target.getTargets", Value::Null, Some(main_sid)).await?;
    let iframe_targets: Vec<String> = infos
        .get("targetInfos")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|t| t.get("type").and_then(Value::as_str) == Some("iframe"))
        .filter_map(|t| t.get("targetId").and_then(Value::as_str).map(str::to_string))
        .collect();
    if registry_sid.is_none() && iframe_targets.iter().any(|t| t == frame_id) {
        let att = cdp
            .send(
                "Target.attachToTarget",
                json!({"targetId": frame_id, "flatten": true}),
                Some(main_sid),
            )
            .await;
        if let Some(sid) = att
            .ok()
            .and_then(|a| a.get("sessionId").and_then(Value::as_str).map(str::to_string))
        {
            dom.remember_oopif_session(frame_id, &sid);
            match try_world(sid.clone()).await {
                Ok(r) => return Ok(r),
                Err(_) => {
                    dom.forget_oopif_session(frame_id);
                    detach(sid).await;
                }
            }
        }
    }
    for t in &iframe_targets {
        if let Some(sid) = inst.session_for_target(t) {
            // Read the frame id through the session auto-attach holds.
            let fr = cdp.send("Page.getFrameTree", Value::Null, Some(&sid)).await;
            let id = fr.ok().and_then(|f| f["frameTree"]["frame"]["id"].as_str().map(str::to_string));
            if id.as_deref() == Some(frame_id) {
                if let Ok(r) = try_world(sid).await {
                    return Ok(r);
                }
            }
            continue;
        }
        let mut sid = None;
        let attempt = async {
            let att = cdp
                .send("Target.attachToTarget", json!({"targetId": t, "flatten": true}), Some(main_sid))
                .await
                .ok()?;
            let s = att.get("sessionId").and_then(Value::as_str)?.to_string();
            sid = Some(s.clone());
            let fr = cdp.send("Page.getFrameTree", Value::Null, Some(&s)).await.ok()?;
            if fr["frameTree"]["frame"]["id"].as_str() == Some(frame_id) {
                dom.remember_oopif_session(frame_id, &s);
                return try_world(s).await.ok();
            }
            None
        };
        if let Some(r) = attempt.await {
            return Ok(r);
        }
        if let Some(s) = sid {
            detach(s).await;
        }
    }
    Err(HandlerError::exception(
        "ValueError",
        format!(
            "unknown frame_id {}; list frames via GET /frames",
            pyfmt::py_repr_str(frame_id)
        ),
    ))
}

/// pyris: `frame_interactive(cdp_client, sid, frame_id)`: the frame's
/// interactive elements from [`OOPIF_PROBE`] in the `pyris-index` world.
pub async fn frame_interactive(
    inst: &Arc<BrowserInstance>,
    dom: &DomState,
    sid: &str,
    frame_id: &str,
) -> Result<Vec<Value>, HandlerError> {
    let (sid2, ctx) = frame_world(inst, dom, sid, frame_id, "pyris-index").await?;
    let r = inst
        .cdp()
        .send(
            "Runtime.callFunctionOn",
            json!({"functionDeclaration": OOPIF_PROBE, "executionContextId": ctx, "returnByValue": true}),
            Some(&sid2),
        )
        .await?;
    json_loads_list(&r)
}

/// `json.loads((r.get('result') or {}).get('value') or '[]')` expecting a list.
pub fn json_loads_list(r: &Value) -> Result<Vec<Value>, HandlerError> {
    let raw = r
        .get("result")
        .filter(|v| pyfmt::truthy(v))
        .and_then(|res| res.get("value"))
        .filter(|v| pyfmt::truthy(v))
        .cloned()
        .unwrap_or_else(|| Value::String("[]".into()));
    let Some(text) = raw.as_str() else {
        return Err(HandlerError::exception(
            "TypeError",
            "the JSON object must be str, bytes or bytearray",
        ));
    };
    match serde_json::from_str::<Value>(text) {
        Ok(Value::Array(a)) => Ok(a),
        Ok(other) => Err(HandlerError::exception(
            "TypeError",
            format!("expected a list, got {}", pyfmt::py_repr(&other)),
        )),
        Err(e) => Err(HandlerError::exception("JSONDecodeError", e.to_string())),
    }
}

// ---------------------------------------------------------------------------
// Synthetic indexing

/// pyris: `_origin(u)`: `f'{p.scheme}://{p.netloc}'` of `urlsplit(u)`
/// (`u` itself when urlsplit raises).
pub fn origin(u: &str) -> String {
    urlsplit_origin(u).unwrap_or_else(|| u.to_string())
}

fn urlsplit_origin(u: &str) -> Option<String> {
    // urllib.parse.urlsplit: strip leading C0/space, drop tab/CR/LF.
    let url: String = u
        .trim_start_matches(|c: char| (c as u32) <= 0x20)
        .chars()
        .filter(|c| !matches!(c, '\t' | '\r' | '\n'))
        .collect();
    let mut rest: &str = &url;
    let mut scheme = String::new();
    if let Some(i) = url.find(':') {
        let first = url.chars().next();
        if i > 0
            && first.is_some_and(|c| c.is_ascii_alphabetic())
            && url[..i].chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        {
            scheme = url[..i].to_lowercase();
            rest = &url[i + 1..];
        }
    }
    let mut netloc = "";
    if let Some(after) = rest.strip_prefix("//") {
        let delim = after.find(['/', '?', '#']).unwrap_or(after.len());
        netloc = &after[..delim];
        let (open, close) = (netloc.contains('['), netloc.contains(']'));
        if open != close {
            return None; // ValueError: Invalid IPv6 URL
        }
        if open && close {
            let host = netloc.split_once('[')?.1.split_once(']').map(|(h, _)| h).unwrap_or("");
            if let Some(v) = host.strip_prefix('v') {
                let (hex, tail) = v.split_once('.')?;
                if hex.is_empty() || !hex.chars().all(|c| c.is_ascii_hexdigit()) || tail.is_empty() {
                    return None;
                }
            } else {
                let addr = host.split('%').next().unwrap_or("");
                addr.parse::<std::net::Ipv6Addr>().ok()?;
            }
        }
    }
    Some(format!("{scheme}://{netloc}"))
}

/// One cross-origin frame of the /state body (a Python dict in insertion
/// order: `frame_id, url, oopif`, then `engine_indexed`/`probe`/`indexed`).
pub type XoFrame = Map<String, Value>;

fn xo_get<'a>(f: &'a XoFrame, k: &str) -> &'a str {
    f.get(k).and_then(Value::as_str).unwrap_or("")
}

/// The /state lines and table rows for one probed element.
fn probe_line(e: &Value, idx: u64) -> String {
    let s = |k: &str| e.get(k).filter(|v| pyfmt::truthy(v)).map(pyfmt::py_str);
    let attrs: Vec<String> = [("id", s("id")), ("role", s("role"))]
        .into_iter()
        .filter_map(|(k, v)| v.map(|v| format!("{k}={v}")))
        .collect();
    let label_src = s("text").or_else(|| s("id")).unwrap_or_default();
    let label = py::head(&label_src, 60);
    let mut tag = e.get("tag").map(pyfmt::py_str).unwrap_or_default();
    if !attrs.is_empty() {
        tag.push(' ');
        tag.push_str(&attrs.join(" "));
    }
    format!("\t[{idx}]<{tag}>{label} />")
}

/// pyris: `_index_cross_origin_frames(cdp, text, xorigin, engine_frame_ids,
/// engine_target_ids)`: probe the frames the engine did not index
/// (concurrently: 16 at once, 1.5 s each, 2 s overall, partial results
/// kept) and append their elements under synthetic indices.
pub async fn index_cross_origin_frames(
    inst: &Arc<BrowserInstance>,
    dom: &Arc<DomState>,
    main_sid: &str,
    text: String,
    xorigin: &mut [XoFrame],
    engine_frame_ids: &HashSet<Option<String>>,
    engine_target_ids: &HashSet<Option<String>>,
) -> (String, BTreeMap<u64, SyntheticEntry>) {
    let mut frame_index = BTreeMap::new();
    let mut lines = vec![
        String::new(),
        "[cross-origin frame contents — synthetic indices, refreshed each /state]".to_string(),
    ];
    let mut next_index = SYNTHETIC_BASE;
    let mut to_probe: Vec<usize> = Vec::new();
    for (i, f) in xorigin.iter_mut().enumerate() {
        let fid = Some(xo_get(f, "frame_id").to_string());
        let oopif = f.get("oopif").is_some_and(pyfmt::truthy);
        let indexed = if oopif {
            engine_target_ids.contains(&fid)
        } else {
            engine_frame_ids.contains(&fid)
        };
        if indexed {
            f.insert("engine_indexed".into(), Value::Bool(true));
            f.insert("indexed".into(), json!(0));
        } else {
            to_probe.push(i);
        }
    }
    let sem = Arc::new(tokio::sync::Semaphore::new(frame_probe_concurrency().max(1)));
    let mut set = tokio::task::JoinSet::new();
    for &i in &to_probe {
        let frame_id = xo_get(&xorigin[i], "frame_id").to_string();
        let (inst, dom, sem, sid) = (inst.clone(), dom.clone(), sem.clone(), main_sid.to_string());
        set.spawn(async move {
            let _permit = sem.acquire_owned().await;
            let r = wait_for(frame_probe_timeout(), frame_interactive(&inst, &dom, &sid, &frame_id)).await;
            (i, r.map_err(HandlerError::from).and_then(|x| x))
        });
    }
    let mut results: BTreeMap<usize, Vec<Value>> = BTreeMap::new();
    let mut finished: HashSet<usize> = HashSet::new();
    if !set.is_empty() {
        let deadline = secs(state_substep_timeout()).map(|d| tokio::time::Instant::now() + d);
        loop {
            let next = match deadline {
                Some(d) => match tokio::time::timeout_at(d, set.join_next()).await {
                    Ok(n) => n,
                    Err(_) => break,
                },
                None => set.join_next().await,
            };
            let Some(joined) = next else {
                break;
            };
            let Ok((i, r)) = joined else {
                continue;
            };
            finished.insert(i);
            match r {
                Ok(els) => {
                    results.insert(i, els);
                }
                Err(HandlerError::Timeout) => {
                    xorigin[i].insert("probe".into(), json!("timeout"));
                }
                Err(HandlerError::Exception { type_name, .. }) => {
                    xorigin[i].insert("probe".into(), Value::String(type_name));
                }
            }
        }
        set.abort_all();
        for &i in &to_probe {
            if !finished.contains(&i) {
                xorigin[i].insert("probe".into(), json!("timeout"));
            }
        }
    }
    for &i in &to_probe {
        let Some(els) = results.get(&i) else {
            xorigin[i].insert("indexed".into(), json!(0));
            continue;
        };
        xorigin[i].insert("indexed".into(), json!(els.len()));
        if els.is_empty() {
            continue;
        }
        let f = &xorigin[i];
        let url = xo_get(f, "url").to_string();
        lines.push(format!("<cross-origin-frame url=\"{}\">", py::head(&url, 120)));
        for e in els {
            frame_index.insert(
                next_index,
                SyntheticEntry {
                    frame_id: xo_get(f, "frame_id").to_string(),
                    selector: e.get("selector").map(pyfmt::py_str).unwrap_or_default(),
                    url: Some(url.clone()),
                    main: false,
                    box_: None,
                },
            );
            lines.push(probe_line(e, next_index));
            next_index += 1;
        }
        lines.push("</cross-origin-frame>".into());
    }
    if next_index == SYNTHETIC_BASE {
        return (text, frame_index);
    }
    (format!("{text}\n{}", lines.join("\n")), frame_index)
}

/// pyris: `_POINTER_PASS_JS` (verbatim).
pub const POINTER_PASS_JS: &str = r##"((skipKeys) => {
  const skip = new Set(skipKeys || []);
  const vw = innerWidth, vh = innerHeight;
  const path = (el) => {
    if (el.id) return '#' + CSS.escape(el.id);
    const seg = [];
    for (let n = el; n && n.nodeType === 1 && n !== document.documentElement; n = n.parentElement) {
      let i = 1, s = n;
      while ((s = s.previousElementSibling)) if (s.tagName === n.tagName) i++;
      seg.unshift(n.tagName.toLowerCase() + ':nth-of-type(' + i + ')');
    }
    return seg.join(' > ');
  };
  const markup = 'a,button,input,select,textarea,summary,label,option,[role],[onclick],[tabindex]';
  const cands = [];
  for (const el of document.body ? document.body.getElementsByTagName('*') : []) {
    if (cands.length >= 160) break;
    if (el.matches(markup)) continue;
    const r = el.getBoundingClientRect();
    if (!r.width || !r.height || r.bottom < 0 || r.right < 0 || r.top > vh || r.left > vw) continue;
    const own = typeof el.onclick === 'function';
    if (!own && getComputedStyle(el).cursor !== 'pointer') continue;
    if (!own && el.parentElement && getComputedStyle(el.parentElement).cursor === 'pointer') continue;
    cands.push([el, r, own]);
  }
  const out = [];
  for (const [el, r, own] of cands) {
    if (cands.some(([o]) => o !== el && el.contains(o))) continue;
    const cx = r.left + r.width / 2, cy = r.top + r.height / 2;
    const key = Math.round(cx) + ',' + Math.round(cy);
    if (skip.has(key)) continue;
    const top = document.elementFromPoint(cx, cy);
    if (!top || !(el === top || el.contains(top) || top.contains(el))) continue;
    skip.add(key);
    out.push({tag: el.tagName.toLowerCase(), id: el.id || null,
              text: (el.innerText || el.getAttribute('aria-label') || el.title || '').trim().replace(/\s+/g, ' ').slice(0, 80),
              selector: path(el), x: cx, y: cy, w: r.width, h: r.height, via: own ? 'onclick' : 'pointer'});
    if (out.length >= 80) break;
  }
  return out;
})"##;

/// pyris: `_pointer_pass_main(cdp, skip_keys)`: the pointer pass in the
/// main frame's main world; `[]` on any failure.
pub async fn pointer_pass_main(cdp: &CdpClient, sid: &str, skip_keys: &[String]) -> Vec<Value> {
    let keys = Value::Array(skip_keys.iter().map(|k| Value::String(k.clone())).collect());
    let expression = format!("JSON.stringify({POINTER_PASS_JS}({}))", pyfmt::py_json(&keys));
    match cdp
        .send(
            "Runtime.evaluate",
            json!({"expression": expression, "returnByValue": true}),
            Some(sid),
        )
        .await
    {
        Ok(r) => json_loads_list(&r).unwrap_or_default(),
        Err(_) => Vec::new(),
    }
}

/// pyris: `_MARKUP_TAGS`.
pub const MARKUP_TAGS: [&str; 8] = ["a", "button", "input", "select", "textarea", "summary", "label", "option"];

/// pyris: `_index_pointer_elements(cdp, text, frame_index)`: main-frame
/// elements clickable by cursor or handler property that the engine left
/// out, under the next synthetic indices.
pub async fn index_pointer_elements(
    cdp: &CdpClient,
    sid: &str,
    text: String,
    mut frame_index: BTreeMap<u64, SyntheticEntry>,
) -> Result<(String, BTreeMap<u64, SyntheticEntry>), HandlerError> {
    let tree = cdp.send("Page.getFrameTree", Value::Null, Some(sid)).await?;
    let main_id = tree["frameTree"]["frame"]
        .get("id")
        .map(pyfmt::py_str)
        .ok_or_else(|| HandlerError::exception("KeyError", "'frameTree'"))?;
    let extra: Vec<Value> = pointer_pass_main(cdp, sid, &[])
        .await
        .into_iter()
        .filter(|it| {
            let tag = it.get("tag").and_then(Value::as_str);
            !tag.is_some_and(|t| MARKUP_TAGS.contains(&t))
        })
        .collect();
    if extra.is_empty() {
        return Ok((text, frame_index));
    }
    let mut nxt = frame_index.keys().next_back().map(|k| k + 1).unwrap_or(SYNTHETIC_BASE);
    let mut lines = vec![
        String::new(),
        "[clickable by cursor/handler, missing from the index above — synthetic indices, refreshed each /state]"
            .to_string(),
    ];
    for it in extra.iter().take(80) {
        let idx = nxt;
        nxt += 1;
        let num = |k: &str| it.get(k).and_then(|v| pyfmt::py_float(v)).unwrap_or(0.0);
        frame_index.insert(
            idx,
            SyntheticEntry {
                frame_id: main_id.clone(),
                selector: it.get("selector").map(pyfmt::py_str).unwrap_or_default(),
                url: None,
                main: true,
                box_: Some([num("x"), num("y"), num("w"), num("h")]),
            },
        );
        let label_src = it.get("text").filter(|v| pyfmt::truthy(v)).map(pyfmt::py_str).unwrap_or_default();
        let label = py::head(&label_src.replace('\n', " "), 60);
        let ident = it
            .get("id")
            .filter(|v| pyfmt::truthy(v))
            .map(|v| format!(" id={}", pyfmt::py_str(v)))
            .unwrap_or_default();
        lines.push(format!(
            "[{idx}]<{}{ident} via={} box=({},{}) {label}>",
            it.get("tag").map(pyfmt::py_str).unwrap_or_default(),
            it.get("via").map(pyfmt::py_str).unwrap_or_default(),
            pyfmt::py_round_int(num("x")),
            pyfmt::py_round_int(num("y")),
        ));
    }
    Ok((format!("{text}{}", lines.join("\n")), frame_index))
}

/// pyris: `_gather_cross_origin_frames()` (nested in `state()`).
async fn gather_cross_origin_frames(
    st: &DaemonState,
    inst: &Arc<BrowserInstance>,
    sid: &str,
    url: Option<&str>,
    text: String,
) -> Result<(String, BTreeMap<u64, SyntheticEntry>, Vec<XoFrame>), HandlerError> {
    let cdp = inst.cdp();
    let mut frames_list: Vec<(FrameEntry, bool)> = wait_for(state_substep_timeout(), frame_tree(cdp, sid))
        .await??
        .into_iter()
        .map(|f| (f, false))
        .collect();
    frames_list.extend(
        wait_for(state_substep_timeout(), oopif_target_frames(cdp, sid))
            .await??
            .into_iter()
            .map(|f| (f, true)),
    );
    let main_origin = origin(url.unwrap_or(""));
    let mut seen = HashSet::new();
    let mut xo: Vec<XoFrame> = Vec::new();
    for (f, is_oopif) in frames_list {
        if !seen.contains(&f.frame_id)
            && !f.url.is_empty()
            && !f.url.starts_with("about:")
            && !f.url.starts_with("chrome:")
            && origin(&f.url) != main_origin
        {
            seen.insert(f.frame_id.clone());
            let mut m = Map::new();
            m.insert("frame_id".into(), Value::String(f.frame_id));
            m.insert("url".into(), Value::String(f.url));
            m.insert("oopif".into(), Value::Bool(is_oopif));
            xo.push(m);
        }
    }
    let dom = st.ext::<DomState>();
    let (engine_frame_ids, engine_target_ids): (HashSet<Option<String>>, HashSet<Option<String>>) =
        match dom.selector_map() {
            Some(m) => (
                m.nodes.values().map(|n| n.frame_id.clone()).collect(),
                m.nodes.values().map(|n| n.target_id.clone()).collect(),
            ),
            None => (HashSet::new(), HashSet::new()),
        };
    let (mut new_text, mut fidx) =
        index_cross_origin_frames(inst, &dom, sid, text, &mut xo, &engine_frame_ids, &engine_target_ids).await;
    if let Ok(Ok((t, f))) = wait_for(
        state_substep_timeout(),
        index_pointer_elements(cdp, sid, new_text.clone(), fidx.clone()),
    )
    .await
    {
        new_text = t;
        fidx = f;
    }
    Ok((new_text, fidx, xo))
}

// ---------------------------------------------------------------------------
// Local ports of WP7 helpers

/// pyris: `_memory()`: the persisted memory store, loaded lazily.
pub fn memory_keys(st: &DaemonState) -> Vec<String> {
    let mut g = st.memory.lock().unwrap();
    if g.is_none() {
        let loaded = std::fs::read_to_string(&st.paths.memory)
            .ok()
            .and_then(|t| serde_json::from_str::<indexmap::IndexMap<String, Value>>(&t).ok())
            .unwrap_or_default();
        *g = Some(loaded);
    }
    let mut keys: Vec<String> = g.as_ref().map(|m| m.keys().cloned().collect()).unwrap_or_default();
    keys.sort();
    keys
}

/// pyris: `_loop_signal(records)`.
pub fn loop_signal(records: &[Value]) -> Value {
    let keys: Vec<(&Value, &Value, &Value)> = records
        .iter()
        .map(|r| {
            (
                r.get("action").unwrap_or(&Value::Null),
                r.get("params").unwrap_or(&Value::Null),
                r.get("url").unwrap_or(&Value::Null),
            )
        })
        .collect();
    let (mut longest, mut run) = (0usize, 0usize);
    for (i, k) in keys.iter().enumerate() {
        run = if i > 0 && keys[i - 1] == *k { run + 1 } else { 1 };
        longest = longest.max(run);
    }
    let n = keys.len();
    let mut cycle = Value::Null;
    for period in 2..7 {
        if n >= period * 3 && (0..period * 2).all(|j| keys[n - 1 - j] == keys[n - 1 - j - period]) {
            cycle = json!(period);
            break;
        }
    }
    json!({"longest_identical_run": longest, "repeating_cycle": cycle})
}

/// pyris: `_tab_lost_note(active)`.
pub fn tab_lost_note(st: &DaemonState, active: &str) -> Option<String> {
    let last = st.session.lock().unwrap().last_url.clone()?;
    if last.starts_with("http") && (active.is_empty() || active.starts_with("about:") || active.starts_with("chrome:")) {
        let shown = if active.is_empty() { "blank" } else { active };
        return Some(format!(
            "active tab is now {shown}; last page was {last}. The browser may have restarted — re-navigate before trusting recent actions."
        ));
    }
    None
}

fn diagnostics_default() -> Value {
    json!({"failed_api_calls": 0, "skeleton_count": 0, "ready_state": null})
}

fn dialogs(dom: &DomState) -> (Value, Value) {
    match dom.dialog_source() {
        Some(d) => (d.pending(), d.last()),
        None => (Value::Null, Value::Null),
    }
}

fn opt_str(s: Option<String>) -> Value {
    s.map(Value::String).unwrap_or(Value::Null)
}

/// pyris: `_fetch_state_and_text()`, spawned so a build that outlives the 3 s
/// wait keeps running (browser-use's event handler is not cancelled with
/// Pyris's `wait_for`) and still updates the caches.
async fn fetch_state_and_text(st: Arc<DaemonState>, inst: Arc<BrowserInstance>) -> Result<StateSummary, HandlerError> {
    let task = tokio::spawn(async move { get_browser_state_summary(&st, &inst).await });
    match task.await {
        Ok(Ok(s)) => Ok(s),
        Ok(Err(e)) => Err(HandlerError::exception("RuntimeError", e)),
        Err(e) => Err(HandlerError::exception("RuntimeError", e.to_string())),
    }
}

/// pyris: `state(req)` (GET /state), unwrapped.
pub async fn state(st: Arc<DaemonState>, req: Request) -> Result<Response, HandlerError> {
    let Some(inst) = st.instance() else {
        return Ok(Response::json(400, json!({"error": "no session"})));
    };
    let dom = st.ext::<DomState>();
    dom.sync_instance(&inst);
    if let Some(d) = dom.dialog_source() {
        d.reassert(st.clone()).await;
    }
    let (pending_dialog, _) = dialogs(&dom);
    if pyfmt::truthy(&pending_dialog) {
        let cached = dom.cached_summary();
        let last_url = st.session.lock().unwrap().last_url.clone();
        let url = cached.as_ref().map(|c| c.url.clone()).filter(|u| !u.is_empty()).or(last_url);
        let (_, last_dialog) = dialogs(&dom);
        let browser_dead = st.session.lock().unwrap().browser_dead;
        return Ok(Response::ok(json!({
            "url": opt_str(url),
            "title": opt_str(cached.map(|c| c.title)),
            "dom_truncated": false, "dom": "", "cross_origin_frames": [],
            "synthetic_index_base": SYNTHETIC_BASE, "tab_lost": false,
            "soft_block_suspected": false,
            "diagnostics": diagnostics_default(),
            "browser_dead": browser_dead,
            "memory_keys": memory_keys(&st),
            "pending_dialog": pending_dialog,
            "last_dialog": last_dialog,
            "note": "a JS dialog is pending (see pending_dialog); the page is blocked until resolve_dialog runs, so the full DOM build is skipped here.",
        })));
    }
    if req
        .query_get("lite")
        .is_some_and(|v| matches!(v.to_lowercase().as_str(), "1" | "true" | "yes"))
    {
        return state_lite(&st, &inst).await;
    }
    let fetched = {
        let _lock = st.locks.state_fetch.lock().await;
        wait_for(state_fetch_timeout(), fetch_state_and_text(st.clone(), inst.clone())).await
    };
    let summary = match fetched {
        Ok(r) => r?,
        Err(Elapsed) => {
            let cached = dom.cached_summary();
            let last_url = st.session.lock().unwrap().last_url.clone();
            let cached_url = cached.as_ref().map(|c| c.url.clone()).filter(|u| !u.is_empty()).or(last_url);
            let tab_lost = tab_lost_note(&st, cached_url.as_deref().unwrap_or("")).is_some();
            let (pending, last) = dialogs(&dom);
            return Ok(Response::ok(json!({
                "url": opt_str(cached_url),
                "title": opt_str(cached.map(|c| c.title)),
                "dom_truncated": false,
                "dom": "",
                "cross_origin_frames": [],
                "synthetic_index_base": SYNTHETIC_BASE,
                "tab_lost": tab_lost,
                "soft_block_suspected": false,
                "diagnostics": diagnostics_default(),
                "pending_dialog": pending,
                "last_dialog": last,
                "state_pending": true,
                "note": format!(
                    "browser state fetch exceeded {}s -- likely queued behind an in-flight navigation still waiting on page-readiness lifecycle events (check the daemon log for a \"Page readiness timeout\" WARNING around now). Showing the last confirmed state; retry shortly for the fresh one.",
                    py::fixed(state_fetch_timeout(), 0)
                ),
            })));
        }
    };
    let StateSummary { url, title, mut text } = summary;
    let url = Some(url).filter(|u| !u.is_empty());
    let mut title = Some(title);
    if let Some(u) = url.as_ref().filter(|u| u.starts_with("http")) {
        st.session.lock().unwrap().last_url = Some(u.clone());
    }
    let page = inst.focused_page().await.ok();
    let sid = page.as_ref().map(|p| p.session_id().to_string());
    if let (Some(sid), true) = (&sid, url.as_deref().is_some_and(|u| u.starts_with("http"))) {
        let r = wait_for(
            state_substep_timeout(),
            inst.cdp().send(
                "Runtime.evaluate",
                json!({"expression": "document.title", "returnByValue": true}),
                Some(sid),
            ),
        )
        .await;
        if let Ok(Ok(tr)) = r {
            if let Some(t) = tr.get("result").and_then(|r| r.get("value")).and_then(Value::as_str) {
                if !t.is_empty() {
                    title = Some(t.to_string());
                }
            }
        }
    }
    let mut frame_index = BTreeMap::new();
    let mut xorigin: Vec<XoFrame> = Vec::new();
    if let Some(sid) = &sid {
        if let Ok((t, f, x)) = gather_cross_origin_frames(&st, &inst, sid, url.as_deref(), text.clone()).await {
            text = t;
            frame_index = f;
            xorigin = x;
        }
    }
    dom.publish_frame_index(frame_index);
    let diag = match &sid {
        Some(sid) => wait_for(state_substep_timeout(), soft_block_diag(inst.cdp(), sid))
            .await
            .unwrap_or_else(|_| soft_block_diag_default()),
        None => soft_block_diag_default(),
    };
    let (pending, last) = dialogs(&dom);
    let history: Vec<Value> = {
        let h = st.history.lock().unwrap();
        let acts: Vec<Value> = h
            .iter()
            .filter(|r| r.get("via").and_then(Value::as_str) == Some("act"))
            .cloned()
            .collect();
        let start = acts.len().saturating_sub(30);
        acts[start..].to_vec()
    };
    let browser_dead = st.session.lock().unwrap().browser_dead;
    let mut out = Map::new();
    out.insert("url".into(), opt_str(url.clone()));
    out.insert("title".into(), opt_str(title.take()));
    out.insert("dom_truncated".into(), Value::Bool(py::len(&text) > MAX_DOM_CHARS));
    out.insert("dom".into(), Value::String(py::head(&text, MAX_DOM_CHARS)));
    out.insert(
        "cross_origin_frames".into(),
        Value::Array(xorigin.into_iter().map(Value::Object).collect()),
    );
    out.insert("synthetic_index_base".into(), json!(SYNTHETIC_BASE));
    out.insert(
        "tab_lost".into(),
        Value::Bool(tab_lost_note(&st, url.as_deref().unwrap_or("")).is_some()),
    );
    out.insert("browser_dead".into(), Value::Bool(browser_dead));
    out.insert("memory_keys".into(), json!(memory_keys(&st)));
    out.insert("pending_dialog".into(), pending);
    out.insert("last_dialog".into(), last);
    out.insert("loop".into(), loop_signal(&history));
    {
        let v = st.visual.lock().unwrap();
        if v.fp.is_some() {
            out.insert(
                "visual".into(),
                json!({
                    "unchanged_shots": v.unchanged_shots,
                    "actions_since_visual_change": v.acts as i64 - v.acts_at_change as i64,
                }),
            );
        }
    }
    for (k, v) in diag {
        out.insert(k, v);
    }
    {
        let mut note = st.observer_note.lock().unwrap();
        if note.text.as_deref().is_some_and(|t| !t.is_empty()) && !note.delivered {
            out.insert(
                "observer_note".into(),
                json!({"text": note.text.clone(), "ts": note.ts}),
            );
            note.delivered = true;
        }
    }
    Ok(Response::ok(Value::Object(out)))
}

// ---------------------------------------------------------------------------
// bounded_read (local shim until WP7's control::bounded lands)

/// pyris: `_DEAD_BROWSER_SIGNS`.
const DEAD_BROWSER_SIGNS: [&str; 6] = [
    "SessionManager not initialized",
    "Expected at least one handler to return a non-None result",
    "CDP still not connected",
    "Reconnection failed",
    "Root CDP client not initialized",
    "Client is stopping",
];

/// pyris: `_best_effort_stop_loading()` (5 s per step, never fails).
pub async fn best_effort_stop_loading(st: &DaemonState) {
    let Some(inst) = st.instance() else {
        return;
    };
    let Ok(Ok(page)) = wait_for(5.0, inst.focused_page()).await else {
        return;
    };
    let sid = page.session_id().to_string();
    let _ = wait_for(5.0, inst.cdp().send("Page.stopLoading", Value::Null, Some(&sid))).await;
    let _ = wait_for(5.0, inst.cdp().send("Runtime.terminateExecution", Value::Null, Some(&sid))).await;
}

/// pyris: `bounded_read(handler)`: `?timeout=` (default 25 s), a 504 with
/// an automatic stop_loading on timeout, a JSON 500 on any other
/// exception. (Without the latency record, which WP7's version writes.)
pub async fn bounded_read<F>(st: Arc<DaemonState>, req: Request, f: F) -> Response
where
    F: FnOnce(Arc<DaemonState>, Request) -> BoxFuture<'static, Result<Response, HandlerError>>,
{
    let t = req
        .query_get("timeout")
        .map(|v| pyfmt::py_float(&Value::String(v.to_string())))
        .unwrap_or(Some(default_read_timeout()))
        .unwrap_or(default_read_timeout());
    let (method, path) = (req.method.clone(), req.path.clone());
    let r = wait_for(t, f(st.clone(), req)).await;
    match r {
        Ok(Ok(resp)) => resp,
        Ok(Err(HandlerError::Timeout)) | Err(Elapsed) => {
            best_effort_stop_loading(&st).await;
            Response::json(
                504,
                json!({
                    "ok": false, "error": "timeout",
                    "message": format!(
                        "{method} {path} exceeded {}s — the browser was likely blocked by an in-flight navigation to an unresponsive page, or by the page's own script hogging its JS thread (heavy ad/tracking JS). A stop_loading was issued automatically to recover the session; retry now. If the page is just genuinely heavy, recovery can still take real wall-clock time (its script has to actually finish or yield) — keep retrying rather than assuming one retry must succeed. Pass ?timeout=N if the page is merely slow.",
                        py::fixed(t, 0)
                    ),
                }),
            )
        }
        Ok(Err(HandlerError::Exception { type_name, message })) => {
            best_effort_stop_loading(&st).await;
            let error = format!("{type_name}: {message}");
            let mut body = Map::new();
            body.insert("ok".into(), Value::Bool(false));
            body.insert("error".into(), Value::String(error.clone()));
            body.insert(
                "message".into(),
                Value::String(format!(
                    "{method} {path} failed: {error}. A stop_loading was issued automatically in case the browser session was left in a bad state; retry now."
                )),
            );
            if DEAD_BROWSER_SIGNS.iter().any(|s| error.contains(s)) {
                st.session.lock().unwrap().browser_dead = true;
                body.insert("browser_dead".into(), Value::Bool(true));
                body.insert(
                    "message".into(),
                    Value::String(format!(
                        "{method} {path} failed: the browser behind this session is gone (Chrome exited or its CDP socket closed and reconnection failed): no action or read can succeed until the session is recreated -- POST /stop, then POST /start, then navigate again (page state is lost)."
                    )),
                );
            }
            Response::json(500, Value::Object(body))
        }
    }
}

/// Install GET /state (pyris: `app.router.add_get('/state', state)`).
pub fn register(router: &mut Router) {
    router.set(
        "GET",
        "/state",
        handler(|st, req| async move { bounded_read(st, req, |st, req| Box::pin(state(st, req))).await }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::launch::LaunchConfig;

    #[test]
    fn origins_follow_urlsplit() {
        assert_eq!(origin("http://a.test:8080/x?y#z"), "http://a.test:8080");
        assert_eq!(origin("HTTPS://Example.com"), "https://Example.com");
        assert_eq!(origin("about:blank"), "about://");
        assert_eq!(origin("data:text/html,hi"), "data://");
        assert_eq!(origin("//host/p"), "://host");
        assert_eq!(origin("http://[::1]:80/"), "http://[::1]:80");
        assert_eq!(origin("http://[::1/"), "http://[::1/");
        assert_eq!(origin("http://[zz]/"), "http://[zz]/");
        assert_eq!(origin("  http://a\t.test/"), "http://a.test");
        assert_eq!(origin("1http://x/"), "://");
    }

    #[test]
    fn loop_signal_runs_and_cycles() {
        let rec = |a: &str| json!({"action": a, "params": "{}", "url": "u", "via": "act"});
        let v: Vec<Value> = ["a", "a", "a"].iter().map(|a| rec(a)).collect();
        assert_eq!(
            loop_signal(&v),
            json!({"longest_identical_run": 3, "repeating_cycle": null})
        );
        let v: Vec<Value> = ["a"; 6].iter().map(|a| rec(a)).collect();
        assert_eq!(
            loop_signal(&v),
            json!({"longest_identical_run": 6, "repeating_cycle": 2})
        );
        let v: Vec<Value> = ["a", "b", "a", "b", "a", "b"].iter().map(|a| rec(a)).collect();
        assert_eq!(
            loop_signal(&v),
            json!({"longest_identical_run": 1, "repeating_cycle": 2})
        );
        let v: Vec<Value> = ["a", "b", "c"].iter().map(|a| rec(a)).collect();
        assert_eq!(
            loop_signal(&v),
            json!({"longest_identical_run": 1, "repeating_cycle": null})
        );
        assert_eq!(
            pyfmt::py_json(&loop_signal(&[])),
            r#"{"longest_identical_run": 0, "repeating_cycle": null}"#
        );
    }

    #[test]
    fn probe_lines() {
        let e = json!({"tag": "button", "id": "btn", "role": null, "text": "", "selector": "#btn"});
        assert_eq!(probe_line(&e, 100000), "\t[100000]<button id=btn>btn />");
        let e = json!({"tag": "input", "id": null, "role": "textbox", "text": "é".repeat(70), "selector": "x"});
        assert_eq!(
            probe_line(&e, 100001),
            format!("\t[100001]<input role=textbox>{} />", "é".repeat(60))
        );
    }

    #[tokio::test]
    async fn no_session_is_400_and_the_route_is_installed() {
        let st = DaemonState::for_config(LaunchConfig::default());
        let mut router = Router::with_stubs();
        register(&mut router);
        let resp = router.dispatch(st, Request::get("/state")).await;
        assert_eq!(resp.status, 400);
        assert_eq!(resp.json_value(), Some(&json!({"error": "no session"})));
    }

    #[tokio::test]
    async fn bounded_read_bodies() {
        let st = DaemonState::for_config(LaunchConfig::default());
        let resp = bounded_read(st.clone(), Request::get("/state").with_query("timeout", "0.05"), |_, _| {
            Box::pin(async {
                tokio::time::sleep(Duration::from_secs(5)).await;
                Ok(Response::ok(json!({})))
            })
        })
        .await;
        assert_eq!(resp.status, 504);
        let body = resp.json_value().unwrap();
        assert_eq!(body["error"], "timeout");
        assert!(body["message"].as_str().unwrap().starts_with("GET /state exceeded 0s — the browser"));
        let resp = bounded_read(st.clone(), Request::get("/state"), |_, _| {
            Box::pin(async { Err(HandlerError::exception("RuntimeError", "Client is stopping")) })
        })
        .await;
        assert_eq!(resp.status, 500);
        let body = resp.json_value().unwrap();
        assert_eq!(body["error"], "RuntimeError: Client is stopping");
        assert_eq!(body["browser_dead"], true);
        assert!(st.session.lock().unwrap().browser_dead);
    }

    #[test]
    fn tab_lost() {
        let st = DaemonState::for_config(LaunchConfig::default());
        assert!(tab_lost_note(&st, "about:blank").is_none());
        st.session.lock().unwrap().last_url = Some("http://x.test/".into());
        assert_eq!(
            tab_lost_note(&st, "").as_deref(),
            Some("active tab is now blank; last page was http://x.test/. The browser may have restarted — re-navigate before trusting recent actions.")
        );
        assert!(tab_lost_note(&st, "http://y.test/").is_none());
    }
}
