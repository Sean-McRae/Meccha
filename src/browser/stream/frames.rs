//! The pushed-frame store (Pyris `_LATEST_FRAME`, `_FRAME_RING`,
//! `_FRAME_EVENT`) and the pixel helpers every frame-fed op shares
//! (`_frame_image`, `_frame_scale`, `_region_box`, `_region_hash`,
//! `_frame_stamp`, `_prev_frame_image`, `_frame_interval_s`).
//!
//! # Pulse semantics (MUST PRESERVE)
//!
//! Pyris pulses an `asyncio.Event` per pushed frame (`set()` then
//! `clear()`): only coroutines already waiting wake, and a waiter that
//! starts later does not see an old pulse. Asyncio is single threaded, so
//! "already waiting" means "waiting since the state it last read". Here
//! frames arrive on another task, so a waiter names the frame id it last
//! looked at and [`FrameStore::wait_frame_after`] returns once a frame with
//! a newer id has been pushed. That is the same rule without the window a
//! bare `Notify::notify_waiters` would leave between reading a frame and
//! starting to wait.
//!
//! # Snapshots
//!
//! Pyris reads `_frame_image()` and then `_frame_stamp(img)` with no await
//! in between, so the image, id and timestamp always belong together.
//! [`FrameStore::latest`] returns a [`Snap`] holding all of them, decoded
//! at most once per frame (the `img` cache).

use super::pyval::{self, float_of, get_or, int_of_float};
use crate::browser::daemon_state::now;
use crate::browser::pyfmt;
use crate::browser::traits::{ActionError, Frame};
use base64::Engine as _;
use image::RgbImage;
use serde_json::{json, Map, Value};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Notify;

/// `_FRAME_RING = deque(maxlen=90)`: about 1.5 s at 60 fps.
pub const FRAME_RING_MAX: usize = 90;

/// An earlier frame to diff against: `(image, id, ts)`.
pub type PrevFrame = (Arc<RgbImage>, u64, f64);

/// The latest frame's fields, read under the lock.
type CurPick = (u64, f64, Arc<String>, Value, Option<Arc<RgbImage>>);

/// Which earlier frame a diff uses, read under the lock.
enum PrevPick {
    None,
    Ring(Arc<String>, u64, f64),
    Prev(Arc<String>, u64, f64, Option<Arc<RgbImage>>),
}

#[derive(Default)]
struct Inner {
    id: u64,
    ts: f64,
    data: Option<Arc<String>>,
    meta: Value,
    img: Option<Arc<RgbImage>>,
    prev_data: Option<Arc<String>>,
    prev_ts: f64,
    prev_id: u64,
    prev_img: Option<Arc<RgbImage>>,
    ring: VecDeque<(u64, f64, Arc<String>)>,
}

/// The latest pushed frame, as one consistent reading.
#[derive(Clone)]
pub struct Snap {
    pub id: u64,
    /// `time.time()` at push.
    pub ts: f64,
    /// Base64 JPEG exactly as CDP sent it.
    pub data: Arc<String>,
    /// `Page.screencastFrame.metadata` (`{}` when none).
    pub meta: Value,
    /// The decoded RGB image.
    pub img: Arc<RgbImage>,
}

impl Snap {
    /// pyris: `_frame_scale(img)`: frame pixels per viewport CSS px.
    pub fn scale(&self) -> f64 {
        frame_scale(&self.img, &self.meta)
    }
}

/// The frame store. One per daemon (`StreamState::frames`).
pub struct FrameStore {
    inner: Mutex<Inner>,
    pulse: Notify,
}

impl Default for FrameStore {
    fn default() -> Self {
        FrameStore {
            inner: Mutex::new(Inner {
                meta: json!({}),
                ..Default::default()
            }),
            pulse: Notify::new(),
        }
    }
}

/// pyris: `_frame_scale(img)`: `img.width / deviceWidth`, or 1.0 when the
/// metadata has no (or a zero) `deviceWidth`.
pub fn frame_scale(img: &RgbImage, meta: &Value) -> f64 {
    match meta.get("deviceWidth") {
        Some(dw) if pyfmt::truthy(dw) => match pyfmt::py_float(dw) {
            Some(d) if d != 0.0 => img.width() as f64 / d,
            _ => 1.0,
        },
        _ => 1.0,
    }
}

