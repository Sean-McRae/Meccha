//! The frame-comparing `/stream` ops (Pyris Part C §2.11-§2.13):
//! `motion` (`_stream_motion`, `MOTION_CELL` 4), `wait_change`
//! (`_stream_wait_change`) and `wait_stable` (`_stream_wait_stable`).

use super::frames::{reduce_cells, region_box, region_hash, round1, FrameStore, Snap};
use super::pyval::{float_of, get_or, int_of};
use crate::browser::pyfmt;
use crate::browser::traits::ActionError;
use futures_util::future::BoxFuture;
use serde_json::{json, Map, Value};
use std::time::Instant;

/// Re-arms a quiet cast while a wait is in progress: `(slice_s, rearm)`.
/// The wait checks for a frame at least every `slice_s` seconds and, when
/// none came, runs `rearm` (the pre-op freshness rule) before waiting on.
///
/// Deliberate fix (not in Pyris): Pyris only re-arms before an op, so a
/// `wait_change` on a cast Chrome stopped pushing sleeps through the very
/// change it waits for (seen live here under load: the reaction pad turned
/// green and no frame came for 3 s). On a static page the re-arm just
/// re-pushes the same picture, which neither wait counts as a change.
pub type Rearm<'a> = (f64, &'a (dyn Fn() -> BoxFuture<'a, ()> + Send + Sync));

/// Wait for a frame after `seen`, in slices of a [`Rearm`]'s period with a
/// re-arm between slices. True when a newer frame is there.
async fn next_frame(store: &FrameStore, seen: u64, remaining: f64, rearm: Option<Rearm<'_>>) -> bool {
    let Some((slice, rearm)) = rearm.filter(|(s, _)| *s > 0.0 && *s < remaining) else {
        return store.wait_next(seen, remaining).await;
    };
    if store.wait_next(seen, slice).await {
        return true;
    }
    rearm().await;
    store.id() != seen
}

/// `MOTION_CELL`: px per analysis cell (a 1280x800 frame is diffed at
/// 320x200).
pub const MOTION_CELL: u32 = 4;
/// More than this fraction of cells changed reads as a pan / full repaint.
pub const SCROLLING_FRACTION: f64 = 0.35;
/// Above this many changed cells, no component labelling (one bbox).
pub const MAX_COMPONENT_CELLS: usize = 20_000;
/// At most this many regions are reported.
pub const MAX_REGIONS: usize = 50;

/// One changed region in cell units.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Region {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
    pub area: usize,
}

/// pyris: `_connected_components(mask, min_area)`: 4-connected components
/// of the true cells of a row-major `w x h` mask, keeping those with at
/// least `min_area` cells, largest first (ties in scan order).
pub fn connected_components(mask: &[bool], w: usize, h: usize, min_area: usize) -> Vec<Region> {
    let mut remaining: Vec<bool> = mask.to_vec();
    let mut regions = Vec::new();
    let mut stack = Vec::new();
    for seed in 0..w * h {
        if !remaining[seed] {
            continue;
        }
        remaining[seed] = false;
        stack.clear();
        stack.push(seed);
        let (mut minx, mut miny, mut maxx, mut maxy, mut n) = (usize::MAX, usize::MAX, 0, 0, 0);
        while let Some(i) = stack.pop() {
            let (cx, cy) = (i % w, i / w);
            n += 1;
            minx = minx.min(cx);
            miny = miny.min(cy);
            maxx = maxx.max(cx);
            maxy = maxy.max(cy);
            let mut visit = |j: usize| {
                if remaining[j] {
                    remaining[j] = false;
                    stack.push(j);
                }
            };
            if cy + 1 < h {
                visit(i + w);
            }
            if cy > 0 {
                visit(i - w);
            }
            if cx + 1 < w {
                visit(i + 1);
            }
            if cx > 0 {
                visit(i - 1);
            }
        }
        if n >= min_area {
            regions.push(Region {
                x: minx,
                y: miny,
                w: maxx - minx + 1,
                h: maxy - miny + 1,
                area: n,
            });
        }
    }
    // Largest first; a stable sort keeps equal areas in row-major
    // discovery order (Pyris iterates a set there: an arbitrary order).
    regions.sort_by_key(|r| std::cmp::Reverse(r.area));
    regions
}

