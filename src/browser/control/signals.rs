//! Pyris's own signals back to the driving agent (Part A §3): the visual
//! stagnation tracker behind `/shot`'s `visual`, the action history and its
//! loop signal, and the latency log. These are outputs the agent reads, so
//! their shapes and thresholds are kept exactly.

use super::super::daemon_state::{now, DaemonState, VisualState};
use super::super::pyfmt::{py_json, py_round, py_trunc_chars};
use serde_json::{json, Map, Value};
use std::io::Write;
use std::path::Path;

// ---------------------------------------------------------------------------
// Params digest

/// `json.dumps(v, sort_keys=True, ensure_ascii=False)`: Python separators,
/// float repr, keys sorted by code point, non-ASCII kept.
fn py_json_sorted_unicode(v: &Value, out: &mut String) {
    match v {
        Value::String(s) => {
            out.push('"');
            for c in s.chars() {
                match c {
                    '"' => out.push_str("\\\""),
                    '\\' => out.push_str("\\\\"),
                    '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"),
                    '\t' => out.push_str("\\t"),
                    '\u{08}' => out.push_str("\\b"),
                    '\u{0c}' => out.push_str("\\f"),
                    c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
                    c => out.push(c),
                }
            }
            out.push('"');
        }
        Value::Array(a) => {
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                py_json_sorted_unicode(x, out);
            }
            out.push(']');
        }
        Value::Object(o) => {
            let mut keys: Vec<&String> = o.keys().collect();
            keys.sort();
            out.push('{');
            for (i, k) in keys.into_iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                py_json_sorted_unicode(&Value::String(k.clone()), out);
                out.push_str(": ");
                py_json_sorted_unicode(&o[k], out);
            }
            out.push('}');
        }
        other => out.push_str(&py_json(other)),
    }
}

/// pyris: `_params_digest`: sorted-key JSON, cut to 157 code points + `...`
/// past 160.
pub fn params_digest(params: &Value) -> String {
    let mut s = String::new();
    py_json_sorted_unicode(params, &mut s);
    if s.chars().count() > 160 {
        format!("{}...", py_trunc_chars(&s, 157))
    } else {
        s
    }
}

// ---------------------------------------------------------------------------
// Visual tracking

/// pyris: `_fresh_visual`.
pub fn fresh_visual() -> VisualState {
    VisualState::default()
}

/// A decoded image for [`visual_track`]: 8-bit samples, 1 (L), 2 (LA),
/// 3 (RGB) or 4 (RGBA) channels, row-major. The capture layer (WP4) decodes
/// the PNG/JPEG and hands the pixels here.
#[derive(Debug, Clone, Copy)]
pub struct Pixels<'a> {
    pub data: &'a [u8],
    pub width: usize,
    pub height: usize,
    pub channels: usize,
}

/// The fingerprint size: 128x80 gray.
pub const FP_W: usize = 128;
pub const FP_H: usize = 80;

/// Pillow `convert('L')`: ITU-R 601-2 luma, Pillow's fixed-point rounding.
fn to_luma(p: &Pixels) -> Option<Vec<u8>> {
    let n = p.width.checked_mul(p.height)?;
    if p.channels == 0 || p.data.len() < n * p.channels {
        return None;
    }
    Some(match p.channels {
        1 | 2 => (0..n).map(|i| p.data[i * p.channels]).collect(),
        _ => (0..n)
            .map(|i| {
                let px = &p.data[i * p.channels..];
                ((px[0] as u32 * 19595 + px[1] as u32 * 38470 + px[2] as u32 * 7471 + 0x8000) >> 16) as u8
            })
            .collect(),
    })
}

const PRECISION_BITS: u32 = 32 - 8 - 2;

