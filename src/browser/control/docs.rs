//! The documentation half of the /start contract (Part A §14, Part G Part
//! 5): one line per endpoint and per `/stream` op, the action docs from the
//! registry, the key names, the `stream_client` recipe, and the agent-facing
//! contract text (`browse.md`, adapted to the Meccha `Browser` tool).

use super::super::dispatch::ROUTES;
use super::Wiring;
use serde_json::{Map, Value};

/// The agent contract: Pyris's `.claude/commands/browse.md`, its HTTP and
/// curl wording turned into `Browser` tool calls, same content. The tool's
/// `help` action returns it.
pub const BROWSE_CONTRACT: &str = include_str!("browse.md");

/// pyris: `_STREAM_OPS`.
pub const STREAM_OPS: &[&str] = &[
    "ping",
    "frame",
    "sample",
    "region",
    "motion",
    "wait_change",
    "wait_stable",
    "act",
    "probe_install",
    "probe_read",
    "probe_stop",
];

/// pyris: `_STREAM_OP_DOCS` (verbatim).
pub fn stream_op_doc(op: &str) -> &'static str {
    match op {
        "ping" => "-> {ts, frame, age_ms}: round trip + latest frame stamp",
        "frame" => "-> {frame, ts, age_ms, w, h, scale}: the latest pushed frame (JPEG kept in memory, ~20ms cadence)",
        "sample" => "{points:[[x,y],...]} -> {rgb:[[r,g,b],...]} at those viewport-px points on the latest frame",
        "region" => "{x,y,w,h,crop?} -> {hash, mean, crop (b64 PNG when crop:true)} of that viewport rect",
        "motion" => {
            "{x?,y?,w?,h?,threshold?,min_area?,window_ms?} -> {regions:[{x,y,w,h,area}] largest-first, \
             changed_fraction, scrolling, dt_ms}: what moved since the previous frame (or within window_ms) -- \
             the player, a falling piece, an enemy, a cursor -- no per-game pixel calibration"
        }
        "wait_change" => {
            "{x,y,w,h,timeout?,hash?} -> blocks until the region differs from hash (default: now) or timeout -> \
             {changed, hash, frame, elapsed_ms}"
        }
        "wait_stable" => {
            "{x,y,w,h,quiet_ms?=80,timeout?} -> blocks until the region stopped changing for quiet_ms (an \
             animation finished) -> {stable, hash, frames, elapsed_ms}"
        }
        "act" => "{action, params} -> exactly what POST /act returns, over the open socket (no HTTP per step)",
        "probe_install" => {
            "{code, max?} installs YOUR sampler, a JS function (t, n) => value, run on every animation frame in \
             an isolated world the page cannot see; buffers up to max (600) results"
        }
        "probe_read" => "-> {samples:[[t, value],...]} buffered since the last read",
        "probe_stop" => "removes the installed sampler",
        _ => "",
    }
}