/// Decode a base64 JPEG the way `Image.open(...).convert('RGB')` does.
pub fn decode_frame(data: &str) -> Result<RgbImage, ActionError> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data.as_bytes())
        .map_err(|e| ActionError::new("binascii.Error", e.to_string()))?;
    image::load_from_memory(&bytes)
        .map(|im| im.to_rgb8())
        .map_err(|_| ActionError::new("PIL.UnidentifiedImageError", "cannot identify image file"))
}

impl FrameStore {
    /// pyris: `_push_frame(data, meta)`. Keeps the previous frame (and its
    /// decoded image, if any), appends to the ring and pulses waiters.
    pub fn push(&self, data: String, meta: Value) -> Arc<String> {
        let data = Arc::new(data);
        {
            let mut f = self.inner.lock().unwrap();
            if f.data.is_some() {
                f.prev_data = f.data.take();
                f.prev_ts = f.ts;
                f.prev_id = f.id;
                f.prev_img = f.img.take();
            }
            f.id += 1;
            f.ts = now();
            f.data = Some(data.clone());
            f.meta = meta;
            f.img = None;
            let entry = (f.id, f.ts, data.clone());
            if f.ring.len() >= FRAME_RING_MAX {
                f.ring.pop_front();
            }
            f.ring.push_back(entry);
        }
        self.pulse.notify_waiters();
        data
    }

    /// pyris: the `_LATEST_FRAME.update(...)` and `_FRAME_RING.clear()` of
    /// `_teardown_screencast`: everything but the id (ids stay monotonic for
    /// the process's life, across /stop and /start).
    pub fn reset(&self) {
        let mut f = self.inner.lock().unwrap();
        f.ts = 0.0;
        f.data = None;
        f.meta = json!({});
        f.img = None;
        f.prev_data = None;
        f.prev_ts = 0.0;
        f.prev_id = 0;
        f.prev_img = None;
        f.ring.clear();
    }

    /// `_LATEST_FRAME['id']`.
    pub fn id(&self) -> u64 {
        self.inner.lock().unwrap().id
    }

    /// `_LATEST_FRAME['ts']` (0.0 when none).
    pub fn ts(&self) -> f64 {
        self.inner.lock().unwrap().ts
    }

    /// `_LATEST_FRAME['data'] is not None`.
    pub fn has_data(&self) -> bool {
        self.inner.lock().unwrap().data.is_some()
    }

    /// `_LATEST_FRAME['meta']`.
    pub fn meta(&self) -> Value {
        self.inner.lock().unwrap().meta.clone()
    }

    /// Age of the latest frame in ms (`(time.time() - ts) * 1000`), counted
    /// from ts 0.0 when there is none (always stale).
    pub fn age_ms(&self) -> f64 {
        (now() - self.ts()) * 1000.0
    }

    /// The latest frame as the shared [`Frame`] type.
    pub fn frame(&self) -> Option<Frame> {
        let f = self.inner.lock().unwrap();
        f.data.as_ref().map(|d| Frame {
            id: f.id,
            ts: f.ts,
            data: d.clone(),
            meta: f.meta.clone(),
        })
    }

    /// pyris: `_frame_image()` (with its id/ts): None when there is no
    /// frame; the decode is cached per frame.
    pub fn latest(&self) -> Result<Option<Snap>, ActionError> {
        let cur = {
            let f = self.inner.lock().unwrap();
            Self::cur_pick(&f)
        };
        self.finish_cur(cur)
    }

    /// The latest frame and the frame to diff it against, read together
    /// (Pyris reads both with no await between; frames keep arriving here).
    pub fn latest_with_prev(&self, window_ms: f64) -> Result<(Option<Snap>, Option<PrevFrame>), ActionError> {
        let (cur, prev) = {
            let f = self.inner.lock().unwrap();
            (Self::cur_pick(&f), Self::prev_pick(&f, window_ms))
        };
        Ok((self.finish_cur(cur)?, self.finish_prev(prev)?))
    }

    fn cur_pick(f: &Inner) -> Option<CurPick> {
        let data = f.data.clone()?;
        Some((f.id, f.ts, data, f.meta.clone(), f.img.clone()))
    }

