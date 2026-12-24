//! The 11 `/stream` ops (Pyris Part C §3.3-§3.5): one request object in,
//! one reply object out, exactly as `stream_ws`'s per-message body builds
//! it. Every transport calls [`handle_request`]: the WebSocket loop
//! ([`super::ws::serve_stream`]), the in-process [`super::reflex::Stream`]
//! and the Meccha tool.

use super::frames::{crop_png, mean_box, region_box, region_hash, rgb_json};
use super::motion::{stream_motion, stream_wait_change_with, stream_wait_stable_with};
use super::pyval::{float_of, get_or, int_of_float, iter_of, mul_float, unpack2};
use super::{probe, screencast, stream_state};
use crate::browser::daemon_state::{now, DaemonState};
use crate::browser::pyfmt;
use crate::browser::traits::ActionError;
use base64::Engine as _;
use serde_json::{json, Map, Value};
use std::io::Write as _;
use std::sync::Arc;
use std::time::Instant;

/// `_STREAM_OPS`, in order (also /start's `stream_ops`).
pub const STREAM_OPS: [&str; 11] = [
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

/// The ops that first re-arm a stale cast (`_ensure_fresh_frame`).
const FRESH_OPS: [&str; 6] = ["frame", "sample", "region", "motion", "wait_change", "wait_stable"];

/// `DEFAULT_ACTION_TIMEOUT`.
pub const DEFAULT_ACTION_TIMEOUT: f64 = 60.0;

fn ok_map() -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("ok".into(), json!(true));
    m
}

fn fail(msg: impl Into<String>) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("ok".into(), json!(false));
    m.insert("error".into(), json!(msg.into()));
    m
}

/// One request as `stream_ws` answers it: pre-op freshness, the op, an op
/// exception as `{ok: false, error: "Type: msg"}`, then `id` and `op` set
/// last (overwriting same-named keys in place).
pub async fn handle_request(state: &Arc<DaemonState>, q: &Map<String, Value>, client_id: &str) -> Map<String, Value> {
    let op = q.get("op").cloned().unwrap_or(Value::Null);
    let mut out = match run_op(state, &op, q, client_id).await {
        Ok(m) => m,
        Err(e) => fail(e.to_string()),
    };
    out.insert("id".into(), q.get("id").cloned().unwrap_or(Value::Null));
    out.insert("op".into(), op);
    out
}

async fn run_op(
    state: &Arc<DaemonState>,
    op: &Value,
    p: &Map<String, Value>,
    client_id: &str,
) -> Result<Map<String, Value>, ActionError> {
    let name = op.as_str().unwrap_or("");
    let is_op = op.is_string();
    if is_op && FRESH_OPS.contains(&name) {
        screencast::ensure_fresh_frame(state, None).await;
    }
    let ss = stream_state(state);
    let store = &ss.frames;
    match (is_op, name) {
        (true, "ping") => {
            let mut out = ok_map();
            out.insert("ts".into(), json!(now()));
            out.extend(store.stamp(None));
            Ok(out)
        }
        (true, "frame") => {
            let img = store.latest()?;
            let mut out = Map::new();
            out.insert("ok".into(), json!(img.is_some()));
            out.extend(store.stamp(img.as_ref()));
            Ok(out)
        }
        (true, "sample") => op_sample(state, p),
        (true, "region") => op_region(state, p),
        (true, "motion") => stream_motion(store, p),
        (true, "wait_change") | (true, "wait_stable") => {
            let fresh = || -> futures_util::future::BoxFuture<'_, ()> {
                Box::pin(screencast::ensure_fresh_frame(state, None))
            };
            let rearm = Some((ss.config().frame_stale_ms / 1000.0, &fresh as _));
            if name == "wait_change" {
                stream_wait_change_with(store, p, rearm).await
            } else {
                stream_wait_stable_with(store, p, rearm).await
            }
        }
        (true, "probe_install") => probe::probe_install(state, p).await,
        (true, "probe_read") => probe::probe_read(state, p).await,
        (true, "probe_stop") => probe::probe_stop(state).await,
        (true, "act") => op_act(state, p, client_id).await,
        _ => {
            let mut out = fail(format!("unknown op {}", pyfmt::py_repr(op)));
            out.insert("ops".into(), json!(STREAM_OPS));
            Ok(out)
        }
    }
}

