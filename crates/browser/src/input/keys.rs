//! Keys: `KEY_MAP`, `_PUNCT_CODE`, `vk_for`, `dom_key`,
//! `raw_key`, `valid_keys()` (sorted; the /start `keys` list), the
//! release-gap rule and the adaptive hold.

use super::super::cdp::CdpClient;
use super::super::traits::{ActionCtx, ActionError, ActionResult};
use super::hands::{typed_told, Hands, HELD};
use super::focus::{key_landing_report, key_session, KeySession};
use super::mouse::{combined_mods, mod_bit, mod_names, modifiers_sum};
use super::num::PyNum;
use super::state::{held_mods, set_held_mods};
use super::stealth_timer::report_stealth_delay;
use super::targeting::send;
use regex::Regex;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

/// Named key -> (DOM `code`, windowsVirtualKeyCode), in
/// The contract's declaration order. Any single printable character is also
/// accepted (see [`vk_for`]).
pub const KEY_MAP: &[(&str, &str, i64)] = &[
    ("enter", "Enter", 13),
    ("escape", "Escape", 27),
    ("esc", "Escape", 27),
    ("tab", "Tab", 9),
    ("backspace", "Backspace", 8),
    ("space", "Space", 32),
    ("arrowleft", "ArrowLeft", 37),
    ("arrowup", "ArrowUp", 38),
    ("arrowright", "ArrowRight", 39),
    ("arrowdown", "ArrowDown", 40),
    ("delete", "Delete", 46),
    ("home", "Home", 36),
    ("end", "End", 35),
    ("pageup", "PageUp", 33),
    ("pagedown", "PageDown", 34),
    ("insert", "Insert", 45),
    // modifiers, pressable on their own (chords still use modifiers=[...])
    ("shift", "Shift", 16),
    ("control", "Control", 17),
    ("ctrl", "Control", 17),
    ("alt", "Alt", 18),
    ("meta", "Meta", 91),
    ("capslock", "CapsLock", 20),
    // function row: f{i} -> (F{i}, 111 + i)
    ("f1", "F1", 112),
    ("f2", "F2", 113),
    ("f3", "F3", 114),
    ("f4", "F4", 115),
    ("f5", "F5", 116),
    ("f6", "F6", 117),
    ("f7", "F7", 118),
    ("f8", "F8", 119),
    ("f9", "F9", 120),
    ("f10", "F10", 121),
    ("f11", "F11", 122),
    ("f12", "F12", 123),
    // punctuation by name (the single chars also work)
    ("period", "Period", 190),
    ("comma", "Comma", 188),
    ("minus", "Minus", 189),
    ("equal", "Equal", 187),
    ("slash", "Slash", 191),
    ("semicolon", "Semicolon", 186),
    ("quote", "Quote", 222),
    ("bracketleft", "BracketLeft", 219),
    ("bracketright", "BracketRight", 221),
    ("backslash", "Backslash", 220),
    ("backquote", "Backquote", 192),
];

/// Single printable char -> (code, vk) for the ones
/// without a letter/digit shape.
pub const PUNCT_CODE: &[(char, &str, i64)] = &[
    ('.', "Period", 190),
    (',', "Comma", 188),
    ('-', "Minus", 189),
    ('=', "Equal", 187),
    ('/', "Slash", 191),
    (';', "Semicolon", 186),
    ('\'', "Quote", 222),
    ('[', "BracketLeft", 219),
    (']', "BracketRight", 221),
    ('\\', "Backslash", 220),
    ('`', "Backquote", 192),
];

/// Named keys that insert text.
pub const NAMED_TEXT: &[(&str, &str)] = &[("space", " "), ("enter", "\r")];

/// Hold when the page's frame rate is unknown.
pub const KEY_HOLD_DEFAULT_S: f64 = 0.040;
/// One 60fps frame + margin.
pub const KEY_HOLD_MIN_S: f64 = 0.020;
/// `MAX_HOLD_SECONDS` (an int: `min(max(s, 0), 30)` can print `30`).
pub const MAX_HOLD_SECONDS: i64 = 30;