    fn finish_cur(&self, cur: Option<CurPick>) -> Result<Option<Snap>, ActionError> {
        let Some((id, ts, data, meta, img)) = cur else {
            return Ok(None);
        };
        let img = match img {
            Some(img) => img,
            None => {
                let decoded = Arc::new(decode_frame(&data)?);
                let mut f = self.inner.lock().unwrap();
                if f.id == id && f.img.is_none() {
                    f.img = Some(decoded.clone());
                }
                decoded
            }
        };
        Ok(Some(Snap { id, ts, data, meta, img }))
    }

    /// pyris: `_frame_stamp(img)`: `{frame, ts, age_ms}` plus `{w, h, scale}`
    /// for a decoded frame. `age_ms` is null when there is no frame.
    pub fn stamp(&self, snap: Option<&Snap>) -> Map<String, Value> {
        let mut out = Map::new();
        match snap {
            Some(s) => {
                out.insert("frame".into(), json!(s.id));
                out.insert("ts".into(), json!(s.ts));
                out.insert("age_ms".into(), json!(pyfmt::py_round((now() - s.ts) * 1000.0, 1)));
                out.insert("w".into(), json!(s.img.width()));
                out.insert("h".into(), json!(s.img.height()));
                out.insert("scale".into(), json!(s.scale()));
            }
            None => {
                let f = self.inner.lock().unwrap();
                out.insert("frame".into(), json!(f.id));
                out.insert("ts".into(), json!(f.ts));
                let age = f
                    .data
                    .is_some()
                    .then(|| pyfmt::py_round((now() - f.ts) * 1000.0, 1));
                out.insert("age_ms".into(), json!(age));
            }
        }
        out
    }

    /// pyris: `_prev_frame_image(window_ms)`: the frame to diff against —
    /// the previous one, or with `window_ms` the oldest frame pushed within
    /// that window of the latest. `(image, id, ts)`.
    pub fn prev_image(&self, window_ms: f64) -> Result<Option<PrevFrame>, ActionError> {
        let prev = {
            let f = self.inner.lock().unwrap();
            Self::prev_pick(&f, window_ms)
        };
        self.finish_prev(prev)
    }

    fn prev_pick(f: &Inner, window_ms: f64) -> PrevPick {
        if window_ms != 0.0 && !f.ring.is_empty() {
            let cutoff = f.ts - window_ms / 1000.0;
            for (fid, ts, data) in f.ring.iter() {
                if *ts >= cutoff && *fid < f.id {
                    if *fid != f.prev_id {
                        return PrevPick::Ring(data.clone(), *fid, *ts);
                    }
                    break;
                }
            }
        }
        match f.prev_data.clone() {
            Some(d) => PrevPick::Prev(d, f.prev_id, f.prev_ts, f.prev_img.clone()),
            None => PrevPick::None,
        }
    }

    fn finish_prev(&self, pick: PrevPick) -> Result<Option<PrevFrame>, ActionError> {
        match pick {
            PrevPick::None => Ok(None),
            PrevPick::Ring(data, fid, ts) => Ok(Some((Arc::new(decode_frame(&data)?), fid, ts))),
            PrevPick::Prev(_, pid, pts, Some(img)) => Ok(Some((img, pid, pts))),
            PrevPick::Prev(data, pid, pts, None) => {
                let img = Arc::new(decode_frame(&data)?);
                let mut f = self.inner.lock().unwrap();
                if f.prev_id == pid && f.prev_img.is_none() {
                    f.prev_img = Some(img.clone());
                }
                Ok(Some((img, pid, pts)))
            }
        }
    }

    /// The raw frame [`FrameStore::prev_image`] would decode (for
    /// `FrameSource::prev`), with the latest metadata.
    pub fn prev_frame(&self, window_ms: f64) -> Option<Frame> {
        let f = self.inner.lock().unwrap();
        if window_ms != 0.0 && !f.ring.is_empty() {
            let cutoff = f.ts - window_ms / 1000.0;
            for (fid, ts, data) in f.ring.iter() {
                if *ts >= cutoff && *fid < f.id {
                    if *fid != f.prev_id {
                        return Some(Frame {
                            id: *fid,
                            ts: *ts,
                            data: data.clone(),
                            meta: f.meta.clone(),
                        });
                    }
                    break;
                }
            }
        }
        f.prev_data.as_ref().map(|d| Frame {
            id: f.prev_id,
            ts: f.prev_ts,
            data: d.clone(),
            meta: f.meta.clone(),
        })
    }

