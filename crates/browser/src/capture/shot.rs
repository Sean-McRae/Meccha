//! `GET /shot`, the visual stagnation tracker, `_active_url` / `_tab_lost_note`, and the `screenshot` action
//! override.

use super::img::{self, Filter, PngLevel};
use super::hold::Drawing;
use super::region::{self, Region};
use super::still::{self, Look};
use super::{focused_page, links, marks, py_float_parse, CaptureState};
use crate::daemon_state::DaemonState;
use crate::dispatch::{Request, Response};
use crate::pyfmt::py_round_int;
use crate::session::Page;
use crate::traits::{Action, ActionCtx, ActionError, ActionResult, ParamKind, ParamSpec};
use futures_util::future::BoxFuture;
use serde_json::{json, Map, Value};
use std::sync::atomic::Ordering;
use std::time::Duration;

/// `STATE_SUBSTEP_TIMEOUT` (`MECCHA_BROWSER_STATE_SUBSTEP_TIMEOUT`, default 2 s):
/// the bound on `_active_url`.
pub fn state_substep_timeout() -> Duration {
    let s = std::env::var("MECCHA_BROWSER_STATE_SUBSTEP_TIMEOUT")
        .ok()
        .and_then(|v| py_float_parse(&v))
        .filter(|v| v.is_finite() && *v >= 0.0)
        .unwrap_or(2.0);
    Duration::from_secs_f64(s)
}

/// `req.query.get(k, '').lower() in ('1', 'true', 'yes')`.
pub(super) fn query_flag(req: &Request, k: &str) -> bool {
    matches!(
        req.query_get(k).unwrap_or("").to_lowercase().as_str(),
        "1" | "true" | "yes"
    )
}

/// `/shot`'s `scale`: `float(q.get('scale', '1') or 1)` (unparseable is
/// 1.0), clamped to `[1, 8]` with Python's `max`/`min` (NaN gives 1.0).
pub fn parse_scale(raw: Option<&str>) -> f64 {
    let s = match raw {
        None | Some("") => 1.0,
        Some(v) => py_float_parse(v).unwrap_or(1.0),
    };
    // max(1.0, min(s, 8.0)) with CPython's comparison-based min/max.
    let m = if 8.0 < s { 8.0 } else { s };
    if m > 1.0 {
        m
    } else {
        1.0
    }
}

/// The bytes with any transparency composited
/// over white, re-encoded as PNG; unchanged when there is no alpha (JPEG
/// frames pass through) or when the bytes do not decode.
pub fn flatten_png(data: Vec<u8>) -> Vec<u8> {
    flatten_opened(data).0
}

/// [`flatten_png`], with the picture it decoded when that is still what the
/// bytes hold, so the caller need not decode them again.
fn flatten_opened(data: Vec<u8>) -> (Vec<u8>, Option<img::Opened>) {
    match img::open(&data) {
        Ok(o) if o.needs_flatten() => (img::encode_png(&o.flatten(), PngLevel::Default), None),
        o => (data, o.ok()),
    }
}

/// Nearest-neighbour resize to
/// `(max(1, round(w*scale)), max(1, round(h*scale)))`, always saved as PNG;
/// the original bytes if anything fails.
pub fn upscale(data: Vec<u8>, scale: f64) -> Vec<u8> {
    let Ok(o) = img::open(&data) else {
        return data;
    };
    let px = match o.mode {
        img::Mode::L | img::Mode::I16 => o.luma(),
        _ if o.needs_flatten() => o.rgba(),
        _ => o.rgb(),
    };
    let w = py_round_int(o.width as f64 * scale).max(1) as u32;
    let h = py_round_int(o.height as f64 * scale).max(1) as u32;
    img::encode_png(&img::resize_nearest(&px, w, h), PngLevel::Default)
}

/// A picture of the whole viewport in CSS pixels, the ones the mouse
/// actions take: a dense screen captures two or three to each.
pub fn to_css_size(data: Vec<u8>, w: f64, h: f64) -> Vec<u8> {
    let Ok(o) = img::open(&data) else { return data };
    let ratio = o.width as f64 / w.max(1.0);
    if !(1.02..=8.0).contains(&ratio) || (o.height as f64 / h.max(1.0) - ratio).abs() > 0.05 {
        return data;
    }
    let px = if o.needs_flatten() { o.rgba() } else { o.rgb() };
    img::encode_png(&img::resample(&px, w.round() as u32, h.round() as u32, Filter::Bilinear), PngLevel::Default)
}