/// Pillow `precompute_coeffs` for the bilinear filter (support 1), as
/// 8-bit fixed-point weights: `(bounds, kernel size, weights)`.
fn coeffs(in_size: usize, out_size: usize) -> (Vec<(usize, usize)>, usize, Vec<i64>) {
    let scale = in_size as f64 / out_size as f64;
    let filterscale = scale.max(1.0);
    let support = filterscale;
    let ksize = support.ceil() as usize * 2 + 1;
    let mut bounds = Vec::with_capacity(out_size);
    let mut kk = vec![0i64; out_size * ksize];
    let ss = 1.0 / filterscale;
    for xx in 0..out_size {
        let center = (xx as f64 + 0.5) * scale;
        let xmin = ((center - support + 0.5) as i64).max(0) as usize;
        let xmax = ((center + support + 0.5) as i64).min(in_size as i64) as usize;
        let count = xmax.saturating_sub(xmin);
        let mut w = vec![0f64; count];
        let mut ww = 0.0;
        for (x, slot) in w.iter_mut().enumerate() {
            let t = ((x + xmin) as f64 - center + 0.5) * ss;
            let t = t.abs();
            *slot = if t < 1.0 { 1.0 - t } else { 0.0 };
            ww += *slot;
        }
        for (x, v) in w.into_iter().enumerate() {
            let v = if ww != 0.0 { v / ww } else { v };
            let f = v * (1u64 << PRECISION_BITS) as f64;
            kk[xx * ksize + x] = if f < 0.0 { (-0.5 + f) as i64 } else { (0.5 + f) as i64 };
        }
        bounds.push((xmin, count));
    }
    (bounds, ksize, kk)
}

fn clip8(v: i64) -> u8 {
    (v >> PRECISION_BITS).clamp(0, 255) as u8
}

/// Pillow `resize((w, h), BILINEAR)` of an `L` image: the two-pass
/// convolution resampler (horizontal, then vertical, 8-bit in between).
pub fn resize_bilinear_luma(src: &[u8], w: usize, h: usize, out_w: usize, out_h: usize) -> Vec<u8> {
    let mut tmp = src.to_vec();
    let mut tw = w;
    if out_w != w {
        let (b, ks, kk) = coeffs(w, out_w);
        tmp = vec![0u8; out_w * h];
        for y in 0..h {
            for (xx, &(xmin, count)) in b.iter().enumerate() {
                let mut ss: i64 = 1 << (PRECISION_BITS - 1);
                for x in 0..count {
                    ss += src[y * w + xmin + x] as i64 * kk[xx * ks + x];
                }
                tmp[y * out_w + xx] = clip8(ss);
            }
        }
        tw = out_w;
    }
    if out_h == h {
        return tmp;
    }
    let (b, ks, kk) = coeffs(h, out_h);
    let mut out = vec![0u8; tw * out_h];
    for (yy, &(ymin, count)) in b.iter().enumerate() {
        for x in 0..tw {
            let mut ss: i64 = 1 << (PRECISION_BITS - 1);
            for y in 0..count {
                ss += tmp[(ymin + y) * tw + x] as i64 * kk[yy * ks + y];
            }
            out[yy * tw + x] = clip8(ss);
        }
    }
    out
}

/// The 10240-byte fingerprint of an image (`convert('L').resize((128, 80))`).
pub fn fingerprint(p: &Pixels) -> Option<Vec<u8>> {
    if p.width == 0 || p.height == 0 {
        return None;
    }
    let luma = to_luma(p)?;
    Some(resize_bilinear_luma(&luma, p.width, p.height, FP_W, FP_H))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len() / 2)
        .filter_map(|i| u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok())
        .collect()
}