/// pyris: `_stream_motion(p)` (op `motion`): what moved between the
/// previous pushed frame (or the oldest within `window_ms`) and the latest,
/// as viewport-px boxes largest-first.
pub fn stream_motion(store: &FrameStore, p: &Map<String, Value>) -> Result<Map<String, Value>, ActionError> {
    let window = p.get("window_ms").filter(|v| pyfmt::truthy(v)).cloned().unwrap_or(json!(0));
    let (img, prev_info) = store.latest_with_prev(float_of(&window)?)?;
    let (Some(img), Some((prev, prev_id, prev_ts))) = (img, prev_info) else {
        return Ok(err("need two frames; the page has not repainted twice yet"));
    };
    if prev.dimensions() != img.img.dimensions() {
        return Ok(err("frame size changed between the two frames"));
    }
    let s = img.scale();
    let bx = region_box(p, &img.img, s)?;
    let (cw, ch, a) = reduce_cells(&img.img, bx, MOTION_CELL);
    let (_, _, b) = reduce_cells(&prev, bx, MOTION_CELL);
    let threshold = int_of(get_or(p, "threshold", &json!(24)))?.clamp(1, 255) as i16;
    let min_area = int_of(get_or(p, "min_area", &json!(2)))?.max(1) as usize;
    let mask: Vec<bool> = a
        .iter()
        .zip(b.iter())
        .map(|(pa, pb)| (0..3).map(|c| (pa[c] - pb[c]).abs()).max().unwrap_or(0) >= threshold)
        .collect();
    let changed = mask.iter().filter(|m| **m).count();
    let total = mask.len().max(1);
    let frac = changed as f64 / total as f64;
    let scrolling = frac > SCROLLING_FRACTION;
    let mut regions = Vec::new();
    if changed > 0 && !scrolling && changed <= MAX_COMPONENT_CELLS {
        regions = connected_components(&mask, cw, ch, min_area);
    } else if changed > 0 {
        let (mut minx, mut miny, mut maxx, mut maxy) = (usize::MAX, usize::MAX, 0, 0);
        for (i, m) in mask.iter().enumerate() {
            if *m {
                let (x, y) = (i % cw, i / cw);
                minx = minx.min(x);
                miny = miny.min(y);
                maxx = maxx.max(x);
                maxy = maxy.max(y);
            }
        }
        regions.push(Region {
            x: minx,
            y: miny,
            w: maxx - minx + 1,
            h: maxy - miny + 1,
            area: changed,
        });
    }
    regions.sort_by_key(|r| std::cmp::Reverse(r.area));
    let c = MOTION_CELL as f64 / s;
    let out_regions: Vec<Value> = regions
        .iter()
        .take(MAX_REGIONS)
        .map(|r| {
            json!({
                "x": pyfmt::py_round_int(bx.0 as f64 / s + r.x as f64 * c),
                "y": pyfmt::py_round_int(bx.1 as f64 / s + r.y as f64 * c),
                "w": pyfmt::py_round_int(r.w as f64 * c),
                "h": pyfmt::py_round_int(r.h as f64 * c),
                "area": r.area * (MOTION_CELL * MOTION_CELL) as usize,
            })
        })
        .collect();
    let mut out = Map::new();
    out.insert("ok".into(), json!(true));
    out.insert("regions".into(), Value::Array(out_regions));
    out.insert("changed_fraction".into(), json!(pyfmt::py_round(frac, 4)));
    out.insert("scrolling".into(), json!(scrolling));
    out.insert("prev_frame".into(), json!(prev_id));
    out.insert("dt_ms".into(), json!(round1((img.ts - prev_ts) * 1000.0)));
    out.extend(store.stamp(Some(&img)));
    Ok(out)
}

fn err(msg: &str) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("ok".into(), json!(false));
    m.insert("error".into(), json!(msg));
    m
}

/// `_frame_image()` after a wake: a torn-down store fails where Pyris's
/// `_region_box(p, None)` would.
fn next_snap(store: &FrameStore) -> Result<Snap, ActionError> {
    store
        .latest()?
        .ok_or_else(|| ActionError::new("AttributeError", "'NoneType' object has no attribute 'width'"))
}

fn hash_of(snap: &Snap, p: &Map<String, Value>) -> Result<String, ActionError> {
    Ok(region_hash(&snap.img, region_box(p, &snap.img, snap.scale())?))
}

fn elapsed_ms(t0: Instant) -> f64 {
    round1(t0.elapsed().as_secs_f64() * 1000.0)
}

/// pyris: `_stream_wait_change(p)` (op `wait_change`): block until the
/// region's hash differs from `hash` (default: the current region) or
/// `timeout` (s, default 5.0). With a `hash` given, only frames pushed after
/// the call starts are compared (the current one never is).
pub async fn stream_wait_change(store: &FrameStore, p: &Map<String, Value>) -> Result<Map<String, Value>, ActionError> {
    stream_wait_change_with(store, p, None).await
}