/// `KEY_MAP[k]`.
pub fn key_map(k: &str) -> Option<(&'static str, i64)> {
    KEY_MAP.iter().find(|(n, _, _)| *n == k).map(|(_, c, v)| (*c, *v))
}

/// Every accepted named key, sorted (any single
/// printable char is also valid).
pub fn valid_keys() -> Vec<&'static str> {
    let mut v: Vec<&'static str> = KEY_MAP.iter().map(|(n, _, _)| *n).collect();
    v.sort_unstable();
    v
}

/// Python 3 `str.isalpha()` for one character: general category L*.
fn is_alpha(c: char) -> bool {
    static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\p{L}$").unwrap());
    let mut buf = [0u8; 4];
    RE.is_match(c.encode_utf8(&mut buf))
}

/// Characters with `Numeric_Type=Digit` (Python `isdigit()` true but not
/// decimal): superscripts, circled digits, and the like (Unicode 13).
const DIGIT_NOT_DECIMAL: &[(u32, u32)] = &[
    (0xB2, 0xB3),
    (0xB9, 0xB9),
    (0x1369, 0x1371),
    (0x19DA, 0x19DA),
    (0x2070, 0x2070),
    (0x2074, 0x2079),
    (0x2080, 0x2089),
    (0x2460, 0x2468),
    (0x2474, 0x247C),
    (0x2488, 0x2490),
    (0x24EA, 0x24EA),
    (0x24F5, 0x24FD),
    (0x24FF, 0x24FF),
    (0x2776, 0x277E),
    (0x2780, 0x2788),
    (0x278A, 0x2792),
    (0x10A40, 0x10A43),
    (0x10E60, 0x10E68),
    (0x11052, 0x1105A),
    (0x1F100, 0x1F10A),
];

/// Python 3 `str.isdigit()` for one character.
fn is_digit(c: char) -> bool {
    static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\p{Nd}$").unwrap());
    let mut buf = [0u8; 4];
    if RE.is_match(c.encode_utf8(&mut buf)) {
        return true;
    }
    let u = c as u32;
    DIGIT_NOT_DECIMAL.iter().any(|&(a, b)| (a..=b).contains(&u))
}

/// One key as CDP needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeySpec {
    /// DOM `code`.
    pub code: String,
    /// windowsVirtualKeyCode (also sent as nativeVirtualKeyCode).
    pub vk: i64,
    /// The text a keyDown inserts (`None` for non-text named keys).
    pub text: Option<String>,
}

/// `(code, vk, text)` for a key name. Named keys
/// (case-insensitive) come from [`KEY_MAP`] (`space`/`enter` carry text,
/// or Chrome inserts nothing); a single character is a letter
/// (`Key<UPPER>`), digit (`Digit<d>`), named punctuation, or anything else
/// as `('Key', 0, ch)`. Unknown multi-character names raise with the full
/// valid list.
pub fn vk_for(key: &str) -> Result<KeySpec, ActionError> {
    let k = key.to_lowercase();
    if let Some((code, vk)) = key_map(&k) {
        let text = NAMED_TEXT
            .iter()
            .find(|(n, _)| *n == k)
            .map(|(_, t)| t.to_string());
        return Ok(KeySpec {
            code: code.to_string(),
            vk,
            text,
        });
    }
    let mut chars = key.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        if c == ' ' {
            return Ok(KeySpec {
                code: "Space".into(),
                vk: 32,
                text: Some(" ".into()),
            });
        }
        if is_alpha(c) {
            let upper: String = c.to_uppercase().collect();
            let mut uc = upper.chars();
            let (Some(u), None) = (uc.next(), uc.next()) else {
                return Err(ActionError::new(
                    "TypeError",
                    format!(
                        "ord() expected a character, but string of length {} found",
                        upper.chars().count()
                    ),
                ));
            };
            return Ok(KeySpec {
                code: format!("Key{upper}"),
                vk: u as i64,
                text: Some(key.to_string()),
            });
        }
        if is_digit(c) {
            return Ok(KeySpec {
                code: format!("Digit{key}"),
                vk: c as i64,
                text: Some(key.to_string()),
            });
        }
        if let Some((_, code, vk)) = PUNCT_CODE.iter().find(|(p, _, _)| *p == c) {
            return Ok(KeySpec {
                code: code.to_string(),
                vk: *vk,
                text: Some(key.to_string()),
            });
        }
        return Ok(KeySpec {
            code: "Key".into(),
            vk: 0,
            text: Some(key.to_string()),
        });
    }
    Err(ActionError::value(format!(
        "unknown key {}. Valid named keys: {}. Any single character (letter, digit, punctuation) is also accepted.",
        super::super::pyfmt::py_repr_str(key),
        valid_keys().join(", ")
    )))
}

