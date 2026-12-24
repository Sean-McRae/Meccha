//! The owner lock (Part A §6): who may drive the browser, the co-driver
//! set, the liveness verdict a refused caller reads, and the two routes that
//! change ownership without touching the browser, `/handoff` and
//! `/heartbeat` (§18).
//!
//! Client identity is the `X-Pyris-Client` header over HTTP and the agent's
//! own id in the Meccha tool (see `src/tools/browser.rs`): every Meccha agent
//! and subagent is one client id, and the main agent owns the browser.

use super::super::daemon_state::{now, DaemonState, OwnerState};
use super::super::dispatch::{Request, Response};
use super::super::pyfmt::{py_round, truthy};
use serde_json::{json, Map, Value};
use std::sync::{Arc, OnceLock};

/// pyris: `_DASHBOARD_VIEWER_CLIENT_ID`: the read-only observer identity.
pub const DASHBOARD_VIEWER_CLIENT_ID: &str = "pyris-ux-dashboard";
/// pyris: `_LIFECYCLE_ROUTES`: routes a co-driver may not call.
pub const LIFECYCLE_ROUTES: &[&str] = &["/start", "/stop", "/handoff"];
/// pyris: `_HEARTBEAT_MISSED_BEATS`.
pub const HEARTBEAT_MISSED_BEATS: u64 = 3;
const DEFAULT_HEARTBEAT_INTERVAL_S: f64 = 30.0;

/// pyris: `_HEARTBEAT_INTERVAL_S` (`PYRIS_HEARTBEAT_INTERVAL`, default 30,
/// read once per process like Pyris's module constant; an unparseable value
/// falls back to 30 instead of crashing at import).
pub fn heartbeat_interval_s() -> f64 {
    static V: OnceLock<f64> = OnceLock::new();
    *V.get_or_init(|| parse_interval(std::env::var("PYRIS_HEARTBEAT_INTERVAL").ok().as_deref()))
}

fn parse_interval(raw: Option<&str>) -> f64 {
    raw.and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite())
        .unwrap_or(DEFAULT_HEARTBEAT_INTERVAL_S)
}

/// pyris: `_client_id`: the header (or the agent id), `anonymous` when empty.
pub fn client_id(req: &Request) -> &str {
    if req.client_id.is_empty() {
        "anonymous"
    } else {
        &req.client_id
    }
}

/// pyris: `_human_delta`: `30s`, `1m35s`, `1h02m` (truncated, never negative).
pub fn human_delta(seconds: f64) -> String {
    let s = if seconds.is_finite() { seconds.trunc().max(0.0) as u64 } else { 0 };
    if s < 60 {
        format!("{s}s")
    } else if s < 3600 {
        format!("{}m{:02}s", s / 60, s % 60)
    } else {
        format!("{}h{:02}m", s / 3600, (s % 3600) / 60)
    }
}

fn nonzero(v: Option<f64>) -> Option<f64> {
    v.filter(|t| *t != 0.0)
}

/// pyris: `_owner_liveness`: one snapshot of the owner's clocks, keys in
/// Pyris's order (they are spread into the 423 body as is).
pub fn owner_liveness_at(o: &OwnerState, now: f64, interval: f64) -> Map<String, Value> {
    let stale_after = interval * HEARTBEAT_MISSED_BEATS as f64;
    let ago = |t: Option<f64>| nonzero(t).map(|t| py_round(now - t, 1));
    let beat = nonzero(o.owner_last_beat);
    let verdict = match beat {
        Some(b) if now - b <= stale_after => "alive",
        Some(_) => "unresponsive",
        None => "unknown",
    };
    let mut m = Map::new();
    m.insert("owner_held_for_s".into(), json!(ago(o.owner_since)));
    m.insert("owner_idle_for_s".into(), json!(ago(o.owner_last_seen)));
    m.insert("owner_last_beat_s".into(), json!(ago(o.owner_last_beat)));
    m.insert("owner_beats".into(), json!(o.owner_beats));
    m.insert("heartbeat_interval_s".into(), json!(interval));
    m.insert("heartbeat_stale_after_s".into(), json!(stale_after));
    m.insert("owner_liveness".into(), json!(verdict));
    m
}

