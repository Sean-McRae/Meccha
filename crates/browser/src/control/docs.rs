//! The documentation half of the /start contract: one line per endpoint, the action docs from the
//! registry, the key names, and the agent-facing
//! contract text (`browse.md`, adapted to the Meccha `Browser` tool).

use super::super::dispatch::ROUTES;
use super::Wiring;
use serde_json::{Map, Value};

/// The agent contract: `browse.md`, its HTTP and
/// curl wording turned into `Browser` tool calls, same content. The tool's
/// `help` action returns it.
pub const BROWSE_CONTRACT: &str = include_str!("browse.md");
/// What an agent needs before its first call (`help`); [`BROWSE_CONTRACT`]
/// has the rest.
pub const GUIDE: &str = include_str!("guide.md");

/// Keyed `"METHOD /path"`.
pub fn endpoint_doc(key: &str) -> &'static str {
    match key {
        "POST /start" => "launch the stealth browser (idempotent for the owning client; force:true restarts); returns this contract",
        "POST /act" => "{action, params} -> run one action (see action_docs); batch runs many in one call",
        "GET /state" => {
            "url/title/indexed DOM (click{index} targets, cross-origin frames included), memory_keys, loop + \
             visual signals; ?lite=1 = fast visible-element boxes of the main frame"
        }
        "GET /shot" => {
            "screenshot -> {path, visual{changed_since_last_shot,...}}; ?clip=x,y,w,h \
             ?clip_index=N ?scale=F ?marks=1 (Set-of-Mark labels) ?fresh=1 (lossless PNG)"
        }
        "GET /decode" => "server-side QR/barcode/datamatrix decode of the viewport or ?clip=/?clip_index=",
        "GET /diff" => "?shot_a=&shot_b= (paths from /shot) -> changed regions as boxes + a heatmap PNG",
        "GET /align" => {
            "?img_a=&img_b= -> the pixel offset where image B best matches inside image A (template matching: \
             jigsaw pieces, find-this-sprite)"
        }
        "GET /apis" => "HTTPS requests recorded in the session HAR (API calls the page made)",
        "GET /downloads" => "files the browser downloaded this session, with paths",
        "GET /console" => "console.log/warn/error and uncaught exceptions captured from the page",
        "GET /events" => "what happened in all tabs, oldest first: tabs, titles, dialogs, downloads, sound, texts that came and went; ?n= the last ones",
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
            "liveness beacon for the owning client; the `Browser` tool sends it automatically while it owns the \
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

/// Every GET/POST route in router order.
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

/// The contract's `KEY_MAP` names, sorted: the `keys` list until the input
/// package's `valid_keys` is wired ([`Wiring::set_keys`]).
const FALLBACK_KEYS: &[&str] = &[
    "alt", "arrowdown", "arrowleft", "arrowright", "arrowup", "backquote", "backslash", "backspace",
    "bracketleft", "bracketright", "capslock", "comma", "control", "ctrl", "delete", "end", "enter", "equal",
    "esc", "escape", "f1", "f10", "f11", "f12", "f2", "f3", "f4", "f5", "f6", "f7", "f8", "f9", "home",
    "insert", "meta", "minus", "pagedown", "pageup", "period", "quote", "semicolon", "shift", "slash",
    "space", "tab",
];

pub fn valid_keys(w: &Wiring) -> Vec<String> {
    match w.keys() {
        Some(f) => f(),
        None => FALLBACK_KEYS.iter().map(|s| s.to_string()).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_route_is_documented() {
        let eps = endpoint_docs();
        assert_eq!(eps.len(), ROUTES.len());
        assert!(eps.values().all(|v| !v.as_str().unwrap().is_empty()), "{eps:?}");
        assert_eq!(eps.keys().next().unwrap(), "POST /start");
        let w = Wiring::default();
        let keys = valid_keys(&w);
        let mut sorted = keys.clone();
        sorted.sort();
        assert_eq!(keys, sorted);
    }
}