/// The `KeyboardEvent.key` a page sees:
/// `' '` for space, the code name for other named keys, the character
/// itself (case preserved) for printable input.
pub fn dom_key(key: &str, code: &str, text: Option<&str>) -> String {
    let k = key.to_lowercase();
    if k == "space" || key == " " {
        return " ".into();
    }
    if text.is_none() || key_map(&k).is_some() {
        code.to_string()
    } else {
        key.to_string()
    }
}

/// The shared `{key, code, windowsVirtualKeyCode, nativeVirtualKeyCode,
/// modifiers}` part of a key event, in the contract's key order, after `type`.
pub fn key_event(kind: &str, key_name: &str, spec: &KeySpec, modifiers: i64) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("type".into(), json!(kind));
    m.insert("key".into(), json!(key_name));
    m.insert("code".into(), json!(spec.code));
    m.insert("windowsVirtualKeyCode".into(), json!(spec.vk));
    m.insert("nativeVirtualKeyCode".into(), json!(spec.vk));
    m.insert("modifiers".into(), json!(modifiers));
    m
}

/// One trusted
/// chord (keyDown + keyUp) on `session_id`. `text` rides along only without
/// modifiers; `commands` (CDP editing commands, e.g. `selectAll`, the one
/// portable way to trigger an editor action) go on the keyDown.
pub async fn raw_key(
    cdp: &CdpClient,
    session_id: &str,
    key: &str,
    modifiers: i64,
    commands: Option<&[&str]>,
) -> Result<(), ActionError> {
    let spec = vk_for(key)?;
    let key_name = dom_key(key, &spec.code, spec.text.as_deref());
    let mut p = key_event("keyDown", &key_name, &spec, modifiers);
    if let Some(t) = spec.text.as_ref().filter(|_| modifiers == 0) {
        p.insert("text".into(), json!(t));
    }
    let mut down = p.clone();
    if let Some(c) = commands.filter(|c| !c.is_empty()) {
        down.insert("commands".into(), json!(c));
    }
    send(cdp, "Input.dispatchKeyEvent", Value::Object(down), Some(session_id)).await?;
    p.insert("type".into(), json!("keyUp"));
    send(cdp, "Input.dispatchKeyEvent", Value::Object(p), Some(session_id)).await?;
    Ok(())
}

/// When each key (by DOM code) was last released.
/// Process-global, so the gap rule holds across calls.
static KEY_RELEASED_AT: LazyLock<Mutex<HashMap<String, Instant>>> = LazyLock::new(Default::default);

/// Record a key release (`_KEY_RELEASED_AT[code] = time.monotonic()`).
pub fn mark_released(code: &str) {
    KEY_RELEASED_AT
        .lock()
        .unwrap()
        .insert(code.to_string(), Instant::now());
}

/// Before the next
/// keyDown of the SAME key, wait out what is left of `min_gap_s` since its
/// last release (two presses inside one frame read as one held key to a
/// frame poller). Costs nothing for a different key. The wait is reported as
/// stealth delay.
pub async fn space_from_last_release(code: &str, min_gap_s: f64) {
    let last = KEY_RELEASED_AT.lock().unwrap().get(code).copied();
    let Some(last) = last else { return };
    if min_gap_s <= 0.0 {
        return;
    }
    let remaining = min_gap_s - last.elapsed().as_secs_f64();
    if remaining > 0.0 {
        tokio::time::sleep(Duration::from_secs_f64(remaining)).await;
        report_stealth_delay(remaining);
    }
}