/// pyris: `_ENDPOINT_DOCS` (verbatim), keyed `"METHOD /path"`.
pub fn endpoint_doc(key: &str) -> &'static str {
    match key {
        "POST /start" => "launch the stealth browser (idempotent for the owning client; force:true restarts); returns this contract",
        "POST /act" => "{action, params} -> run one action (see action_docs); batch runs many in one call",
        "GET /state" => {
            "url/title/indexed DOM (click{index} targets, cross-origin frames included), memory_keys, loop + \
             visual signals; ?lite=1 = fast visible-element boxes of the main frame"
        }
        "GET /shot" => {
            "screenshot -> {path, visual{changed_since_last_shot,...}, frame{age_ms}}; ?clip=x,y,w,h \
             ?clip_index=N ?scale=F ?marks=1 (Set-of-Mark labels) ?fresh=1 (lossless PNG)"
        }
        "GET /decode" => "server-side QR/barcode/datamatrix decode of the viewport or ?clip=/?clip_index=",
        "GET /diff" => "?shot_a=&shot_b= (paths from /shot) -> changed regions as boxes + a heatmap PNG",
        "GET /align" => {
            "?img_a=&img_b= -> the pixel offset where image B best matches inside image A (template matching: \
             slider captchas, jigsaw pieces, find-this-sprite)"
        }
        "GET /screencast" => "WebSocket: every pushed frame as base64 JPEG (dashboard viewer)",
        "GET /stream" => "WebSocket: the ~20ms perceive/act channel (see stream_ops / stream_op_docs / stream_client)",
        "GET /apis" => "HTTPS requests recorded in the session HAR (API calls the page made)",
        "GET /downloads" => "files the browser downloaded this session, with paths",
        "GET /console" => "console.log/warn/error and uncaught exceptions captured from the page",
        "POST /js" => {
            "{code, frame_id?} -> evaluate JS in the main document or inside that frame (isolated world; DOM \
             yes, page globals no)"
        }
        "GET /tabs" => "open tabs with ids/urls/titles",
        "GET /frames" => "every frame incl. cross-origin, with frame_id for /js and for key actions",
        "GET /focus" => "which element/frame has keyboard focus right now",
        "GET /fetch" => "?url= fetch a URL with the session cookies (no page navigation)",
        "POST /observer_note" => "observer-only: attach a note to the session timeline",
        "POST /handoff" => {
            "transfer ownership to another client id ({\"to\": id}), or admit it as a co-driver that may drive \
             but not end the session ({\"to\": id, \"co\": true})"
        }
        "POST /heartbeat" => {
            "liveness beacon for the owning client; pyris_mcp.py sends it automatically while it owns the \
             browser, so you normally never call it. Recorded only from the owner, and it is what lets a refused \
             client tell a dead owner from a busy one -- see the owner_held_for_s / owner_idle_for_s fields on a \
             423"
        }
        "GET /memory" => "persisted key/value store for goal/plan/progress (survives /stop and restarts)",
        "POST /memory" => "{key, value|append} write or append to the store",
        "GET /history" => "?n=50 -> the last actions with params/ok/ms, plus the repetition signal",
        "POST /stop" => "close the browser (always finishes; a hung engine is force-killed)",
        _ => "",
    }
}

/// pyris: `_endpoint_docs`: every GET/POST route in router order.
pub fn endpoint_docs() -> Map<String, Value> {
    ROUTES
        .iter()
        .filter(|r| r.method == "GET" || r.method == "POST")
        .map(|r| {
            let key = format!("{} {}", r.method, r.path);
            let doc = endpoint_doc(&key).to_string();
            (key, Value::String(doc))
        })
        .collect()
}

/// `{op: doc}` for every stream op.
pub fn stream_op_docs() -> Map<String, Value> {
    STREAM_OPS
        .iter()
        .map(|op| (op.to_string(), Value::String(stream_op_doc(op).to_string())))
        .collect()
}

/// Pyris's `KEY_MAP` names, sorted: the `keys` list until the input
/// package's `valid_keys` is wired ([`Wiring::set_keys`]).
const FALLBACK_KEYS: &[&str] = &[
    "alt", "arrowdown", "arrowleft", "arrowright", "arrowup", "backquote", "backslash", "backspace",
    "bracketleft", "bracketright", "capslock", "comma", "control", "ctrl", "delete", "end", "enter", "equal",
    "esc", "escape", "f1", "f10", "f11", "f12", "f2", "f3", "f4", "f5", "f6", "f7", "f8", "f9", "home",
    "insert", "meta", "minus", "pagedown", "pageup", "period", "quote", "semicolon", "shift", "slash",
    "space", "tab",
];

/// pyris: `valid_keys()`.
pub fn valid_keys(w: &Wiring) -> Vec<String> {
    match w.keys() {
        Some(f) => f(),
        None => FALLBACK_KEYS.iter().map(|s| s.to_string()).collect(),
    }
}