/// pyris: `_visual_track` (full-viewport /shot): `{changed_since_last_shot,
/// unchanged_shots, actions_since_visual_change}`, or `{}` when the image
/// could not be decoded (state untouched). Changed = more than 0.3% of the
/// 128x80 gray cells moved by more than 12 levels.
pub fn visual_track(state: &DaemonState, image: Option<Pixels>) -> Value {
    let Some(fp) = image.and_then(|p| fingerprint(&p)) else {
        return json!({});
    };
    let mut v = state.visual.lock().unwrap();
    let mut changed = true;
    if let Some(prev) = v.fp.as_deref().map(unhex) {
        if prev.len() == fp.len() {
            let moved = prev
                .iter()
                .zip(&fp)
                .filter(|(a, b)| (**a as i32 - **b as i32).abs() > 12)
                .count();
            changed = moved as f64 > fp.len() as f64 * 0.003;
        }
    }
    // The fingerprint is kept hex-encoded in the shared `VisualState.fp`.
    v.fp = Some(hex(&fp));
    if changed {
        v.unchanged_shots = 0;
        v.acts_at_change = v.acts;
    } else {
        v.unchanged_shots += 1;
    }
    json!({
        "changed_since_last_shot": changed,
        "unchanged_shots": v.unchanged_shots,
        "actions_since_visual_change": v.acts.saturating_sub(v.acts_at_change),
    })
}

// ---------------------------------------------------------------------------
// History and the loop signal

/// pyris: `_record_history`: counts one act for the visual tracker and
/// appends `{ts, via, action, params, ok, url, ms}` to the bounded history.
pub fn record_history(state: &DaemonState, via: &str, action: &Value, params: &Value, ok: bool, total_ms: f64) {
    state.visual.lock().unwrap().acts += 1;
    let url = state.session.lock().unwrap().last_url.clone();
    let mut rec = Map::new();
    rec.insert("ts".into(), json!(py_round(now(), 3)));
    rec.insert("via".into(), json!(via));
    rec.insert("action".into(), action.clone());
    rec.insert("params".into(), json!(params_digest(params)));
    rec.insert("ok".into(), json!(ok));
    rec.insert("url".into(), json!(url));
    rec.insert("ms".into(), json!(py_round(total_ms, 1)));
    state.push_history(Value::Object(rec));
}

/// pyris: `_loop_signal`: the longest run of identical `(action, params,
/// url)` keys and the shortest cycle (period 2..6) repeated three times at
/// the end, or null.
pub fn loop_signal(records: &[&Value]) -> Value {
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
    let mut longest = 0usize;
    let mut run = 0usize;
    for i in 0..keys.len() {
        run = if i > 0 && keys[i] == keys[i - 1] { run + 1 } else { 1 };
        longest = longest.max(run);
    }
    let n = keys.len();
    let cycle = (2..=6).find(|&p| n >= 3 * p && (0..2 * p).all(|j| keys[n - 1 - j] == keys[n - 1 - j - p]));
    json!({"longest_identical_run": longest, "repeating_cycle": cycle})
}

// ---------------------------------------------------------------------------
// Latency log