/// Presses closer together than this wait for a frame between them.
const RECENT: Duration = Duration::from_secs(2);

/// When each key (by DOM code) last went down.
static KEY_DOWN_AT: LazyLock<Mutex<HashMap<String, Instant>>> = LazyLock::new(Default::default);

fn recently(when: &Mutex<HashMap<String, Instant>>, code: &str) -> bool {
    when.lock().unwrap().get(code).is_some_and(|t| t.elapsed() < RECENT)
}

/// [`space_from_last_release`], and at least until the page has drawn a frame
/// with the key up: without one, a page that looks once per frame sees two
/// quick presses as one.
async fn apart_from_last_release(ks: &KeySession, code: &str, min_gap_s: f64) {
    let frame = async {
        if recently(&KEY_RELEASED_AT, code) {
            ks.drawn().await;
        }
    };
    tokio::join!(space_from_last_release(code, min_gap_s), frame);
}

// ---------------------------------------------------------------------------
// Key actions

/// The names `'+'.join([*(modifiers or []), key])` iterates: a list's
/// strings, a dict's keys (anything else already failed `combined_mods`).
fn modifier_names(modifiers: Option<&Value>) -> Vec<String> {
    match modifiers {
        Some(Value::Array(a)) => a.iter().map(super::super::pyfmt::py_str).collect(),
        Some(Value::Object(o)) => o.keys().cloned().collect(),
        Some(Value::String(s)) => s.chars().map(String::from).collect(),
        _ => Vec::new(),
    }
}

/// `min(max(float(v), 0.0), 1000.0) / 1000.0`: a millisecond param in s.
fn ms_param(v: f64) -> f64 {
    v.clamp(0.0, 1000.0) / 1000.0
}

async fn key_event_send(cdp: &CdpClient, sid: &str, p: &Map<String, Value>) -> Result<(), ActionError> {
    send(cdp, "Input.dispatchKeyEvent", Value::Object(p.clone()), Some(sid))
        .await
        .map(|_| ())
}

/// One key or chord. The landing report is read before
/// the keyDown (focus at dispatch decides where the key lands); the same key
/// stays released for `release_ms` since its last release and until a frame
/// was drawn; the key is held for 40 ms and until the page drew a frame, or
/// for `hold_ms`,
/// counted as stealth delay; the frame is refocused before the keyUp. With
/// `MECCHA_BROWSER_KEY_TIMING=1` the report carries per-phase timings.
#[allow(clippy::too_many_arguments)]
pub async fn key_press(
    ctx: &ActionCtx,
    key: &str,
    modifiers: Option<&Value>,
    frame_id: Option<&str>,
    selector: Option<&str>,
    hold_ms: Option<f64>,
    release_ms: f64,
) -> Result<ActionResult, ActionError> {
    let ks = key_session(ctx, frame_id, selector).await?;
    let mods = combined_mods(ctx, modifiers)?;
    let spec = vk_for(key)?;
    let key_name = dom_key(key, &spec.code, spec.text.as_deref());
    let mut params = key_event("keyDown", &key_name, &spec, mods);
    if let Some(t) = &spec.text {
        params.insert("text".into(), json!(t));
    }
    let gap = ms_param(release_ms);
    let timing = std::env::var("MECCHA_BROWSER_KEY_TIMING").is_ok_and(|v| v == "1");
    let mut marks: Vec<(&str, Instant)> = vec![("start", Instant::now())];
    apart_from_last_release(&ks, &spec.code, gap).await;
    marks.push(("gap", Instant::now()));
    // Deliberate fix (not in the contract, whose rule is "before EVERY down and up"
    // but whose gap wait came after the refocus): a thief that took the
    // focus during the gap got the keyDown, and the press was lost.
    ks.refocus().await?;
    let mut report = key_landing_report(&ks.cdp, &ks.session_id, &ks.where_).await;
    marks.push(("report", Instant::now()));
    key_event_send(&ks.cdp, &ks.session_id, &params).await?;
    marks.push(("down", Instant::now()));
    let hold = match hold_ms {
        None => KEY_HOLD_DEFAULT_S,
        Some(h) => ms_param(h),
    };
    if hold != 0.0 {
        let went_down = Instant::now();
        let frame = async {
            // An asked-for hold is kept as asked.
            if hold_ms.is_none() {
                ks.drawn().await;
            }
        };
        tokio::join!(tokio::time::sleep(Duration::from_secs_f64(hold)), frame);
        report_stealth_delay(went_down.elapsed().as_secs_f64());
    }
    marks.push(("hold", Instant::now()));
    ks.refocus().await?;
    marks.push(("refocus", Instant::now()));
    params.insert("type".into(), json!("keyUp"));
    key_event_send(&ks.cdp, &ks.session_id, &params).await?;
    mark_released(&spec.code);
    marks.push(("up", Instant::now()));
    let mut parts = modifier_names(modifiers);
    parts.push(key.to_string());
    let combo = parts.join("+");
    if timing {
        let t: Vec<String> = marks
            .windows(2)
            .map(|w| {
                let ms = w[1].1.duration_since(w[0].1).as_secs_f64() * 1000.0;
                format!("{}={}ms", w[1].0, super::super::pyfmt::py_round_int(ms))
            })
            .collect();
        report.push_str(&format!(" | timing {}", t.join(" ")));
    }
    Ok(ActionResult::content(format!("pressed {combo} | {report}")))
}