/// The `stream_client` recipe. Over the loopback listener it is Pyris's
/// Python `SyncStream` one-liner pointed at this daemon (the Python client
/// is not part of the Rust build: `PYRIS_REFLEX_DIR` names the directory
/// holding `pyris_reflex.py`); in-process it is the `Browser` tool's
/// `stream` action, the same ops over the same channel.
pub fn stream_client(w: &Wiring, host: Option<&str>, owner: &str) -> String {
    if let Some(f) = w.stream_client() {
        return f(host, owner);
    }
    match host {
        Some(host) => {
            let dir = std::env::var("PYRIS_REFLEX_DIR")
                .ok()
                .filter(|d| !d.trim().is_empty())
                .unwrap_or_else(|| "<the directory holding pyris_reflex.py>".into());
            format!(
                "run with python3 (any Python 3 that has aiohttp installed): import sys; sys.path.insert(0, \
                 '{dir}'); from pyris_reflex import SyncStream; s = SyncStream('http://{host}', \
                 client_id='{owner}')  # plain blocking calls, no asyncio. s.frame() -> {{frame, age_ms, w, h}}; \
                 s.sample([(x, y), ...]) -> [[r, g, b], ...] at viewport px; s.region(x, y, w, h) -> {{hash, \
                 mean}}; s.motion(window_ms=250) -> {{regions: [{{x, y, w, h, area}}], scrolling}} = what moved \
                 in the last 250ms (the player, a falling piece, an enemy; no pixel calibration); \
                 s.wait_change(x, y, w, h, timeout=1.0) -> {{changed, ...}}; s.wait_stable(x, y, w, h); \
                 s.act('key_press', key='arrowleft') -> same as POST /act; s.run(policy, max_ticks=N) calls \
                 policy(s, tick) at frame speed until it returns None; s.close()."
            )
        }
        None => format!(
            "in-process: call the Browser tool with action \"stream\" and params {{op, ...}} (client_id='{owner}' \
             is implied by the calling agent). op \"frame\" -> {{frame, age_ms, w, h}}; \"sample\" {{points: [[x, \
             y], ...]}} -> [[r, g, b], ...] at viewport px; \"region\" {{x, y, w, h}} -> {{hash, mean}}; \
             \"motion\" {{window_ms: 250}} -> {{regions: [{{x, y, w, h, area}}], scrolling}} = what moved in the \
             last 250ms (the player, a falling piece, an enemy; no pixel calibration); \"wait_change\" {{x, y, w, \
             h, timeout: 1.0}} -> {{changed, ...}}; \"wait_stable\" {{x, y, w, h}}; \"act\" {{action: \
             \"key_press\", params: {{key: \"arrowleft\"}}}} -> same as the act path; for a frame-speed loop, \
             put the steps in one batch action."
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // pyris: test_start_docs.py (the static half)
    #[test]
    fn every_route_and_op_is_documented() {
        let eps = endpoint_docs();
        assert_eq!(eps.len(), ROUTES.len());
        assert!(eps.values().all(|v| !v.as_str().unwrap().is_empty()), "{eps:?}");
        assert_eq!(eps.keys().next().unwrap(), "POST /start");
        let ops = stream_op_docs();
        assert!(ops.values().all(|v| !v.as_str().unwrap().is_empty()));
        assert!(ops["motion"].as_str().unwrap().contains("no per-game pixel calibration"));
        let w = Wiring::default();
        let keys = valid_keys(&w);
        let mut sorted = keys.clone();
        sorted.sort();
        assert_eq!(keys, sorted);
        let sc = stream_client(&w, Some("127.0.0.1:8811"), "me");
        assert!(sc.contains("from pyris_reflex import SyncStream"));
        assert!(sc.contains("127.0.0.1:8811") && sc.contains("client_id='me'"));
        assert!(sc.split("run with ").nth(1).unwrap().split(' ').next().unwrap().contains("python"));
        for m in ["s.frame()", "s.sample(", "s.region(", "s.wait_change(", "s.act(", "s.run(", "s.close()"] {
            assert!(sc.contains(m), "{m}");
        }
    }
}