/// How a pixel of the returned picture maps to a viewport coordinate; `None`
/// when they are the same.
fn mapping(data: &[u8], clip: Option<[f64; 4]>, css: Option<(f64, f64)>) -> Option<String> {
    let (w, _) = image::ImageReader::new(std::io::Cursor::new(data)).with_guessed_format().ok()?.into_dimensions().ok()?;
    let (x, y, cw) = match clip {
        Some([x, y, w, _]) => (x, y, w),
        None => (0.0, 0.0, css?.0),
    };
    let s = w as f64 / cw.max(1.0);
    if x == 0.0 && y == 0.0 && (s - 1.0).abs() < 0.01 {
        return None;
    }
    let n = |v: f64| format!("{}", (v * 100.0).round() / 100.0);
    Some(format!("viewport x = {} + px/{s}, y = {} + py/{s}", n(x), n(y), s = n(s)))
}

/// The viewport's size in CSS pixels, scroll bars included: the picture's
/// own frame, and the mouse's.
/// The largest canvas, if it fills much of the window and is drawn with
/// fewer pixels than it is shown with.
const COARSE_JS: &str = "(() => { let b = null, most = innerWidth * innerHeight / 4;
  for (const c of document.querySelectorAll('canvas')) { const r = c.getBoundingClientRect(); if (r.width * r.height > most) { most = r.width * r.height; b = [c, r]; } }
  if (!b) return null; const [c, r] = b, w = Math.round(r.width * devicePixelRatio), h = Math.round(r.height * devicePixelRatio);
  return c.width < w * 0.9 && !/pixelated|crisp/.test(getComputedStyle(c).imageRendering) ? `${c.width}×${c.height} pixels, enlarged to ${w}×${h}` : null; })()";

/// The words in view, each run of text and each field with its place: what a
/// picture shows and does not say. A password shows as dots there as well.
/// Measured on a cold page of an encyclopedia or a handbook: 50 to 130 ms, so
/// no answer waits for it. It stops after 250 ms: on a page with tens of
/// thousands of texts the last ones may be missing, and a place there is said
/// in pixels.
const WORDS_JS: &str = "(() => { const out = [], end = performance.now() + 250, W = innerWidth, H = innerHeight;
  const inView = r => r.width > 1 && r.height > 1 && r.right > 0 && r.bottom > 0 && r.left < W && r.top < H;
  const put = (t, r) => { t = t.slice(0, 1000).replace(/\\s+/g, ' ').trim().slice(0, 200); if (t) out.push([t, r.left, r.top, r.width, r.height]); };
  const walk = document.createTreeWalker(document.body || document, NodeFilter.SHOW_TEXT), range = document.createRange();
  for (let n, seen = 1; (n = walk.nextNode()) && out.length < 1500 && (seen++ % 64 || performance.now() < end);) { const p = n.parentElement;
    if (!p || !/\\S/.test(n.data) || /^(SCRIPT|STYLE|NOSCRIPT|TEMPLATE|TEXTAREA|OPTION)$/.test(p.tagName)) continue;
    range.selectNodeContents(n); const r = range.getBoundingClientRect();
    if (inView(r) && (!p.checkVisibility || p.checkVisibility({checkOpacity: true, checkVisibilityCSS: true}))) put(n.data, r); }
  for (const e of document.querySelectorAll('input, textarea, select, button, [role=button], img[alt]')) { if (out.length >= 1800) break; const r = e.getBoundingClientRect(); if (!inView(r)) continue;
    const button = e.tagName === 'BUTTON', said = ((button || e.getAttribute('role') === 'button') && e.innerText) || e.getAttribute('aria-label') || (button || e.type === 'password' || e.type === 'hidden' || /password|one-time|cc-/.test(e.autocomplete || '') ? '' : e.tagName === 'SELECT' ? e.selectedOptions[0]?.text : e.value) || e.placeholder || e.alt || (e.labels && e.labels[0]?.innerText) || '';
    put(String(said), r); }
  return [document.title, location.href, out]; })()";