/// The whole text server-side in one call, one real
/// keystroke per character at `cps` (clamped to [0.5, 24]) with
/// `jitter_pct` spacing jitter; the frame is refocused before every
/// character; an unmappable character is skipped, not fatal. The pacing
/// sleeps are NOT stealth-accounted (the contract does not report them).
pub async fn type_paced(
    ctx: &ActionCtx,
    text: &str,
    cps: f64,
    jitter_pct: f64,
    frame_id: Option<&str>,
    selector: Option<&str>,
) -> Result<ActionResult, ActionError> {
    let ks = key_session(ctx, frame_id, selector).await?;
    let landing = key_landing_report(&ks.cdp, &ks.session_id, &ks.where_).await;
    let cps = 0.5f64.max(cps.min(24.0));
    let base_delay = 1.0 / cps;
    let jitter = 0.0f64.max(jitter_pct) / 100.0;
    let start = Instant::now();
    let mut typed = 0i64;
    let mut requested = 0i64;
    let hands = ctx.state.ext::<Hands>();
    for ch in text.chars() {
        if hands.held() {
            return Ok(ActionResult::content(typed_told(requested as usize, text.chars().count())));
        }
        requested += 1;
        // A new line is made with Enter, as by hand; of "\r\n" once.
        let key = match ch {
            '\n' => "enter".to_string(),
            '\r' => {
                typed += 1;
                continue;
            }
            _ => ch.to_string(),
        };
        let one = async {
            ks.refocus_for(2).await?;
            raw_key(&ks.cdp, &ks.session_id, &key, 0, None).await
        };
        match one.await {
            Ok(()) => typed += 1,
            Err(e) if super::press::is_refused(&e.message) => {
                return Err(ActionError::value(format!("{} (typed before it: {typed} of {} characters)", e.message, text.chars().count())));
            }
            Err(_) => {}
        }
        let delay = base_delay * (1.0 + super::windmouse::with_rng(|r| super::windmouse::uniform(r, -jitter, jitter)));
        if delay > 0.0 && delay.is_finite() {
            hands.nap(Duration::from_secs_f64(delay)).await;
        }
    }
    let elapsed_ms = super::super::pyfmt::py_round_int(start.elapsed().as_secs_f64() * 1000.0);
    Ok(ActionResult::content(super::super::pyfmt::py_json(&json!({
        "chars_typed": typed,
        "chars_requested": requested,
        "elapsed_ms": elapsed_ms,
        "landing": landing,
    }))))
}