/// pyris: `_owner_liveness` over the live state.
pub fn owner_liveness(state: &DaemonState) -> Map<String, Value> {
    let o = state.owner.lock().unwrap().clone();
    owner_liveness_at(&o, now(), heartbeat_interval_s())
}

/// pyris: `_owner_liveness_note`: the verdict as prose (each non-empty
/// variant starts with a space; `--` is two ASCII hyphens).
pub fn owner_liveness_note(lv: &Map<String, Value>, interval: f64) -> String {
    let num = |k: &str| lv.get(k).and_then(Value::as_f64);
    let Some(held_for) = num("owner_held_for_s") else {
        return String::new();
    };
    let held = human_delta(held_for);
    let idle_for = num("owner_idle_for_s");
    let idle = idle_for.map(human_delta).unwrap_or_else(|| "never".into());
    let period = human_delta(interval);
    let beats = lv.get("owner_beats").and_then(Value::as_u64).unwrap_or(0);
    let stale_after = num("heartbeat_stale_after_s").unwrap_or(interval * HEARTBEAT_MISSED_BEATS as f64);
    let last_beat = num("owner_last_beat_s");
    match lv.get("owner_liveness").and_then(Value::as_str) {
        Some("alive") => format!(
            " The owner has held the browser for {held} and last beat {} ago (period {period}, {beats} \
             beats recorded). It is ALIVE -- a live owner beats whether or not it is doing anything, so this \
             is not a stale lock. Do not seize it; ask it to release, or wait.",
            human_delta(last_beat.unwrap_or(0.0))
        ),
        Some("unresponsive") => {
            let lb = last_beat.unwrap_or(0.0);
            let missed = if interval != 0.0 { (lb / interval).floor() as i64 } else { 0 };
            format!(
                " The owner has held the browser for {held} and last beat {} ago -- {missed} periods past the \
                 {period} it promised, after {beats} beats. It is DEAD or hung, not merely busy: a live owner \
                 keeps beating while it thinks. /start with force:true seizes it in one step.",
                human_delta(lb)
            )
        }
        _ if idle_for.is_some_and(|i| i <= stale_after) => format!(
            " The owner has held the browser for {held}, was last seen {idle} ago, and has never sent a \
             heartbeat -- it is running pre-heartbeat code, or is not an MCP client at all. Recent activity \
             means it is probably ALIVE; treat the lock as held and ask rather than seize."
        ),
        _ => format!(
            " The owner has held the browser for {held}, was last seen {idle} ago, and has never sent a \
             heartbeat, so there is no liveness signal to read either way. Held-for a long time with a long \
             idle means the owning session is probably gone rather than busy; seized-from is then the right \
             call, and /start with force:true does it in one step."
        ),
    }
}

/// pyris: `_locked_message`. The prefix never recommends seizing; only the
/// liveness note may.
pub fn locked_message(owner: &str, lv: &Map<String, Value>, interval: f64) -> String {
    format!(
        "browser is owned by another Pyris session (client {owner}); refusing to let a different client \
         touch it. your_client_id is your own id -- send it to the owner to be admitted as a co-driver that \
         may drive but not end the session. Whether to wait, to ask the owner to release, or to seize is the \
         liveness verdict's call, and that verdict is stated after this sentence.{}",
        owner_liveness_note(lv, interval)
    )
}

/// The `force` of a `POST /start` body, read the way the middleware reads
/// it: any parse failure or non-object is `false`; Python truthiness.
fn start_force(req: &Request) -> bool {
    let Some(raw) = &req.body else {
        return false;
    };
    match serde_json::from_slice::<Value>(raw) {
        Ok(Value::Object(m)) => m.get("force").is_some_and(truthy),
        _ => false,
    }
}