/// Op `sample`: `{points: [[x, y], ...]}` viewport px -> `{rgb: [[r, g, b], ...]}`.
fn op_sample(state: &DaemonState, p: &Map<String, Value>) -> Result<Map<String, Value>, ActionError> {
    let ss = stream_state(state);
    let Some(img) = ss.frames.latest()? else {
        return Ok(fail("no frame yet"));
    };
    let s = img.scale();
    let (w, h) = (img.img.width() as i64, img.img.height() as i64);
    let points = p.get("points").filter(|v| pyfmt::truthy(v)).cloned().unwrap_or(json!([]));
    let mut rgb = Vec::new();
    for pt in iter_of(&points)? {
        let (x, y) = unpack2(&pt)?;
        let px = int_of_float(mul_float(&x, s)?)?.min(w - 1).max(0);
        let py = int_of_float(mul_float(&y, s)?)?.min(h - 1).max(0);
        rgb.push(rgb_json(img.img.get_pixel(px as u32, py as u32).0));
    }
    let mut out = ok_map();
    out.insert("rgb".into(), Value::Array(rgb));
    out.extend(ss.frames.stamp(Some(&img)));
    Ok(out)
}

/// Op `region`: `{x, y, w, h, crop?}` -> `{hash, mean, box, crop?}`.
fn op_region(state: &DaemonState, p: &Map<String, Value>) -> Result<Map<String, Value>, ActionError> {
    let ss = stream_state(state);
    let Some(img) = ss.frames.latest()? else {
        return Ok(fail("no frame yet"));
    };
    let bx = region_box(p, &img.img, img.scale())?;
    let mut out = ok_map();
    out.insert("hash".into(), json!(region_hash(&img.img, bx)));
    out.insert("mean".into(), rgb_json(mean_box(&img.img, bx)));
    out.insert("box".into(), json!([bx.0, bx.1, bx.2, bx.3]));
    out.extend(ss.frames.stamp(Some(&img)));
    if p.get("crop").is_some_and(pyfmt::truthy) {
        let png = crop_png(&img.img, bx)?;
        out.insert(
            "crop".into(),
            json!(base64::engine::general_purpose::STANDARD.encode(png)),
        );
    }
    Ok(out)
}

/// Op `act`: one action through `_dispatch_single`, under the same
/// `_act_lock` /act uses. Only the exact owner may act (co-drivers and the
/// dashboard may connect but get `locked`). No retarget, no tab-lost note,
/// no `no_change_since_last_action` (those are /act's).
async fn op_act(state: &Arc<DaemonState>, p: &Map<String, Value>, client_id: &str) -> Result<Map<String, Value>, ActionError> {
    let owner = state.owner.lock().unwrap().owner.clone();
    if let Some(owner) = owner.filter(|o| !o.is_empty()) {
        if client_id != owner {
            let mut out = fail("locked");
            out.insert(
                "message".into(),
                json!(format!("browser is owned by client {owner}; this socket may observe but not act")),
            );
            return Ok(out);
        }
    }
    let ss = stream_state(state);
    let action = p.get("action").cloned().unwrap_or(Value::Null);
    let params = p
        .get("params")
        .filter(|v| pyfmt::truthy(v))
        .cloned()
        .unwrap_or_else(|| json!({}));
    let t0 = Instant::now();
    let (status, body, stealth_s) = {
        let _act = state.locks.act.lock().await;
        let timeout = float_of(get_or(p, "timeout", &json!(DEFAULT_ACTION_TIMEOUT)))?;
        let dispatch = ss
            .dispatch()
            .ok_or_else(|| ActionError::runtime("no action dispatcher installed (stream::set_dispatch)"))?;
        let name = match &action {
            Value::String(s) => s.clone(),
            other => pyfmt::py_str(other),
        };
        let call_params = params.clone();
        let fut: futures_util::future::BoxFuture<'static, (u16, Value)> =
            Box::pin(async move { dispatch.dispatch_single(&name, call_params, Some(timeout)).await });
        match ss.stealth_scope() {
            Some(scope) => {
                let ((status, body), secs) = scope(fut).await;
                (status, body, secs)
            }
            None => {
                let (status, body) = fut.await;
                (status, body, 0.0)
            }
        }
    };
    log_latency(state, "/stream", &action, ms_since(t0), stealth_s * 1000.0);
    let ok = body.get("ok").is_some_and(pyfmt::truthy);
    record_history(state, "stream", &action, &params, ok, ms_since(t0));
    let mut out = Map::new();
    out.insert("status".into(), json!(status));
    if let Value::Object(b) = body {
        for (k, v) in b {
            out.insert(k, v);
        }
    }
    Ok(out)
}