/// Hold one key `min(max(seconds, 0), 30)` seconds
/// (the requested hold is stealth-accounted), with the held modifiers and
/// no `text`; refocus before the release so it lands in the frame too.
/// The result prints the hold as Python would (`2.0s`, `0s`, `30s`).
pub async fn key_hold(
    ctx: &ActionCtx,
    key: &str,
    seconds: PyNum,
    frame_id: Option<&str>,
    selector: Option<&str>,
) -> Result<ActionResult, ActionError> {
    let ks = key_session(ctx, frame_id, selector).await?;
    let hold = PyNum::py_min(PyNum::py_max(seconds, PyNum::Int(0)), PyNum::Int(MAX_HOLD_SECONDS));
    let spec = vk_for(key)?;
    let key_name = dom_key(key, &spec.code, spec.text.as_deref());
    let mods = combined_mods(ctx, None)?;
    let mut params = key_event("keyDown", &key_name, &spec, mods);
    apart_from_last_release(&ks, &spec.code, 0.02).await;
    ks.refocus().await?;
    let report = key_landing_report(&ks.cdp, &ks.session_id, &ks.where_).await;
    key_event_send(&ks.cdp, &ks.session_id, &params).await?;
    let h = hold.f();
    let (hands, start) = (ctx.state.ext::<Hands>(), Instant::now());
    let early = h > 0.0 && h.is_finite() && tokio::join!(hands.nap(Duration::from_secs_f64(h)), ks.drawn()).0;
    let took = start.elapsed().as_secs_f64();
    report_stealth_delay(if early { took } else { h });
    ks.refocus().await?;
    params.insert("type".into(), json!("keyUp"));
    key_event_send(&ks.cdp, &ks.session_id, &params).await?;
    mark_released(&spec.code);
    if early {
        return Ok(ActionResult::content(format!("{HELD} The key {key} was let go after {took:.1} of {hold} s.")));
    }
    Ok(ActionResult::content(format!("held {key} for {hold}s | {report}")))
}

fn held_report(key: &str, bits: i64) -> ActionResult {
    ActionResult::content(super::super::pyfmt::py_json(&json!({
        "key": key,
        "held_modifiers": mod_names(bits),
    })))
}

/// Press and leave held. The new held set is the old one
/// OR this call's `modifiers` OR the key's own bit (`key='shift'` holds
/// shift), and applies to every later raw action until `key_up`. `text`
/// rides along only with no modifier held.
pub async fn key_down(
    ctx: &ActionCtx,
    key: &str,
    modifiers: Option<&Value>,
    frame_id: Option<&str>,
    selector: Option<&str>,
) -> Result<ActionResult, ActionError> {
    let ks = key_session(ctx, frame_id, selector).await?;
    let spec = vk_for(key)?;
    let key_name = dom_key(key, &spec.code, spec.text.as_deref());
    let held = held_mods(ctx);
    let extra = modifiers_sum(modifiers)?;
    let own_bit = mod_bit(&key.to_lowercase()).unwrap_or(0);
    let new_held = held | extra | own_bit;
    set_held_mods(ctx, new_held);
    let mut params = key_event("keyDown", &key_name, &spec, new_held);
    if let Some(t) = spec.text.as_ref().filter(|_| new_held == 0) {
        params.insert("text".into(), json!(t));
    }
    key_event_send(&ks.cdp, &ks.session_id, &params).await?;
    KEY_DOWN_AT.lock().unwrap().insert(spec.code.clone(), Instant::now());
    let up = [("key", Some(key)), ("frame_id", frame_id), ("selector", selector)].into_iter().filter_map(|(k, v)| Some((k.to_string(), json!(v?)))).collect();
    ctx.state.ext::<Hands>().key_down(&key.to_lowercase(), up);
    Ok(held_report(key, new_held))
}