/// pyris: `owner_lock_middleware`. Runs before routing on every request,
/// WebSocket upgrades included; `Some` is the 423.
pub fn owner_lock_middleware(state: &DaemonState, req: &Request) -> Option<Response> {
    let caller = client_id(req).to_string();
    let owner = state.owner.lock().unwrap().owner.clone().filter(|o| !o.is_empty());
    // The read-only observer: every GET, and its own mailbox.
    if caller == DASHBOARD_VIEWER_CLIENT_ID
        && (req.method == "GET" || (req.method == "POST" && req.path == "/observer_note"))
    {
        return None;
    }
    let Some(owner) = owner else {
        return None;
    };
    if caller == owner {
        state.owner.lock().unwrap().owner_last_seen = Some(now());
        return None;
    }
    if state.session.lock().unwrap().instance.is_none() {
        return None;
    }
    let co_driver = state.owner.lock().unwrap().co_drivers.contains(&caller);
    if co_driver && !LIFECYCLE_ROUTES.contains(&req.path.as_str()) {
        return None;
    }
    let force = req.path == "/start" && req.method == "POST" && start_force(req);
    if force {
        return None;
    }
    let interval = heartbeat_interval_s();
    let lv = owner_liveness(state);
    let mut body = Map::new();
    body.insert("ok".into(), json!(false));
    body.insert("error".into(), json!("locked"));
    for (k, v) in &lv {
        body.insert(k.clone(), v.clone());
    }
    body.insert("owner".into(), json!(owner));
    body.insert("your_client_id".into(), json!(caller));
    body.insert("message".into(), json!(locked_message(&owner, &lv, interval)));
    Some(Response::json(423, Value::Object(body)))
}

/// The middleware as a [`super::super::dispatch::Middleware`].
pub fn middleware() -> super::super::dispatch::Middleware {
    Arc::new(owner_lock_middleware)
}

/// `await req.json()` with Pyris's `except Exception: body = {}`: `None`
/// when the body parsed to a non-object (the handler's `body.get` would
/// raise, an aiohttp HTML 500).
pub(crate) fn lenient_json(req: &Request) -> Option<Map<String, Value>> {
    let Some(raw) = &req.body else {
        return Some(Map::new());
    };
    match serde_json::from_slice::<Value>(raw) {
        Ok(Value::Object(m)) => Some(m),
        Ok(_) => None,
        Err(_) => Some(Map::new()),
    }
}

/// pyris: `handoff` (POST /handoff): transfer ownership, or admit/revoke a
/// co-driver (`co`, `remove`). Authorisation is the middleware's.
pub async fn handoff(state: Arc<DaemonState>, req: Request) -> Response {
    if state.session.lock().unwrap().instance.is_none() {
        return Response::json(400, json!({"error": "no session; POST /start first"}));
    }
    let Some(body) = lenient_json(&req) else {
        return Response::server_error();
    };
    let to = match body.get("to") {
        Some(Value::String(s)) if !s.trim().is_empty() => s.trim().to_string(),
        _ => {
            return Response::json(
                400,
                json!({"ok": false, "error": "missing \"to\" (new owner client id)"}),
            )
        }
    };
    if to == DASHBOARD_VIEWER_CLIENT_ID {
        return Response::json(
            400,
            json!({"ok": false, "error": format!(
                "cannot hand off to '{DASHBOARD_VIEWER_CLIENT_ID}' -- that client id is permanently \
                 read-only and can never drive or release ownership again")}),
        );
    }
    if body.get("co").is_some_and(truthy) {
        let mut o = state.owner.lock().unwrap();
        if body.get("remove").is_some_and(truthy) {
            o.co_drivers.remove(&to);
        } else {
            o.co_drivers.insert(to.clone());
        }
        let co: Vec<&String> = o.co_drivers.iter().collect();
        return Response::ok(json!({"ok": true, "co_driver": to, "co_drivers": co,
                                   "owner": o.owner, "transferred": false}));
    }
    // Never in the middle of an in-flight dispatch.
    let _act = state.locks.act.lock().await;
    let prev = {
        let mut o = state.owner.lock().unwrap();
        let prev = o.owner.replace(to.clone());
        let t = now();
        o.owner_since = Some(t);
        o.owner_last_seen = Some(t);
        // The heartbeat clock belongs to the owner, not to the browser.
        o.owner_last_beat = None;
        o.owner_beats = 0;
        prev
    };
    Response::ok(json!({"ok": true, "owner": to, "previous_owner": prev}))
}