/// What stands in the picture: `clip` is the part of the page it shows,
/// `size` its pixels.
async fn read(page: Page, clip: Option<[f64; 4]>, css: Option<(f64, f64)>, size: (u32, u32)) -> Option<super::Read> {
    let said = tokio::time::timeout(Duration::from_secs(3), page.evaluate(WORDS_JS)).await.ok()?.ok()?;
    let [x, y, w, h] = clip.or_else(|| css.map(|(w, h)| [0.0, 0.0, w, h]))?;
    let k = (f64::from(size.0) / w.max(1.0), f64::from(size.1) / h.max(1.0));
    let words = said.get(2)?.as_array()?.iter().filter_map(|one| {
        let n = |i: usize| one.get(i)?.as_f64();
        // What lies in the picture of it.
        let (l, t) = (n(1)?.max(x), n(2)?.max(y));
        let (r, b) = ((n(1)? + n(3)?).min(x + w), (n(2)? + n(4)?).min(y + h));
        (r > l && b > t).then(|| Some((one.get(0)?.as_str()?.to_string(), [(l - x) * k.0, (t - y) * k.1, (r - l) * k.0, (b - t) * k.1])))?
    });
    let (title, at) = (said.get(0)?.as_str()?, said.get(1)?.as_str()?);
    // An address may hold a key behind its question mark.
    let at = at.split(['?', '#']).next().unwrap_or(at);
    Some(super::Read { page: if title.is_empty() { at.to_string() } else { format!("{at} \"{title}\"") }, words: words.collect() })
}

pub(super) async fn coarse(page: &Page) -> Option<String> {
    page.evaluate(COARSE_JS).await.ok()?.as_str().map(str::to_string)
}

/// Said with every picture of a page whose largest canvas is coarse.
pub async fn blurred(page: &Page) -> Option<String> {
    coarse(page).await.map(|sizes| coarse_words(&sizes))
}

fn coarse_words(sizes: &str) -> String {
    format!("the page drew this coarser than the screen: {sizes}. Pages do so by themselves where drawing is slow, as on this machine, so blur here need not be a fault of the work. For a sharp picture let the page draw at full size while you look")
}

/// Stands with a picture of a moving page that `/shot` did not take.
pub const MOVING: &str = "the page moves by itself: this is one moment of it";

async fn css_viewport(page: &Page) -> Option<(f64, f64)> {
    let v = page.evaluate("[innerWidth, innerHeight]").await.ok()?;
    let f = |i: usize| v.get(i).and_then(Value::as_f64).filter(|v| *v > 0.0);
    Some((f(0)?, f(1)?))
}

fn hex(bytes: &[u8]) -> String {
    const D: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(D[(b >> 4) as usize] as char);
        s.push(D[(b & 15) as usize] as char);
    }
    s
}

fn unhex(s: &str) -> Vec<u8> {
    let v = |c: u8| match c {
        b'0'..=b'9' => c - b'0',
        b'a'..=b'f' => c - b'a' + 10,
        _ => 0,
    };
    s.as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|p| (v(p[0]) << 4) | v(p[1]))
        .collect()
}

/// A 128x80 grayscale fingerprint (Pillow
/// `convert('L').resize((128, 80), BILINEAR)`) compared with the previous
/// shot's; changed when more than 0.3% of cells moved by over 12 levels.
/// `None` (the contract's `{}`, omitted from the body) when the bytes do not
/// decode, leaving the state untouched. The fingerprint is kept hex-encoded
/// in `S['visual']['fp']`.
pub fn visual_track(state: &DaemonState, data: &[u8]) -> Option<Value> {
    Some(track_opened(state, &img::open(data).ok()?))
}