fn ms_since(t0: Instant) -> f64 {
    t0.elapsed().as_secs_f64() * 1000.0
}

/// pyris: `_log_latency(endpoint, action, total_ms, stealth_ms)` for the
/// `/stream` act (one JSONL record; failures swallowed). WP7's
/// `control::signals` owns the shared copy for /act and bounded reads.
pub fn log_latency(state: &DaemonState, endpoint: &str, action: &Value, total_ms: f64, stealth_ms: f64) {
    let rec = json!({
        "ts": now(),
        "endpoint": endpoint,
        "action": action,
        "total_ms": pyfmt::py_round(total_ms, 3),
        "stealth_ms": pyfmt::py_round(stealth_ms, 3),
        "infra_ms": pyfmt::py_round((total_ms - stealth_ms).max(0.0), 3),
    });
    let line = pyfmt::py_json(&rec) + "\n";
    let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&state.paths.latency_log)
        .and_then(|mut f| f.write_all(line.as_bytes()));
}

/// pyris: `_record_history(via, action, params, ok, total_ms)`: bumps
/// `S['visual']['acts']` and appends to the 500-entry history.
pub fn record_history(state: &DaemonState, via: &str, action: &Value, params: &Value, ok: bool, total_ms: f64) {
    state.visual.lock().unwrap().acts += 1;
    let url = state.session.lock().unwrap().last_url.clone();
    state.push_history(json!({
        "ts": pyfmt::py_round(now(), 3),
        "via": via,
        "action": action,
        "params": params_digest(params),
        "ok": ok,
        "url": url,
        "ms": pyfmt::py_round(total_ms, 1),
    }));
}

/// pyris: `_params_digest(params)`: `json.dumps(params, sort_keys=True,
/// ensure_ascii=False)`, cut to 157 code points + `...` past 160.
pub fn params_digest(params: &Value) -> String {
    let mut s = String::new();
    dumps_sorted(params, &mut s);
    if s.chars().count() > 160 {
        let mut cut: String = s.chars().take(157).collect();
        cut.push_str("...");
        return cut;
    }
    s
}

/// `json.dumps(v, sort_keys=True, ensure_ascii=False)`.
fn dumps_sorted(v: &Value, out: &mut String) {
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => {
            if n.is_f64() {
                let f = n.as_f64().unwrap_or(0.0);
                out.push_str(&pyfmt::py_float_str(f));
            } else {
                out.push_str(&n.to_string());
            }
        }
        Value::String(s) => dump_str(s, out),
        Value::Array(a) => {
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                dumps_sorted(x, out);
            }
            out.push(']');
        }
        Value::Object(o) => {
            let mut keys: Vec<&String> = o.keys().collect();
            keys.sort_by(|a, b| a.chars().cmp(b.chars()));
            out.push('{');
            for (i, k) in keys.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                dump_str(k, out);
                out.push_str(": ");
                dumps_sorted(&o[*k], out);
            }
            out.push('}');
        }
    }
}