    /// pyris: `_frame_interval_s()`: the median gap of the last 10 pushed
    /// frames, or None with fewer than 4 frames or a frame older than 0.3 s.
    pub fn interval_s(&self) -> Option<f64> {
        let f = self.inner.lock().unwrap();
        if f.ring.len() < 4 || (now() - f.ts) > 0.3 {
            return None;
        }
        let start = f.ring.len().saturating_sub(10);
        let recent: Vec<f64> = f.ring.iter().skip(start).map(|e| e.1).collect();
        let mut gaps: Vec<f64> = recent.windows(2).map(|w| w[1] - w[0]).collect();
        gaps.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        gaps.get(gaps.len() / 2).copied()
    }

    /// Wait until a frame newer than `seen_id` has been pushed (the pulse
    /// rule, see the module docs). True if one was, false on timeout.
    pub async fn wait_frame_after(&self, seen_id: u64, timeout: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let notified = self.pulse.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.id() > seen_id {
                return true;
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return self.id() > seen_id;
            }
        }
    }

    /// `wait_for(_FRAME_EVENT.wait(), timeout)` with Python's `timeout`
    /// given in seconds (`<= 0` times out at once).
    pub async fn wait_next(&self, seen_id: u64, timeout_s: f64) -> bool {
        if timeout_s.is_nan() || timeout_s <= 0.0 {
            return false;
        }
        let d = Duration::try_from_secs_f64(timeout_s).unwrap_or(Duration::MAX / 4);
        self.wait_frame_after(seen_id, d).await
    }
}

// ---------------------------------------------------------------------------
// Pixel helpers

/// A box in frame pixels, `(x0, y0, x1, y1)` with `x1 > x0`, `y1 > y0`.
pub type FrameBox = (u32, u32, u32, u32);

/// pyris: `_region_box(p, img)`: a viewport-px rect from `x, y, w, h`
/// (defaults: the whole frame) mapped to frame pixels and clamped to a
/// non-empty box inside the frame.
pub fn region_box(p: &Map<String, Value>, img: &RgbImage, s: f64) -> Result<FrameBox, ActionError> {
    let (iw, ih) = (img.width() as i64, img.height() as i64);
    let zero = json!(0);
    let x = int_of_float(float_of(get_or(p, "x", &zero))? * s)?;
    let y = int_of_float(float_of(get_or(p, "y", &zero))? * s)?;
    let dw = json!(img.width() as f64 / s);
    let dh = json!(img.height() as f64 / s);
    let w = int_of_float(float_of(get_or(p, "w", &dw))? * s)?;
    let h = int_of_float(float_of(get_or(p, "h", &dh))? * s)?;
    let x0 = x.min(iw - 1).max(0);
    let y0 = y.min(ih - 1).max(0);
    let x1 = (x0 + 1).max(x.saturating_add(w).min(iw));
    let y1 = (y0 + 1).max(y.saturating_add(h).min(ih));
    Ok((x0 as u32, y0 as u32, x1 as u32, y1 as u32))
}

/// `img.crop(box).tobytes()`: row-major RGB bytes.
pub fn crop_bytes(img: &RgbImage, b: FrameBox) -> Vec<u8> {
    let (x0, y0, x1, y1) = b;
    let mut out = Vec::with_capacity(((x1 - x0) * (y1 - y0) * 3) as usize);
    let raw = img.as_raw();
    let stride = img.width() as usize * 3;
    for y in y0..y1 {
        let row = y as usize * stride;
        out.extend_from_slice(&raw[row + x0 as usize * 3..row + x1 as usize * 3]);
    }
    out
}

/// pyris: `_region_hash(img, box)`: `blake2b(crop.tobytes(), digest_size=8)`
/// as 16 lowercase hex chars (BLAKE2b with an 8-byte output parameter, not
/// a truncated BLAKE2b-512).
pub fn region_hash(img: &RgbImage, b: FrameBox) -> String {
    blake2b64_hex(&crop_bytes(img, b))
}