/// [`visual_track`] of a decoded picture.
fn track_opened(state: &DaemonState, o: &img::Opened) -> Value {
    let fp = img::resample(&o.luma(), 128, 80, Filter::Bilinear).data;
    let mut v = state.visual.lock().unwrap();
    let mut changed = true;
    if let Some(prev) = v.fp.as_deref().map(unhex) {
        if prev.len() == fp.len() {
            let moved = prev.iter().zip(&fp).filter(|(a, b)| a.abs_diff(**b) > 12).count();
            changed = moved as f64 > fp.len() as f64 * 0.003;
        }
    }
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

/// `location.href` of the focused tab, `''` on any
/// error. The evaluate is bounded (`STATE_SUBSTEP_TIMEOUT`): a renderer
/// blocked by a manual-mode dialog otherwise hangs it forever.
pub async fn active_url(page: Option<&Page>) -> String {
    let Some(page) = page else {
        return String::new();
    };
    let r = page
        .send_timeout(
            "Runtime.evaluate",
            json!({"expression": "location.href", "returnByValue": true}),
            state_substep_timeout(),
        )
        .await;
    match r {
        Ok(v) => v
            .pointer("/result/value")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        Err(_) => String::new(),
    }
}

/// Set when the page we were driving
/// vanished (the last page was a real URL and the active tab is now blank,
/// `about:` or `chrome:`).
pub fn tab_lost_note(state: &DaemonState, active: &str) -> Option<String> {
    let last = state.session.lock().unwrap().last_url.clone()?;
    if !last.is_empty()
        && last.starts_with("http")
        && (active.is_empty() || active.starts_with("about:") || active.starts_with("chrome:"))
    {
        let shown = if active.is_empty() { "blank" } else { active };
        return Some(format!(
            "active tab is now {shown}; last page was {last}. The browser may have restarted — re-navigate before trusting recent actions."
        ));
    }
    None
}

/// `GET /shot`.
///
/// Query: `fresh` (1/true/yes), `clip=x,y,w,h` (viewport CSS px),
/// `clip_index=N`, `scale=F` (1-8, nearest-neighbour), `quality=N` (1-100,
/// JPEG for direct captures), `full` (1/true/yes: the page beyond the view,
/// where `clip` counts from its top left), `marks` (1/true/yes), `timeout` (bounded_read),
/// `at` (seconds after opening, or `now`: the page itself; see [`still`]).
pub async fn shot(state: std::sync::Arc<DaemonState>, req: Request) -> Result<Response, ActionError> {
    if state.instance().is_none() {
        return Ok(Response::json(400, json!({"error": "no session"})));
    }
    let page = focused_page(&state).await;
    super::super::pages::start::without(page.as_ref().ok(), shot_of(state, req)).await
}

/// Pictures of one session that are kept; older ones go.
const PICTURES_KEPT: usize = 200;

/// Write a picture as a file of its own, `screenshot-<n>.png`: one taken
/// later never changes what an earlier path shows. `kind`: which moment of a
/// page that moves it shows, `-at<ms>`, or `-moving` where that is not known.
fn keep_picture(state: &DaemonState, data: &[u8], kind: &str) -> std::io::Result<std::path::PathBuf> {
    let dir = &state.paths.data_dir;
    crate::launch::create_private_dir(dir)?;
    let cap = state.ext::<CaptureState>();
    let mut kept = cap.pictures.lock().unwrap();
    let ext = if img::is_jpeg(data) { "jpg" } else { "png" };
    loop {
        kept.0 += 1;
        // A data dir of the user's own holds those of earlier sessions.
        if ["png", "jpg"].iter().any(|e| dir.join(format!("screenshot-{}{kind}.{e}", kept.0)).exists()) {
            continue;
        }
        let path = dir.join(format!("screenshot-{}{kind}.{ext}", kept.0));
        std::fs::write(&path, data)?;
        kept.1.push_back(path.clone());
        if kept.1.len() > PICTURES_KEPT {
            let _ = kept.1.pop_front().map(std::fs::remove_file);
        }
        return Ok(path);
    }
}

async fn shot_of(state: std::sync::Arc<DaemonState>, req: Request) -> Result<Response, ActionError> {
    let links = links(&state);
    let scale = parse_scale(req.query_get("scale"));
    let page = focused_page(&state).await;
    // Of a page that moves by itself, the moment shown, in ms, where it is known.
    let moves: Option<Option<f64>>;
    let (mut repeated, mut not, mut coarse, mut sized) = (0, None, None, None);
    let p = page.as_ref().map_err(Clone::clone)?;
    // Behind a dialog the page answers nothing.
    let open = crate::input::pending_dialog(&state, p.instance()).is_some_and(|d| !d.is_null());
    let since = std::time::Instant::now();
    // At rest it need not draw for a picture that is taken of a copy.
    super::rest::asleep(&state).await;
    let rests = !open && super::hold::rests(p).await;
    let mut held = if open || rests { Drawing::None } else { super::hold::hold(p).await };
    let draws = rests || !matches!(held, Drawing::None);
    // A picture drawn anew all the time is large as a PNG, and slow
    // to pack; `fresh` still asks for one without loss, and a part
    // of the page is small and wanted for its detail.
    let mut req = req.clone();
    // The copy a moving page is shown in has only what is in view.
    let full = query_flag(&req, "full");
    let part = full || ["clip", "clip_index"].iter().any(|k| req.query_get(k).is_some());
    if draws && !part && !query_flag(&req, "fresh") && req.query_get("quality").is_none() {
        req.query.push(("quality".into(), "90".into()));
    }
    let look = if open || full { Look::Rests } else { still::look(&state, p, &links, &req, draws, since).await };
    let taken = if let Look::Held(region, at, ran, rough) = look {
        coarse = rough.filter(|_| !part);
        moves = Some(Some(at));
        repeated = ran;
        Ok(region)
    } else {
        moves = matches!(look, Look::Moves | Look::Not(_, true)).then_some(None);
        if let Look::Not(why, _) = look {
            not = Some(why);
        }
        if rests {
            held = super::hold::hold(p).await;
        }
        region::capture_region(p, &links, &req).await
    };
    if matches!(moves, Some(None)) && !part {
        (coarse, sized) = tokio::join!(self::coarse(p), super::canvas::sizes(p));
    }
    if let Drawing::Held(h) = held {
        h.release().await;
    }
    let (mut data, clip_desc, blank, clip) = match taken? {
        Region::Invalid(resp) => return Ok(resp),
        Region::Captured {
            data,
            clip_desc,
            blank,
            clip,
        } => (data, clip_desc, blank, clip),
    };
    let opened;
    (data, opened) = flatten_opened(data);
    // Full-viewport shots feed the stagnation tracker, before upscale/marks
    // so fingerprints compare like with like; clips are too partial.
    let visual = match (&clip, &opened) {
        _ if matches!(moves, Some(Some(_))) => None,
        (Some(_), _) => None,
        (None, Some(o)) => Some(track_opened(&state, o)),
        (None, None) => visual_track(&state, &data),
    };
    drop(opened);
    let mut css = None;
    if clip.is_none() {
        if let Ok(p) = &page {
            css = css_viewport(p).await;
        }
        if let Some((w, h)) = css {
            data = to_css_size(data, w, h);
        }
        if scale != 1.0 {
            data = upscale(data, scale);
        }
    }
    let maps = mapping(&data, clip, css);
    // Of one that moves, or that is taken of a copy, the page says no more
    // where things were.
    // It is asked right now, before anything else can be done to the page.
    let words = match (&page, image::ImageReader::new(std::io::Cursor::new(&data)).with_guessed_format().ok().and_then(|r| r.into_dimensions().ok())) {
        (Ok(p), Some(size)) if moves.is_none() && !open => Some(tokio::spawn(read(p.clone(), clip, css, size))),
        _ => None,
    };
    let mut marks_out = None;
    if query_flag(&req, "marks") {
        let p = page.as_ref().map_err(Clone::clone)?;
        let (d, m) = marks::marks_overlay(p, &links, data, clip).await?;
        data = d;
        marks_out = Some(m);
    }
    let kind = match moves {
        None => String::new(),
        Some(None) => "-moving".into(),
        Some(Some(at)) => format!("-at{at:.0}"),
    };
    let path = keep_picture(&state, &data, &kind).map_err(|e| ActionError::new("OSError", e.to_string()))?;
    if let Some(words) = words {
        let cap = state.ext::<CaptureState>();
        let mut read = cap.read.lock().unwrap();
        read.push_back((path.clone(), words));
        if read.len() > 8 {
            read.pop_front();
        }
    }
    let mut out = Map::new();
    out.insert("ok".into(), Value::Bool(true));
    out.insert("path".into(), Value::String(path.to_string_lossy().into_owned()));
    out.insert("bytes".into(), json!(data.len()));
    out.insert("blank_suspected".into(), Value::Bool(blank));
    if let Some(at) = moves {
        match at {
            None => out.insert("moves".into(), json!("by itself; this is the page as it stands now, after everything done on it")),
            Some(at) => {
                let ran = if repeated > 0 { "; what you ran on the page was run on the copy too" } else { "" };
                out.insert("at".into(), json!(format!("{} s after opening, in a copy of the page with its clock held{ran}", (at / 100.0).round() / 10.0)))
            }
        };
    }
    if let Some(sizes) = coarse {
        out.insert("canvas".into(), json!(coarse_words(&sizes)));
    }
    let (emptied, often) = sized.unwrap_or_default();
    for (key, which) in [("canvas_empty", emptied), ("canvas_sized", often)] {
        if let Some(which) = which {
            out.insert(key.into(), Value::String(which));
        }
    }
    if let Some(why) = not {
        out.insert("not_at".into(), json!(format!("this is the page as it stands now, not the moment asked for: {why}")));
    }
    if let Some(v) = visual {
        out.insert("visual".into(), v);
    }
    if let Some(m) = marks_out {
        let drawn = m.len();
        out.insert("marks".into(), Value::Array(m));
        out.insert("marks_drawn".into(), json!(drawn));
    }
    if let Some(c) = clip_desc.filter(|c| !c.is_empty()) {
        out.insert("clip".into(), Value::String(c));
    }
    if scale != 1.0 {
        out.insert("scale".into(), json!(scale));
    }
    if let Some(m) = maps {
        out.insert("coordinates".into(), Value::String(m));
    }
    let active = active_url(page.as_ref().ok()).await;
    if active.starts_with("http") {
        state.session.lock().unwrap().last_url = Some(active);
    } else if let Some(note) = tab_lost_note(&state, &active) {
        out.insert("tab_lost".into(), Value::Bool(true));
        out.insert("note".into(), Value::String(note));
    }
    Ok(Response::ok(Value::Object(out)))
}

// ---------------------------------------------------------------------------
// The `screenshot` action (the input package override)

/// the `screenshot` action's description (verbatim).
pub const SCREENSHOT_DESCRIPTION: &str = "Take a screenshot of the current viewport and save it to a file, returning the path. If file_name is omitted, a unique name is auto-generated every call (safe to call repeatedly in a fast batch to catch a transient animation/spinner — each call always gets its OWN file, never overwriting a previous one).";

/// `time.monotonic_ns()` (CLOCK_MONOTONIC on Linux, as CPython).
pub fn monotonic_ns() -> u128 {
    if let Some(now) = meccha_sys::clock::monotonic() {
        return now.as_nanos();
    }
    use std::sync::OnceLock;
    static START: OnceLock<std::time::Instant> = OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_nanos()
}

/// browser-use `FileSystem.sanitize_filename`: the basename; spaces to
/// hyphens; only `[A-Za-z0-9_\-.()]` and CJK U+4E00-U+9FFF kept in the
/// name part; hyphen runs collapsed; `-`/`.` stripped from both ends; empty
/// becomes `file`; the extension lower-cased.
pub fn sanitize_filename(file_name: &str) -> String {
    let base = file_name.rsplit('/').next().unwrap_or(file_name);
    let Some((name, ext)) = base.rsplit_once('.') else {
        return base.to_string();
    };
    let name = name.replace(' ', "-");
    let kept: String = name
        .chars()
        .filter(|c| {
            c.is_ascii_alphanumeric()
                || matches!(c, '_' | '-' | '.' | '(' | ')')
                || ('\u{4e00}'..='\u{9fff}').contains(c)
        })
        .collect();
    let mut collapsed = String::with_capacity(kept.len());
    for c in kept.chars() {
        if c == '-' && collapsed.ends_with('-') {
            continue;
        }
        collapsed.push(c);
    }
    let trimmed = collapsed.trim_matches(|c| c == '-' || c == '.');
    let name = if trimmed.is_empty() { "file" } else { trimmed };
    format!("{name}.{}", ext.to_lowercase())
}

/// the `screenshot` action: always persisted under the FileSystem dir, with
/// a unique auto name (monotonic ns + a call counter) when none is given.
pub async fn screenshot_action(ctx: &ActionCtx, file_name: Option<String>) -> Result<ActionResult, ActionError> {
    super::super::pages::start::without(Some(&ctx.page), screenshot_of(ctx, file_name)).await
}

async fn screenshot_of(ctx: &ActionCtx, file_name: Option<String>) -> Result<ActionResult, ActionError> {
    let mut note = String::new();
    let bytes = region::take_screenshot(&ctx.page).await?;
    if super::hold::moves(&ctx.state, &ctx.page).await {
        note.push_str(&format!("; {MOVING}"));
        if let Some(words) = blurred(&ctx.page).await {
            note.push_str(&format!("; {words}"));
        }
    }
    let ext = if img::is_jpeg(&bytes) { "jpg" } else { "png" };
    let mut name = match file_name.filter(|n| !n.is_empty()) {
        Some(n) => n,
        None => {
            let n = ctx.state.ext::<CaptureState>().shot_seq.fetch_add(1, Ordering::SeqCst) + 1;
            format!("screenshot_{}_{}.{}", monotonic_ns(), n, ext)
        }
    };
    let lower = name.to_lowercase();
    if !(lower.ends_with(".png") || lower.ends_with(".jpg") || lower.ends_with(".jpeg")) {
        name = format!("{name}.{ext}");
    }
    let name = sanitize_filename(&name);
    let path = ctx.file_system_dir.join(&name);
    let _ = std::fs::create_dir_all(&ctx.file_system_dir);
    std::fs::write(&path, &bytes).map_err(|e| ActionError::new("OSError", e.to_string()))?;
    let shown = path.to_string_lossy().into_owned();
    Ok(ActionResult {
        extracted_content: Some(format!("Screenshot saved to {shown}{note}")),
        long_term_memory: Some(format!("Screenshot saved to {name}. Full path: {shown}")),
        attachments: vec![shown],
        ..Default::default()
    })
}

/// The `screenshot` registry action (replaces the browser-use built-in in
/// its slot); the input package/the control package register it.
pub struct ScreenshotAction;

const SCREENSHOT_PARAMS: &[ParamSpec] = &[ParamSpec {
    name: "file_name",
    kind: ParamKind::Str,
    optional: true,
    default: Some("null"),
    description: "",
}];

impl Action for ScreenshotAction {
    fn name(&self) -> &'static str {
        "screenshot"
    }
    fn description(&self) -> &'static str {
        SCREENSHOT_DESCRIPTION
    }
    fn params(&self) -> &'static [ParamSpec] {
        SCREENSHOT_PARAMS
    }
    fn run<'a>(
        &'a self,
        ctx: &'a ActionCtx,
        params: Map<String, Value>,
    ) -> BoxFuture<'a, Result<ActionResult, ActionError>> {
        Box::pin(async move {
            let file_name = match params.get("file_name") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => Some(s.clone()),
                Some(other) => return Err(ActionError::value(format!("file_name must be a string, got {other}"))),
            };
            screenshot_action(ctx, file_name).await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_agree_with_mouse_coordinates_at_any_pixel_ratio() {
        let px = img::Pixels { width: 200, height: 100, channels: 3, data: vec![90; 200 * 100 * 3] };
        let dense = img::encode_png(&px, PngLevel::Default);
        // Two device pixels to a CSS pixel: brought to the viewport's size.
        let fit = to_css_size(dense.clone(), 100.0, 50.0);
        assert_eq!(img::open(&fit).map(|o| (o.width, o.height)).ok(), Some((100, 50)));
        assert_eq!(mapping(&fit, None, Some((100.0, 50.0))), None);
        // Already the same, or not a picture of this viewport: untouched.
        assert_eq!(to_css_size(dense.clone(), 200.0, 100.0), dense);
        assert_eq!(to_css_size(dense.clone(), 100.0, 90.0), dense);
        // A zoomed region says how to get back.
        assert_eq!(
            mapping(&dense, Some([30.0, 40.5, 50.0, 25.0]), None).as_deref(),
            Some("viewport x = 30 + px/4, y = 40.5 + py/4")
        );
    }

    use crate::launch::LaunchConfig;
    use img::{encode_png, Pixels};

    #[test]
    fn scale_parsing_follows_python() {
        assert_eq!(parse_scale(None), 1.0);
        assert_eq!(parse_scale(Some("")), 1.0);
        assert_eq!(parse_scale(Some("3")), 3.0);
        assert_eq!(parse_scale(Some("0.5")), 1.0);
        assert_eq!(parse_scale(Some("20")), 8.0);
        assert_eq!(parse_scale(Some("abc")), 1.0);
        assert_eq!(parse_scale(Some("nan")), 1.0);
        assert_eq!(parse_scale(Some("inf")), 8.0);
    }

    #[test]
    fn sanitize_filename_matches_browser_use() {
        assert_eq!(sanitize_filename("before.png"), "before.png");
        assert_eq!(sanitize_filename("../x/My Shot!!.PNG"), "My-Shot.png");
        assert_eq!(sanitize_filename("a -- b.jpg"), "a-b.jpg");
        assert_eq!(sanitize_filename("...png"), "file.png");
        assert_eq!(sanitize_filename("noext"), "noext");
        assert_eq!(sanitize_filename("截图.png"), "截图.png");
        assert_eq!(sanitize_filename("-.x(1).JPeG"), "x(1).jpeg");
    }

    #[test]
    fn flatten_and_upscale() {
        let clear = Pixels::filled(4, 2, &[0, 0, 0, 0]);
        let flat = flatten_png(encode_png(&clear, PngLevel::Fast));
        let o = img::open(&flat).unwrap();
        assert_eq!(o.mode, img::Mode::Rgb);
        assert!(o.rgb().data.iter().all(|v| *v == 255), "alpha over white, not black");
        let rgb = encode_png(&Pixels::filled(4, 2, &[1, 2, 3]), PngLevel::Fast);
        assert_eq!(flatten_png(rgb.clone()), rgb, "no alpha: bytes untouched");
        assert_eq!(flatten_png(b"junk".to_vec()), b"junk".to_vec());
        let up = img::open(&upscale(rgb, 2.5)).unwrap();
        assert_eq!((up.width, up.height), (10, 5));
        assert_eq!(upscale(b"junk".to_vec(), 3.0), b"junk".to_vec());
    }

    #[test]
    fn visual_tracker_counts_unchanged_shots_and_actions() {
        let st = DaemonState::for_config(LaunchConfig::default());
        let white = encode_png(&Pixels::filled(1280, 800, &[255, 255, 255]), PngLevel::Fast);
        let v = visual_track(&st, &white).unwrap();
        assert_eq!(v["changed_since_last_shot"], true);
        st.visual.lock().unwrap().acts += 3;
        let v = visual_track(&st, &white).unwrap();
        assert_eq!(
            v,
            json!({"changed_since_last_shot": false, "unchanged_shots": 1, "actions_since_visual_change": 3})
        );
        // A one-line text change: a 300x16 dark strip.
        let mut p = Pixels::filled(1280, 800, &[255, 255, 255]);
        for y in 8..24 {
            for x in 8..308 {
                let i = (y * 1280 + x) * 3;
                p.data[i..i + 3].copy_from_slice(&[0, 0, 0]);
            }
        }
        let v = visual_track(&st, &encode_png(&p, PngLevel::Fast)).unwrap();
        assert_eq!(
            v,
            json!({"changed_since_last_shot": true, "unchanged_shots": 0, "actions_since_visual_change": 0})
        );
        assert!(visual_track(&st, b"junk").is_none());
        assert_eq!(
            st.visual.lock().unwrap().unchanged_shots,
            0,
            "undecodable leaves state alone"
        );
    }

    #[test]
    fn tab_lost_note_text() {
        let st = DaemonState::for_config(LaunchConfig::default());
        assert_eq!(tab_lost_note(&st, ""), None);
        st.session.lock().unwrap().last_url = Some("https://example.com/".into());
        assert_eq!(
            tab_lost_note(&st, "about:blank").unwrap(),
            "active tab is now about:blank; last page was https://example.com/. The browser may have restarted — re-navigate before trusting recent actions."
        );
        assert!(tab_lost_note(&st, "").unwrap().starts_with("active tab is now blank;"));
        assert_eq!(tab_lost_note(&st, "file:///x"), None);
    }

    #[test]
    fn monotonic_ns_increases() {
        let a = monotonic_ns();
        let b = monotonic_ns();
        assert!(b >= a && a > 0);
    }
}