/// [`stream_wait_change`] that re-arms a quiet cast while it waits.
pub async fn stream_wait_change_with(
    store: &FrameStore,
    p: &Map<String, Value>,
    rearm: Option<Rearm<'_>>,
) -> Result<Map<String, Value>, ActionError> {
    let Some(mut img) = store.latest()? else {
        return Ok(err("no frame yet"));
    };
    let bx = region_box(p, &img.img, img.scale())?;
    let base = match p.get("hash") {
        Some(h) if pyfmt::truthy(h) => h.clone(),
        _ => json!(region_hash(&img.img, bx)),
    };
    let timeout = float_of(get_or(p, "timeout", &json!(5.0)))?;
    let t0 = Instant::now();
    loop {
        let remaining = timeout - t0.elapsed().as_secs_f64();
        if remaining <= 0.0 {
            break;
        }
        if !next_frame(store, img.id, remaining, rearm).await {
            if rearm.is_some_and(|(slice, _)| slice > 0.0 && slice < remaining) {
                continue;
            }
            break;
        }
        img = next_snap(store)?;
        let h = hash_of(&img, p)?;
        if json!(h) != base {
            let mut out = Map::new();
            out.insert("ok".into(), json!(true));
            out.insert("changed".into(), json!(true));
            out.insert("hash".into(), json!(h));
            out.insert("elapsed_ms".into(), json!(elapsed_ms(t0)));
            out.extend(store.stamp(Some(&img)));
            return Ok(out);
        }
    }
    let mut out = Map::new();
    out.insert("ok".into(), json!(true));
    out.insert("changed".into(), json!(false));
    out.insert("hash".into(), base);
    out.insert("elapsed_ms".into(), json!(elapsed_ms(t0)));
    out.extend(store.stamp(Some(&img)));
    Ok(out)
}

/// pyris: `_stream_wait_stable(p)` (op `wait_stable`): resolve once the
/// region has not changed for `quiet_ms` (default 80), or at `timeout`
/// (default 5.0 s). `frames` counts every frame observed. The stable check
/// comes first, so both at once is `stable: true`.
pub async fn stream_wait_stable(store: &FrameStore, p: &Map<String, Value>) -> Result<Map<String, Value>, ActionError> {
    stream_wait_stable_with(store, p, None).await
}