/// ONE keyUp (with the currently held modifiers), then the
/// key's own modifier bit (if any) is cleared.
pub async fn key_up(
    ctx: &ActionCtx,
    key: &str,
    frame_id: Option<&str>,
    selector: Option<&str>,
) -> Result<ActionResult, ActionError> {
    let ks = key_session(ctx, frame_id, selector).await?;
    let spec = vk_for(key)?;
    let key_name = dom_key(key, &spec.code, spec.text.as_deref());
    let held = held_mods(ctx);
    let own_bit = mod_bit(&key.to_lowercase()).unwrap_or(0);
    let params = key_event("keyUp", &key_name, &spec, held);
    if recently(&KEY_DOWN_AT, &spec.code) {
        ks.drawn().await;
    }
    key_event_send(&ks.cdp, &ks.session_id, &params).await?;
    mark_released(&spec.code);
    ctx.state.ext::<Hands>().key_up(&key.to_lowercase());
    let new_held = held & !own_bit;
    set_held_mods(ctx, new_held);
    Ok(held_report(key, new_held))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(code: &str, vk: i64, text: Option<&str>) -> KeySpec {
        KeySpec {
            code: code.into(),
            vk,
            text: text.map(Into::into),
        }
    }

    #[test]
    fn vk_for_matches_the_contract() {
        assert_eq!(vk_for("Enter").unwrap(), spec("Enter", 13, Some("\r")));
        assert_eq!(vk_for("SPACE").unwrap(), spec("Space", 32, Some(" ")));
        assert_eq!(vk_for("esc").unwrap(), spec("Escape", 27, None));
        assert_eq!(vk_for("f5").unwrap(), spec("F5", 116, None));
        assert_eq!(vk_for("F12").unwrap(), spec("F12", 123, None));
        assert_eq!(vk_for(" ").unwrap(), spec("Space", 32, Some(" ")));
        assert_eq!(vk_for("a").unwrap(), spec("KeyA", 65, Some("a")));
        assert_eq!(vk_for("Z").unwrap(), spec("KeyZ", 90, Some("Z")));
        assert_eq!(vk_for("é").unwrap(), spec("KeyÉ", 201, Some("é")));
        assert_eq!(vk_for("7").unwrap(), spec("Digit7", 55, Some("7")));
        assert_eq!(vk_for("²").unwrap(), spec("Digit²", 178, Some("²")));
        assert_eq!(vk_for(".").unwrap(), spec("Period", 190, Some(".")));
        assert_eq!(vk_for("\\").unwrap(), spec("Backslash", 220, Some("\\")));
        assert_eq!(vk_for("!").unwrap(), spec("Key", 0, Some("!")));
        assert_eq!(vk_for("½").unwrap(), spec("Key", 0, Some("½")));
        assert_eq!(
            vk_for("ß").unwrap_err().to_string(),
            "TypeError: ord() expected a character, but string of length 2 found"
        );
        let e = vk_for("bogus").unwrap_err();
        assert_eq!(e.type_name, "ValueError");
        assert!(e.message.starts_with("unknown key 'bogus'. Valid named keys: alt, arrowdown, arrowleft,"));
        assert!(e.message.ends_with(
            "space, tab. Any single character (letter, digit, punctuation) is also accepted."
        ));
        assert!(vk_for("").unwrap_err().message.starts_with("unknown key ''."));
    }

    #[test]
    fn dom_key_rules() {
        let k = |key: &str| {
            let s = vk_for(key).unwrap();
            dom_key(key, &s.code, s.text.as_deref())
        };
        assert_eq!(k("space"), " ");
        assert_eq!(k(" "), " ");
        assert_eq!(k("enter"), "Enter");
        assert_eq!(k("ArrowLeft"), "ArrowLeft");
        assert_eq!(k("h"), "h");
        assert_eq!(k("H"), "H");
        assert_eq!(k("."), ".");
    }

    #[test]
    fn valid_keys_sorted() {
        let v = valid_keys();
        assert_eq!(v.len(), 45);
        assert_eq!(&v[..3], &["alt", "arrowdown", "arrowleft"]);
        assert_eq!(&v[20..24], &["f1", "f10", "f11", "f12"]);
        assert_eq!(*v.last().unwrap(), "tab");
    }
}