fn dump_str(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::traits::FakeDispatch;
    use crate::browser::LaunchConfig;
    use image::{Rgb, RgbImage};

    fn state() -> Arc<DaemonState> {
        let dir = tempfile::tempdir().unwrap().into_path();
        DaemonState::for_config(LaunchConfig {
            data_dir: dir,
            ..LaunchConfig::default()
        })
    }

    fn q(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    fn push_solid(state: &DaemonState, w: u32, h: u32, rgb: [u8; 3], meta: Value) {
        let img = RgbImage::from_fn(w, h, |x, _| if x < w / 2 { Rgb(rgb) } else { Rgb([0, 0, 0]) });
        let mut buf = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut buf, image::ImageFormat::Jpeg)
            .unwrap();
        stream_state(state)
            .frames
            .push(base64::engine::general_purpose::STANDARD.encode(buf.into_inner()), meta);
    }

    #[test]
    fn digest_is_sorted_python_json() {
        assert_eq!(
            params_digest(&json!({"z": 1.0, "a": [true, null], "é": "x\"\n"})),
            "{\"a\": [true, null], \"z\": 1.0, \"é\": \"x\\\"\\n\"}"
        );
        let long = params_digest(&json!({"code": "x".repeat(300)}));
        assert_eq!(long.chars().count(), 160);
        assert!(long.ends_with("..."));
    }

    #[tokio::test]
    async fn replies_without_a_frame_and_unknown_ops() {
        let st = state();
        let ping = handle_request(&st, &q(json!({"op": "ping", "id": 7})), "anonymous").await;
        let keys: Vec<&String> = ping.keys().collect();
        assert_eq!(keys, ["ok", "ts", "frame", "age_ms", "id", "op"]);
        assert_eq!(ping["ts"], json!(0.0), "the stamp's ts replaces now()");
        assert_eq!(ping["age_ms"], Value::Null);
        let fr = handle_request(&st, &q(json!({"op": "frame"})), "anonymous").await;
        assert_eq!(Value::Object(fr), json!({"ok": false, "frame": 0, "ts": 0.0, "age_ms": null, "id": null, "op": "frame"}));
        for op in ["sample", "region", "wait_change", "wait_stable"] {
            let r = handle_request(&st, &q(json!({"op": op, "id": 1})), "anonymous").await;
            assert_eq!(r["error"], json!("no frame yet"), "{op}");
        }
        let bad = handle_request(&st, &q(json!({"op": "nope", "id": "a"})), "anonymous").await;
        assert_eq!(bad["error"], json!("unknown op 'nope'"));
        assert_eq!(bad["ops"], json!(STREAM_OPS));
        assert_eq!((bad["id"].clone(), bad["op"].clone()), (json!("a"), json!("nope")));
        let none = handle_request(&st, &q(json!({})), "anonymous").await;
        assert_eq!(none["error"], json!("unknown op None"));
        let num = handle_request(&st, &q(json!({"op": 5})), "anonymous").await;
        assert_eq!(num["error"], json!("unknown op 5"));
    }

    #[tokio::test]
    async fn sample_region_and_errors_on_a_pushed_frame() {
        let st = state();
        push_solid(&st, 64, 32, [250, 10, 10], json!({"deviceWidth": 32}));
        // deviceWidth 32 over a 64 px frame: 2 frame px per viewport px.
        let fr = handle_request(&st, &q(json!({"op": "frame"})), "a").await;
        assert_eq!((fr["w"].clone(), fr["h"].clone(), fr["scale"].clone()), (json!(64), json!(32), json!(2.0)));
        let sm = handle_request(&st, &q(json!({"op": "sample", "points": [[2, 2], [30, 2], [-5, 99]]})), "a").await;
        let rgb = sm["rgb"].as_array().unwrap();
        assert!(rgb[0][0].as_u64().unwrap() > 200, "{sm:?}");
        assert!(rgb[1][0].as_u64().unwrap() < 40, "viewport x 30 is frame x 60: {sm:?}");
        assert_eq!(rgb.len(), 3, "out-of-range points clamp");
        let rg = handle_request(&st, &q(json!({"op": "region", "x": 0, "y": 0, "w": 8, "h": 8, "crop": true})), "a").await;
        assert_eq!(rg["box"], json!([0, 0, 16, 16]));
        assert_eq!(rg["hash"].as_str().unwrap().len(), 16);
        let png = base64::engine::general_purpose::STANDARD
            .decode(rg["crop"].as_str().unwrap())
            .unwrap();
        assert_eq!(&png[1..4], b"PNG");
        let keys: Vec<&String> = rg.keys().collect();
        assert_eq!(keys, ["ok", "hash", "mean", "box", "frame", "ts", "age_ms", "w", "h", "scale", "crop", "id", "op"]);
        let e = handle_request(&st, &q(json!({"op": "sample", "points": [[1, 2, 3]]})), "a").await;
        assert_eq!(e["error"], json!("ValueError: too many values to unpack (expected 2)"));
        let e = handle_request(&st, &q(json!({"op": "sample", "points": [["1", 2]]})), "a").await;
        assert_eq!(e["error"], json!("TypeError: can't multiply sequence by non-int of type 'float'"));
        let e = handle_request(&st, &q(json!({"op": "region", "x": null})), "a").await;
        assert_eq!(
            e["error"],
            json!("TypeError: float() argument must be a string or a real number, not 'NoneType'")
        );
        let empty = handle_request(&st, &q(json!({"op": "sample", "points": null})), "a").await;
        assert_eq!(empty["rgb"], json!([]));
    }

    #[tokio::test]
    async fn act_goes_through_dispatch_with_lock_rules_and_logs() {
        let st = state();
        let fake = Arc::new(FakeDispatch {
            reply: Some((200, json!({"ok": true, "extracted_content": "T"}))),
            ..Default::default()
        });
        super::super::set_dispatch(&st, fake.clone());
        let r = handle_request(
            &st,
            &q(json!({"op": "act", "id": 3, "action": "evaluate", "params": {"code": "document.title"}})),
            "anonymous",
        )
        .await;
        assert_eq!(
            Value::Object(r),
            json!({"status": 200, "ok": true, "extracted_content": "T", "id": 3, "op": "act"})
        );
        {
            let calls = fake.calls.lock().unwrap();
            assert_eq!(calls[0], ("evaluate".to_string(), json!({"code": "document.title"}), Some(60.0)));
        }
        let hist = st.history.lock().unwrap().back().cloned().unwrap();
        assert_eq!(hist["via"], json!("stream"));
        assert_eq!(hist["params"], json!("{\"code\": \"document.title\"}"));
        assert_eq!(st.visual.lock().unwrap().acts, 1);
        let log = std::fs::read_to_string(&st.paths.latency_log).unwrap();
        assert!(log.contains("\"endpoint\": \"/stream\", \"action\": \"evaluate\""), "{log}");
        // Missing action and params: Python passes None and {}.
        handle_request(&st, &q(json!({"op": "act", "timeout": "5"})), "anonymous").await;
        assert_eq!(fake.calls.lock().unwrap()[1], ("None".to_string(), json!({}), Some(5.0)));
        let bad = handle_request(&st, &q(json!({"op": "act", "action": "x", "timeout": null})), "anonymous").await;
        assert_eq!(
            bad["error"],
            json!("TypeError: float() argument must be a string or a real number, not 'NoneType'")
        );
        // Only the exact owner acts.
        st.owner.lock().unwrap().owner = Some("alice".into());
        st.owner.lock().unwrap().co_drivers.insert("bob".into());
        let locked = handle_request(&st, &q(json!({"op": "act", "action": "x"})), "bob").await;
        assert_eq!(
            Value::Object(locked),
            json!({"ok": false, "error": "locked",
                   "message": "browser is owned by client alice; this socket may observe but not act",
                   "id": null, "op": "act"})
        );
        let mine = handle_request(&st, &q(json!({"op": "act", "action": "x"})), "alice").await;
        assert_eq!(mine["status"], json!(200));
    }
}