/// `hashlib.blake2b(data, digest_size=8).hexdigest()`.
pub fn blake2b64_hex(data: &[u8]) -> String {
    use blake2::digest::consts::U8;
    use blake2::{Blake2b, Digest};
    let mut h = Blake2b::<U8>::new();
    h.update(data);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// Pillow's fixed-point resample coefficient for an `n`-tap box average
/// (`PRECISION_BITS = 22`).
fn box_coeff(n: u32) -> i64 {
    (0.5 + (1.0 / n as f64) * (1u64 << 22) as f64) as i64
}

/// `crop.resize((1, 1), Image.BOX).getpixel((0, 0))`: Pillow averages each
/// row (rounded to 8 bits), then the rows, in 22-bit fixed point.
pub fn mean_box(img: &RgbImage, b: FrameBox) -> [u8; 3] {
    let (x0, y0, x1, y1) = b;
    let (w, h) = (x1 - x0, y1 - y0);
    let half = 1i64 << 21;
    let clip = |v: i64| (v >> 22).clamp(0, 255) as u8;
    let mut rows: Vec<[u8; 3]> = Vec::with_capacity(h as usize);
    let kx = box_coeff(w);
    for y in y0..y1 {
        if w == 1 {
            rows.push(img.get_pixel(x0, y).0);
            continue;
        }
        let mut ss = [half; 3];
        for x in x0..x1 {
            let p = img.get_pixel(x, y).0;
            for c in 0..3 {
                ss[c] += p[c] as i64 * kx;
            }
        }
        rows.push([clip(ss[0]), clip(ss[1]), clip(ss[2])]);
    }
    if h == 1 {
        return rows[0];
    }
    let ky = box_coeff(h);
    let mut ss = [half; 3];
    for r in &rows {
        for c in 0..3 {
            ss[c] += r[c] as i64 * ky;
        }
    }
    [clip(ss[0]), clip(ss[1]), clip(ss[2])]
}

/// `crop.reduce(n)` as signed 16-bit cells (numpy `int16`): box averages of
/// n x n blocks, the last partial row/column averaging the pixels it has,
/// with Pillow's `((sum + count/2) * ((1 << 24) / count)) >> 24` rounding.
/// Returns `(cells_w, cells_h, cells)` row-major.
pub fn reduce_cells(img: &RgbImage, b: FrameBox, n: u32) -> (usize, usize, Vec<[i16; 3]>) {
    let (x0, y0, x1, y1) = b;
    let (w, h) = (x1 - x0, y1 - y0);
    let cw = w.div_ceil(n);
    let ch = h.div_ceil(n);
    let mut out = Vec::with_capacity((cw * ch) as usize);
    for cy in 0..ch {
        let ys = y0 + cy * n..(y0 + (cy + 1) * n).min(y1);
        for cx in 0..cw {
            let xs = x0 + cx * n..(x0 + (cx + 1) * n).min(x1);
            let count = (xs.len() * ys.len()) as u64;
            let mult = (1u64 << 24) / count;
            let amend = count / 2;
            let mut sum = [0u64; 3];
            for y in ys.clone() {
                for x in xs.clone() {
                    let p = img.get_pixel(x, y).0;
                    for c in 0..3 {
                        sum[c] += p[c] as u64;
                    }
                }
            }
            let v = |c: usize| (((sum[c] + amend) * mult) >> 24) as i16;
            out.push([v(0), v(1), v(2)]);
        }
    }
    (cw as usize, ch as usize, out)
}

/// The cropped region as PNG bytes (`crop.save(buf, format='PNG')`).
pub fn crop_png(img: &RgbImage, b: FrameBox) -> Result<Vec<u8>, ActionError> {
    let (x0, y0, x1, y1) = b;
    let crop = RgbImage::from_raw(x1 - x0, y1 - y0, crop_bytes(img, b))
        .ok_or_else(|| ActionError::value("bad crop box"))?;
    let mut buf = std::io::Cursor::new(Vec::new());
    crop.write_to(&mut buf, image::ImageFormat::Png)
        .map_err(|e| ActionError::new("OSError", e.to_string()))?;
    Ok(buf.into_inner())
}

/// `list(rgb)` as JSON ints.
pub fn rgb_json(p: [u8; 3]) -> Value {
    json!([p[0], p[1], p[2]])
}

/// Re-export for the ops: Python `round(x, 1)`.
pub fn round1(x: f64) -> f64 {
    pyfmt::py_round(x, 1)
}

#[allow(unused_imports)]
pub(crate) use pyval::type_name;

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    /// Pixels from a fixed formula, so the Pillow goldens below are
    /// reproducible: the same formula in Python, `Image.new('RGB', (w, h))`
    /// + `putdata`, then `resize((1,1), BOX)`, `reduce(4)`, `tobytes()`.
    fn pattern(w: u32, h: u32) -> RgbImage {
        RgbImage::from_fn(w, h, |x, y| {
            Rgb([
                ((x * 37 + y * 11) % 256) as u8,
                ((x * 5 + y * 53 + 17) % 256) as u8,
                ((x * y * 7 + 3) % 256) as u8,
            ])
        })
    }

    fn jpeg_b64(img: &RgbImage) -> String {
        let mut buf = std::io::Cursor::new(Vec::new());
        img.write_to(&mut buf, image::ImageFormat::Jpeg).unwrap();
        base64::engine::general_purpose::STANDARD.encode(buf.into_inner())
    }

    #[test]
    fn blake2b_64_matches_hashlib() {
        // hashlib.blake2b(b, digest_size=8).hexdigest()
        assert_eq!(blake2b64_hex(b"abc"), "d8bb14d833d59559");
        assert_eq!(blake2b64_hex(&[255, 0, 0].repeat(4)), "91efc56aa911af13");
        assert_eq!(blake2b64_hex(b""), "e4a6a0577479b2b4");
    }

    #[test]
    fn pillow_box_mean_and_reduce_goldens() {
        // Generated with Pillow 10.3:
        //   im = <pattern 10x7>; im.resize((1,1), Image.BOX).getpixel((0,0))
        //   im.reduce(4) pixels, row-major; blake2b(im.tobytes(), 8)
        let img = pattern(10, 7);
        let full = (0, 0, 10, 7);
        assert_eq!(mean_box(&img, full), PIL_MEAN_10X7);
        let (cw, ch, cells) = reduce_cells(&img, full, 4);
        assert_eq!((cw, ch), (3, 2));
        let got: Vec<[u8; 3]> = cells.iter().map(|c| [c[0] as u8, c[1] as u8, c[2] as u8]).collect();
        assert_eq!(got, PIL_REDUCE_10X7);
        assert_eq!(region_hash(&img, full), PIL_HASH_10X7);
        // A one-pixel-wide and a one-row crop skip a pass in Pillow.
        assert_eq!(mean_box(&img, (3, 0, 4, 7)), PIL_MEAN_COL3);
        assert_eq!(mean_box(&img, (0, 2, 10, 3)), PIL_MEAN_ROW2);
    }

    // Goldens (see the test above).
    const PIL_MEAN_10X7: [u8; 3] = [112, 110, 79];
    const PIL_REDUCE_10X7: [[u8; 3]; 6] = [
        [72, 104, 19],
        [156, 124, 61],
        [75, 139, 92],
        [110, 119, 55],
        [130, 96, 174],
        [113, 68, 130],
    ];
    const PIL_HASH_10X7: &str = "d19c4171684ac95d";
    const PIL_MEAN_COL3: [u8; 3] = [144, 118, 66];
    const PIL_MEAN_ROW2: [u8; 3] = [112, 145, 66];

    #[test]
    fn region_box_maps_and_clamps() {
        let img = pattern(100, 50);
        let p = |v: Value| v.as_object().unwrap().clone();
        assert_eq!(region_box(&p(json!({})), &img, 1.0).unwrap(), (0, 0, 100, 50));
        assert_eq!(region_box(&p(json!({"x": 10, "y": 5, "w": 20, "h": 10})), &img, 1.0).unwrap(), (10, 5, 30, 15));
        // Scale 2 (frame px per CSS px), strings accepted, clamped, never empty.
        assert_eq!(region_box(&p(json!({"x": "5", "y": 2.9, "w": 10, "h": 4})), &img, 2.0).unwrap(), (10, 5, 30, 13));
        assert_eq!(region_box(&p(json!({"x": 500, "y": -9, "w": 0, "h": 0})), &img, 1.0).unwrap(), (99, 0, 100, 1));
        assert_eq!(
            region_box(&p(json!({"x": null})), &img, 1.0).unwrap_err().to_string(),
            "TypeError: float() argument must be a string or a real number, not 'NoneType'"
        );
    }

    #[tokio::test]
    async fn push_prev_ring_reset_and_pulse() {
        let st = Arc::new(FrameStore::default());
        assert!(st.latest().unwrap().is_none());
        let stamp = st.stamp(None);
        assert_eq!(Value::Object(stamp), json!({"frame": 0, "ts": 0.0, "age_ms": null}));
        let a = jpeg_b64(&RgbImage::from_pixel(8, 4, Rgb([255, 0, 0])));
        let b = jpeg_b64(&RgbImage::from_pixel(8, 4, Rgb([0, 0, 255])));
        st.push(a.clone(), json!({"deviceWidth": 4}));
        let s1 = st.latest().unwrap().unwrap();
        assert_eq!((s1.id, s1.scale()), (1, 2.0));
        assert!(st.prev_image(0.0).unwrap().is_none());
        // A waiter that started before a push wakes; one starting after the
        // newest frame does not see it.
        let w = {
            let st = st.clone();
            tokio::spawn(async move { st.wait_frame_after(1, Duration::from_secs(5)).await })
        };
        tokio::time::sleep(Duration::from_millis(20)).await;
        st.push(b.clone(), json!({}));
        assert!(w.await.unwrap());
        assert!(!st.wait_frame_after(2, Duration::from_millis(30)).await);
        let (prev, pid, _) = st.prev_image(0.0).unwrap().unwrap();
        assert_eq!(pid, 1);
        assert!(prev.get_pixel(0, 0).0[0] > 200);
        let stamp = st.stamp(Some(&st.latest().unwrap().unwrap()));
        assert_eq!(stamp["frame"], json!(2));
        assert_eq!(stamp["scale"], json!(1.0));
        assert_eq!(stamp["w"], json!(8));
        st.reset();
        assert!(st.latest().unwrap().is_none());
        assert_eq!(st.id(), 2, "ids survive a teardown");
        st.push(a, json!({}));
        assert_eq!(st.id(), 3);
        assert!(st.prev_image(0.0).unwrap().is_none(), "prev reset by teardown");
    }

    #[test]
    fn interval_needs_four_recent_frames() {
        let st = FrameStore::default();
        for _ in 0..3 {
            st.push("x".into(), json!({}));
        }
        assert!(st.interval_s().is_none());
        st.push("x".into(), json!({}));
        assert!(st.interval_s().is_some());
        for _ in 0..200 {
            st.push("x".into(), json!({}));
        }
        assert_eq!(st.inner.lock().unwrap().ring.len(), FRAME_RING_MAX);
    }

    #[test]
    fn window_picks_oldest_in_window_unless_it_is_prev() {
        let st = FrameStore::default();
        for _ in 0..5 {
            st.push(jpeg_b64(&pattern(4, 4)), json!({}));
        }
        // Everything is within 10 s: the oldest (id 1) is picked.
        assert_eq!(st.prev_frame(10_000.0).unwrap().id, 1);
        // A tiny window holds only the latest; fall back to prev (id 4).
        {
            let mut f = st.inner.lock().unwrap();
            let n = f.ring.len();
            for (i, e) in f.ring.iter_mut().enumerate() {
                e.1 -= (n - i) as f64; // spread the frames 1 s apart
            }
            f.ts = f.ring.back().unwrap().1;
        }
        assert_eq!(st.prev_frame(0.5).unwrap().id, 4);
        assert_eq!(st.prev_frame(1500.0).unwrap().id, 4, "oldest in window is prev");
        assert_eq!(st.prev_frame(2500.0).unwrap().id, 3);
        assert_eq!(st.prev_image(2500.0).unwrap().unwrap().1, 3);
    }
}