/// [`stream_wait_stable`] that re-arms a quiet cast while it waits.
pub async fn stream_wait_stable_with(
    store: &FrameStore,
    p: &Map<String, Value>,
    rearm: Option<Rearm<'_>>,
) -> Result<Map<String, Value>, ActionError> {
    let Some(mut img) = store.latest()? else {
        return Ok(err("no frame yet"));
    };
    let quiet = float_of(get_or(p, "quiet_ms", &json!(80)))? / 1000.0;
    let timeout = float_of(get_or(p, "timeout", &json!(5.0)))?;
    let t0 = Instant::now();
    let mut last_hash = hash_of(&img, p)?;
    let mut last_change = t0;
    let mut frames_seen: u64 = 0;
    let done = |stable: bool, hash: &str, frames: u64, now: Instant, img: &Snap| {
        let mut out = Map::new();
        out.insert("ok".into(), json!(true));
        out.insert("stable".into(), json!(stable));
        out.insert("hash".into(), json!(hash));
        out.insert("frames".into(), json!(frames));
        out.insert(
            "elapsed_ms".into(),
            json!(round1(now.duration_since(t0).as_secs_f64() * 1000.0)),
        );
        out.extend(store.stamp(Some(img)));
        out
    };
    loop {
        let now = Instant::now();
        let since_change = now.duration_since(last_change).as_secs_f64();
        if since_change >= quiet {
            return Ok(done(true, &last_hash, frames_seen, now, &img));
        }
        let remaining = (quiet - since_change).min(timeout - now.duration_since(t0).as_secs_f64());
        if remaining <= 0.0 {
            return Ok(done(false, &last_hash, frames_seen, now, &img));
        }
        if !next_frame(store, img.id, remaining, rearm).await {
            continue;
        }
        frames_seen += 1;
        img = next_snap(store)?;
        let h = hash_of(&img, p)?;
        if h != last_hash {
            last_hash = h;
            last_change = Instant::now();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;
    use image::{Rgb, RgbImage};
    use std::sync::Arc;
    use std::time::Duration;

    fn jpeg(img: &RgbImage) -> String {
        let mut buf = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(img.clone())
            .write_to(&mut buf, image::ImageFormat::Jpeg)
            .unwrap();
        base64::engine::general_purpose::STANDARD.encode(buf.into_inner())
    }

    fn scene(sprite_x: u32) -> String {
        let mut img = RgbImage::from_pixel(320, 200, Rgb([255, 255, 255]));
        for y in 100..120 {
            for x in sprite_x..sprite_x + 20 {
                img.put_pixel(x, y, Rgb([0, 0, 0]));
            }
        }
        jpeg(&img)
    }

    fn obj(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn components_are_four_connected_and_sorted() {
        // 1 1 0 1
        // 0 1 0 1
        // 0 0 0 1
        // 1 0 0 0   (diagonal does not connect)
        let m = [
            true, true, false, true, false, true, false, true, false, false, false, true, true, false, false, false,
        ];
        let r = connected_components(&m, 4, 4, 1);
        assert_eq!(r.len(), 3);
        // Equal areas keep row-major discovery order (Pyris: set order).
        assert_eq!(r[0], Region { x: 0, y: 0, w: 2, h: 2, area: 3 });
        assert_eq!(r[1], Region { x: 3, y: 0, w: 1, h: 3, area: 3 });
        assert_eq!(r[2], Region { x: 0, y: 3, w: 1, h: 1, area: 1 });
        assert_eq!(connected_components(&m, 4, 4, 2).len(), 2, "min_area filters");
    }

    #[test]
    fn motion_needs_two_frames_and_finds_the_sprite() {
        let st = FrameStore::default();
        let r = stream_motion(&st, &obj(json!({}))).unwrap();
        assert_eq!(Value::Object(r), json!({"ok": false, "error": "need two frames; the page has not repainted twice yet"}));
        st.push(scene(100), json!({}));
        st.push(scene(100), json!({}));
        let still = stream_motion(&st, &obj(json!({}))).unwrap();
        assert_eq!(still["regions"], json!([]), "{still:?}");
        assert_eq!(still["scrolling"], json!(false));
        st.push(scene(140), json!({}));
        let m = stream_motion(&st, &obj(json!({}))).unwrap();
        let regions = m["regions"].as_array().unwrap();
        assert_eq!(regions.len(), 2, "where it was and where it is: {m:?}");
        for r in regions {
            assert!((r["y"].as_i64().unwrap() - 100).abs() <= 4, "{r}");
            assert!(r["w"].as_i64().unwrap() <= 28, "{r}");
        }
        let keys: Vec<&String> = m.keys().collect();
        assert_eq!(
            keys,
            ["ok", "regions", "changed_fraction", "scrolling", "prev_frame", "dt_ms", "frame", "ts", "age_ms", "w", "h", "scale"]
        );
        // A window above the sprite sees nothing.
        let quiet = stream_motion(&st, &obj(json!({"x": 0, "y": 0, "w": 320, "h": 60}))).unwrap();
        assert_eq!(quiet["regions"], json!([]));
        // A full flip is "scrolling".
        st.push(jpeg(&RgbImage::from_pixel(320, 200, Rgb([0, 0, 0]))), json!({}));
        let flip = stream_motion(&st, &obj(json!({}))).unwrap();
        assert_eq!(flip["scrolling"], json!(true));
        assert!(flip["changed_fraction"].as_f64().unwrap() > 0.35);
        assert_eq!(flip["regions"].as_array().unwrap().len(), 1);
        // Python int(): "24.5" fails.
        assert_eq!(
            stream_motion(&st, &obj(json!({"threshold": "24.5"}))).unwrap_err().to_string(),
            "ValueError: invalid literal for int() with base 10: '24.5'"
        );
    }

    #[test]
    fn frame_size_change_is_reported() {
        let st = FrameStore::default();
        st.push(scene(10), json!({}));
        st.push(jpeg(&RgbImage::from_pixel(10, 10, Rgb([1, 2, 3]))), json!({}));
        assert_eq!(
            stream_motion(&st, &obj(json!({}))).unwrap()["error"],
            json!("frame size changed between the two frames")
        );
    }

    #[tokio::test]
    async fn wait_change_rearms_a_quiet_cast_between_slices() {
        let st = Arc::new(FrameStore::default());
        st.push(scene(10), json!({}));
        let base = json!(hash_of(&st.latest().unwrap().unwrap(), &obj(json!({}))).unwrap());
        // The page changed but the cast went quiet: only a re-arm shows it.
        // Re-arms 1 and 2 re-push the old picture (a static page), 3 the new one.
        let calls = std::sync::atomic::AtomicU32::new(0);
        let rearm = || -> BoxFuture<'_, ()> {
            let n = calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let st = st.clone();
            Box::pin(async move { st.push(scene(if n < 2 { 10 } else { 60 }), json!({})); })
        };
        let p = obj(json!({"hash": base, "timeout": 20}));
        let w = stream_wait_change_with(&st, &p, Some((0.05, &rearm))).await.unwrap();
        assert_eq!(w["changed"], json!(true), "{w:?}");
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 3);
        // Found by the re-arm, long before the timeout (a debug build under
        // load decodes the pictures slowly).
        assert!(w["elapsed_ms"].as_f64().unwrap() < 10_000.0, "{w:?}");
        // Without a re-arm it sleeps through to the timeout (Pyris).
        let q = stream_wait_change(&st, &obj(json!({"timeout": 0.2}))).await.unwrap();
        assert_eq!(q["changed"], json!(false));
        // wait_stable counts re-pushed identical frames and still settles.
        // The picture is made beforehand and the quiet time is 30 slices, so
        // on a busy machine too a re-arm comes before the page counts as quiet.
        let picture = scene(60);
        let same = || -> BoxFuture<'_, ()> {
            let (st, picture) = (st.clone(), picture.clone());
            Box::pin(async move { st.push(picture, json!({})); })
        };
        let s = stream_wait_stable_with(&st, &obj(json!({"quiet_ms": 1500})), Some((0.05, &same)))
            .await
            .unwrap();
        assert_eq!(s["stable"], json!(true), "{s:?}");
        assert!(s["frames"].as_u64().unwrap() >= 1, "{s:?}");
    }

    #[tokio::test]
    async fn wait_change_and_stable_follow_pushed_frames() {
        let st = Arc::new(FrameStore::default());
        assert_eq!(
            stream_wait_change(&st, &obj(json!({}))).await.unwrap()["error"],
            json!("no frame yet")
        );
        st.push(scene(10), json!({}));
        // Static: a short timeout answers changed:false honestly.
        let q = stream_wait_change(&st, &obj(json!({"timeout": 0.2}))).await.unwrap();
        assert_eq!(q["changed"], json!(false));
        assert!(q["elapsed_ms"].as_f64().unwrap() >= 190.0);
        let base = q["hash"].clone();
        // A changing frame wakes it.
        let pusher = {
            let st = st.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(50)).await;
                st.push(scene(10), json!({})); // same pixels: no change
                tokio::time::sleep(Duration::from_millis(50)).await;
                st.push(scene(60), json!({}));
            })
        };
        let w = stream_wait_change(&st, &obj(json!({"hash": base, "timeout": 5}))).await.unwrap();
        pusher.await.unwrap();
        assert_eq!(w["changed"], json!(true), "{w:?}");
        assert_ne!(w["hash"], base);
        assert_eq!(w["frame"], json!(3));
        // QUIRK: a hash that already differs is not compared with the
        // current frame; with nothing pushed it times out unchanged.
        let stale = stream_wait_change(&st, &obj(json!({"hash": "0000000000000000", "timeout": 0.1})))
            .await
            .unwrap();
        assert_eq!(stale["changed"], json!(false));
        assert_eq!(stale["hash"], json!("0000000000000000"));
        // Stable: quiet page settles after quiet_ms with frames == 0.
        let s = stream_wait_stable(&st, &obj(json!({"quiet_ms": 50}))).await.unwrap();
        assert_eq!((s["stable"].clone(), s["frames"].clone()), (json!(true), json!(0)));
        // A page changing faster than quiet_ms times out unstable. The
        // changes come far faster than that, from pictures made beforehand,
        // so a busy machine cannot stretch a gap into a quiet one.
        let pusher = {
            let st = st.clone();
            let pictures = [scene(10), scene(60)];
            tokio::spawn(async move {
                for picture in pictures.iter().cycle() {
                    tokio::time::sleep(Duration::from_millis(15)).await;
                    st.push(picture.clone(), json!({}));
                }
            })
        };
        let u = stream_wait_stable(&st, &obj(json!({"quiet_ms": 1000, "timeout": 1.2}))).await.unwrap();
        pusher.abort();
        assert_eq!(u["stable"], json!(false), "{u:?}");
        // At least the changing frame that kept it unstable.
        assert!(u["frames"].as_u64().unwrap() >= 1, "{u:?}");
    }
}