/// pyris: `_log_latency`: one JSON line per /act dispatch and per bounded
/// read, intentional stealth delay split out of the total. Best effort.
pub fn log_latency(path: &Path, endpoint: &str, action: Option<&str>, total_ms: f64, stealth_ms: f64) {
    let mut rec = Map::new();
    rec.insert("ts".into(), json!(now()));
    rec.insert("endpoint".into(), json!(endpoint));
    rec.insert("action".into(), json!(action));
    rec.insert("total_ms".into(), json!(py_round(total_ms, 3)));
    rec.insert("stealth_ms".into(), json!(py_round(stealth_ms, 3)));
    rec.insert("infra_ms".into(), json!(py_round((total_ms - stealth_ms).max(0.0), 3)));
    let line = py_json(&Value::Object(rec)) + "\n";
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = f.write_all(line.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::launch::LaunchConfig;

    #[test]
    fn digest_is_sorted_python_json_and_truncated() {
        assert_eq!(params_digest(&json!({"b": 1, "a": [1.0, "é"]})), r#"{"a": [1.0, "é"], "b": 1}"#);
        let long = params_digest(&json!({"text": "x".repeat(300)}));
        assert_eq!(long.chars().count(), 160);
        assert!(long.ends_with("..."));
        assert_eq!(params_digest(&json!({})), "{}");
    }

    // pyris: test_memory_history.py::test_loop_signal (alternating keys)
    #[test]
    fn loop_signal_runs_and_cycles() {
        let rec = |a: &str| json!({"action": a, "params": "{}", "url": "u", "via": "act"});
        let alt: Vec<Value> = (0..8).map(|i| rec(if i % 2 == 0 { "a" } else { "b" })).collect();
        let refs: Vec<&Value> = alt.iter().collect();
        assert_eq!(loop_signal(&refs), json!({"longest_identical_run": 1, "repeating_cycle": 2}));
        let same: Vec<Value> = (0..6).map(|_| rec("a")).collect();
        let refs: Vec<&Value> = same.iter().collect();
        assert_eq!(loop_signal(&refs), json!({"longest_identical_run": 6, "repeating_cycle": 2}));
        assert_eq!(loop_signal(&[]), json!({"longest_identical_run": 0, "repeating_cycle": null}));
        let few: Vec<Value> = (0..5).map(|i| rec(if i % 2 == 0 { "a" } else { "b" })).collect();
        let refs: Vec<&Value> = few.iter().collect();
        assert_eq!(loop_signal(&refs)["repeating_cycle"], Value::Null);
    }

    #[test]
    fn resize_matches_pillow_on_flat_and_ramp_images() {
        // A flat image stays flat; a horizontal ramp stays monotone.
        let flat = vec![77u8; 1280 * 800];
        let out = resize_bilinear_luma(&flat, 1280, 800, FP_W, FP_H);
        assert_eq!(out.len(), FP_W * FP_H);
        assert!(out.iter().all(|&v| v == 77));
        let ramp: Vec<u8> = (0..800).flat_map(|_| (0..1280).map(|x| (x / 5) as u8)).collect();
        let out = resize_bilinear_luma(&ramp, 1280, 800, FP_W, FP_H);
        assert!(out[..FP_W].windows(2).all(|w| w[0] <= w[1]));
        // Pillow: a 10x downscale averages the 10-pixel box plus tapered
        // neighbours; the first cell of x/5 over 0..9 rounds to 1.
        assert_eq!(out[0], 1);
    }

    #[test]
    fn visual_track_changes_and_stagnates() {
        let st = DaemonState::for_config(LaunchConfig::default());
        assert_eq!(visual_track(&st, None), json!({}));
        let a = vec![0u8; 64 * 40 * 3];
        let p = Pixels { data: &a, width: 64, height: 40, channels: 3 };
        assert_eq!(visual_track(&st, Some(p))["changed_since_last_shot"], true);
        st.visual.lock().unwrap().acts += 3;
        let v = visual_track(&st, Some(p));
        assert_eq!(v, json!({"changed_since_last_shot": false, "unchanged_shots": 1, "actions_since_visual_change": 3}));
        let b = vec![255u8; 64 * 40 * 3];
        let v = visual_track(&st, Some(Pixels { data: &b, width: 64, height: 40, channels: 3 }));
        assert_eq!(v["changed_since_last_shot"], true);
        assert_eq!(v["actions_since_visual_change"], 0);
    }

    // pyris: test_latency_log.py (record shape)
    #[test]
    fn latency_record_shape() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("latency.jsonl");
        log_latency(&p, "/act", Some("wait"), 12.34567, 20.0);
        log_latency(&p, "/state", None, 5.0, 1.0);
        let text = std::fs::read_to_string(&p).unwrap();
        let lines: Vec<Value> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        let keys: Vec<&String> = lines[0].as_object().unwrap().keys().collect();
        assert_eq!(keys, ["ts", "endpoint", "action", "total_ms", "stealth_ms", "infra_ms"]);
        assert_eq!(lines[0]["total_ms"], json!(12.346));
        assert_eq!(lines[0]["infra_ms"], json!(0.0));
        assert_eq!(lines[1]["action"], Value::Null);
        assert_eq!(lines[1]["infra_ms"], json!(4.0));
    }
}