/// pyris: `heartbeat` (POST /heartbeat): recorded only from the owner.
pub async fn heartbeat(state: Arc<DaemonState>, req: Request) -> Response {
    let cid = client_id(&req).to_string();
    let mut o = state.owner.lock().unwrap();
    let is_owner = o.owner.as_deref().is_some_and(|w| !w.is_empty() && w == cid);
    if is_owner {
        o.owner_last_beat = Some(now());
        o.owner_beats += 1;
    }
    Response::ok(json!({
        "ok": true,
        "recorded": is_owner,
        "owner": o.owner,
        "owner_beats": o.owner_beats,
        "interval_s": heartbeat_interval_s(),
        "stale_after_beats": HEARTBEAT_MISSED_BEATS,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owner_at(now: f64, held: f64, idle: Option<f64>, beat: Option<f64>, beats: u64) -> OwnerState {
        OwnerState {
            owner: Some("A".into()),
            owner_since: Some(now - held),
            owner_last_seen: idle.map(|i| now - i),
            owner_last_beat: beat.map(|b| now - b),
            owner_beats: beats,
            ..Default::default()
        }
    }

    #[test]
    fn human_delta_formats() {
        assert_eq!(human_delta(30.0), "30s");
        assert_eq!(human_delta(95.0), "1m35s");
        assert_eq!(human_delta(3725.0), "1h02m");
        assert_eq!(human_delta(-4.0), "0s");
        assert_eq!(human_delta(59.9), "59s");
    }

    // pyris tests: test_owner_lock_liveness.py (unit half)
    #[test]
    fn liveness_alive_unresponsive_unknown() {
        let t = 1_000_000.0;
        let lv = owner_liveness_at(&owner_at(t, 600.0, Some(5.0), Some(10.0), 20), t, 30.0);
        let keys: Vec<&String> = lv.keys().collect();
        assert_eq!(
            keys,
            [
                "owner_held_for_s",
                "owner_idle_for_s",
                "owner_last_beat_s",
                "owner_beats",
                "heartbeat_interval_s",
                "heartbeat_stale_after_s",
                "owner_liveness"
            ]
        );
        assert_eq!(lv["owner_liveness"], "alive");
        assert_eq!(lv["heartbeat_stale_after_s"], json!(90.0));
        let note = owner_liveness_note(&lv, 30.0);
        assert!(note.starts_with(" The owner has held the browser for 10m00s and last beat 10s ago"));
        assert!(note.contains("(period 30s, 20 beats recorded)"));
        assert!(note.contains("ALIVE") && note.contains("Do not seize it"));

        let lv = owner_liveness_at(&owner_at(t, 600.0, Some(200.0), Some(200.0), 3), t, 30.0);
        assert_eq!(lv["owner_liveness"], "unresponsive");
        let note = owner_liveness_note(&lv, 30.0);
        assert!(note.contains("last beat 3m20s ago -- 6 periods past the 30s it promised, after 3 beats"));
        assert!(note.contains("DEAD or hung"));

        let lv = owner_liveness_at(&owner_at(t, 60.0, Some(5.0), None, 0), t, 30.0);
        assert_eq!(lv["owner_liveness"], "unknown");
        assert_eq!(lv["owner_last_beat_s"], Value::Null);
        let note = owner_liveness_note(&lv, 30.0);
        assert!(note.contains("probably ALIVE"));

        let lv = owner_liveness_at(&owner_at(t, 7200.0, Some(3600.0), None, 0), t, 30.0);
        let note = owner_liveness_note(&lv, 30.0);
        assert!(note.contains("no liveness signal to read either way"));
        assert!(note.contains("was last seen 1h00m ago"));

        let lv = owner_liveness_at(&owner_at(t, 7200.0, None, None, 0), t, 30.0);
        assert!(owner_liveness_note(&lv, 30.0).contains("was last seen never ago"));

        let empty = owner_liveness_at(&OwnerState::default(), t, 30.0);
        assert_eq!(owner_liveness_note(&empty, 30.0), "");
    }

    #[test]
    fn locked_message_never_recommends_seizing_in_its_prefix() {
        let t = 1_000_000.0;
        let lv = owner_liveness_at(&owner_at(t, 600.0, Some(5.0), Some(10.0), 20), t, 30.0);
        let msg = locked_message("A", &lv, 30.0);
        let prefix = msg.split("that verdict is stated after this sentence.").next().unwrap();
        assert!(!prefix.contains("force"));
        assert!(msg.contains("your_client_id") && msg.contains("co-driver"));
        assert!(msg.starts_with("browser is owned by another Pyris session (client A);"));
    }

    #[test]
    fn interval_parse() {
        assert_eq!(parse_interval(None), 30.0);
        assert_eq!(parse_interval(Some(" 5 ")), 5.0);
        assert_eq!(parse_interval(Some("x")), 30.0);
    }
}
