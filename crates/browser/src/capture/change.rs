//! What changed between two pictures of the same part of a page, and waiting
//! until nothing does.
//!
//! Compared point by point: an average stays the same while something
//! travels. A point has changed when its colour is found nowhere around it in
//! the other picture, so an edge smoothed another way, or moved by less than
//! a point, is not a change, and faint noise is not one either.

use super::diff::change_mask;
use super::img::{self, Pixels};
use super::region::{capture, scroll_offset, Clip};
use super::browser_exc;
use crate::session::Page;
use crate::traits::ActionError;
use serde_json::{json, Value};
use std::time::{Duration, Instant};

/// How far a colour may be off (0-255) when a page is watched for rest.
const REST_TOLERANCE: u8 = 16;
/// Fewer changed points than this are specks.
const SPECKS: usize = 4;
/// Between two looks, in ms: never the same twice running, or what blinks in
/// step with them would seem to stand still.
const LOOK_EVERY: [u64; 3] = [80, 110, 65];
/// Rest is not told from fewer pictures that are the same.
const LOOKS: usize = 4;

/// What is different in the second of two pictures.
#[derive(Debug, Clone, PartialEq)]
pub struct Change {
    /// Of all points, in percent.
    pub percent: f64,
    /// The box round every changed point, viewport CSS px.
    pub area: Clip,
    /// The average colour of the changed points before and after.
    pub before: [f64; 3],
    pub after: [f64; 3],
}

impl Change {
    /// `{left, top, width, height}`.
    pub fn place(&self) -> Value {
        let [x, y, w, h] = self.area.map(|v| v.round() as i64);
        json!({"left": x, "top": y, "width": w, "height": h})
    }
}

/// The average colour of the points `of` picks.
pub fn mean(p: &Pixels, of: impl Fn(usize) -> bool) -> [f64; 3] {
    let (mut sum, mut n) = ([0f64; 3], 0f64);
    for (_, px) in p.data.as_chunks::<3>().0.iter().enumerate().filter(|(i, _)| of(*i)) {
        n += 1.0;
        for (s, v) in sum.iter_mut().zip(px) {
            *s += f64::from(*v);
        }
    }
    sum.map(|s| s / n.max(1.0))
}

/// Whether the point's colour in `a` is at least `tolerance` off everything
/// around it in `b`.
fn new_there(a: &Pixels, b: &Pixels, x: usize, y: usize, tolerance: u8) -> bool {
    let (w, h) = (a.width as usize, a.height as usize);
    let (mut lo, mut hi) = ([u8::MAX; 3], [0u8; 3]);
    for j in y.saturating_sub(1)..(y + 2).min(h) {
        for i in x.saturating_sub(1)..(x + 2).min(w) {
            for (c, v) in b.data[(j * w + i) * 3..][..3].iter().enumerate() {
                lo[c] = lo[c].min(*v);
                hi[c] = hi[c].max(*v);
            }
        }
    }
    let here = &a.data[(y * w + x) * 3..][..3];
    (0..3).any(|c| lo[c].saturating_sub(here[c]).max(here[c].saturating_sub(hi[c])) >= tolerance)
}

/// What changed from `a` to `b`, RGB pictures of `region`; `None`: nothing.
pub fn change(a: &Pixels, b: &Pixels, region: Clip, tolerance: u8) -> Option<Change> {
    let all = |_: usize| true;
    if (a.width, a.height) != (b.width, b.height) {
        return Some(Change { percent: 100.0, area: region, before: mean(a, all), after: mean(b, all) });
    }
    let w = a.width as usize;
    let mut mask = change_mask(a, b, tolerance.max(1));
    let (mut n, mut x0, mut y0, mut x1, mut y1) = (0, usize::MAX, usize::MAX, 0, 0);
    for (i, m) in mask.iter_mut().enumerate().filter(|(_, m)| **m) {
        let (x, y) = (i % w, i / w);
        *m = new_there(a, b, x, y, tolerance.max(1)) || new_there(b, a, x, y, tolerance.max(1));
        if *m {
            n += 1;
            (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x + 1), y1.max(y + 1));
        }
    }
    if n < SPECKS.min(mask.len()).max(1) {
        return None;
    }
    let (sx, sy) = (region[2] / f64::from(a.width), region[3] / f64::from(a.height));
    Some(Change {
        percent: (n as f64 / mask.len() as f64 * 10_000.0).round().max(1.0) / 100.0,
        area: [region[0] + x0 as f64 * sx, region[1] + y0 as f64 * sy, (x1 - x0) as f64 * sx, (y1 - y0) as f64 * sy],
        before: mean(a, |i| mask[i]),
        after: mean(b, |i| mask[i]),
    })
}

/// A part of the page, photographed again and again.
pub struct Lookout<'a> {
    page: &'a Page,
    /// Viewport CSS px.
    pub region: Clip,
    scroll: (f64, f64),
}

impl<'a> Lookout<'a> {
    /// `None`: all of the page that is in view.
    pub async fn new(page: &'a Page, region: Option<Clip>) -> Result<Lookout<'a>, ActionError> {
        let region = match region {
            Some([x, y, w, h]) => [x.max(0.0), y.max(0.0), w.max(1.0), h.max(1.0)],
            None => {
                let size = page.evaluate("[innerWidth, innerHeight]").await.map_err(browser_exc)?;
                let side = |i: usize| size[i].as_f64().unwrap_or(1.0).max(1.0);
                [0.0, 0.0, side(0), side(1)]
            }
        };
        Ok(Lookout { page, region, scroll: scroll_offset(page).await? })
    }

    pub async fn look(&self) -> Result<Pixels, ActionError> {
        let png = self.raw().await?;
        img::open(&png).map(|o| o.rgb()).map_err(|e| ActionError::new(e.type_name, e.message))
    }

    /// The same as a PNG.
    pub async fn raw(&self) -> Result<Vec<u8>, ActionError> {
        let [x, y, w, h] = self.region;
        // A clip counts from the top of the document.
        let clip = json!({"x": x + self.scroll.0, "y": y + self.scroll.1, "width": w, "height": h, "scale": 1});
        capture(self.page, json!({"format": "png", "clip": clip})).await
    }
}

/// How waiting for rest ended.
#[derive(Debug)]
pub enum Rest {
    /// At rest for `rest`, since `after` from the start.
    Still { after: Duration, rest: Duration },
    /// Not seen at rest within the limit: the last change, how long ago it
    /// was, and the pictures since then.
    Moves(Option<Change>, Duration, usize),
}

/// Until nothing in the region has changed for `rest`, at most `limit`.
/// Compared with the picture the rest began with, so that what creeps is
/// seen too.
pub async fn still(page: &Page, region: Option<Clip>, rest: Duration, limit: Duration) -> Result<Rest, ActionError> {
    let start = Instant::now();
    let rest = rest.min(limit);
    let on = Lookout::new(page, region).await?;
    let mut held = on.look().await?;
    let (mut since, mut last, mut same) = (Instant::now(), None, 0);
    for i in 0.. {
        tokio::time::sleep(Duration::from_millis(LOOK_EVERY[i % LOOK_EVERY.len()])).await;
        let now = on.look().await?;
        if let Some(c) = change(&held, &now, on.region, REST_TOLERANCE) {
            (held, since, last, same) = (now, Instant::now(), Some(c), 0);
        } else {
            same += 1;
            if same >= LOOKS && since.elapsed() >= rest {
                return Ok(Rest::Still { after: since - start, rest: since.elapsed() });
            }
        }
        if start.elapsed() >= limit {
            return Ok(Rest::Moves(last, since.elapsed(), same));
        }
    }
    unreachable!("it ends at the limit")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// White, with a dark upright bar from `at`, its left edge smoothed.
    fn bar(at: f64) -> Pixels {
        let mut p = Pixels::filled(40, 20, &[255, 255, 255]);
        for (i, px) in p.data.as_chunks_mut::<3>().0.iter_mut().enumerate() {
            let (x, y) = ((i % 40) as f64, i / 40);
            let inside = ((x + 1.0 - at).clamp(0.0, 1.0) - (x - at - 4.0).clamp(0.0, 1.0)).max(0.0);
            if (5..15).contains(&y) {
                *px = [255 - (inside * 255.0) as u8; 3];
            }
        }
        p
    }

    const HERE: Clip = [100.0, 50.0, 20.0, 10.0];

    #[test]
    fn what_travels_is_a_change_and_a_smoothed_edge_is_none() {
        let a = bar(10.0);
        assert_eq!(change(&a, &a, HERE, 30), None);
        assert_eq!(change(&a, &bar(10.4), HERE, 30), None, "less than a point");
        let c = change(&a, &bar(20.0), HERE, 30).unwrap();
        assert_eq!(mean(&a, |_| true), mean(&bar(20.0), |_| true), "the average knows nothing of it");
        // Two pictures' points to one CSS px here.
        assert_eq!((c.area[1], c.area[3]), (52.5, 5.0), "{c:?}");
        assert!(c.area[0] >= 105.0 && c.area[0] + c.area[2] <= 112.5 && c.percent > 5.0 && c.percent < 15.0, "{c:?}");
        // A line a point wide that is gone.
        let mut line = Pixels::filled(40, 20, &[255, 255, 255]);
        for y in 0..20 {
            line.data[(y * 40 + 7) * 3..][..3].fill(0);
        }
        assert!(change(&line, &Pixels::filled(40, 20, &[255, 255, 255]), HERE, 30).is_some());
    }

    #[test]
    fn faint_noise_and_specks_are_no_change() {
        let noisy = |seed: u32| {
            let mut p = Pixels::filled(40, 20, &[120, 120, 120]);
            let mut n = seed;
            for v in &mut p.data {
                n = n.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                *v += (n >> 24) as u8 % 12;
            }
            p
        };
        assert_eq!(change(&noisy(1), &noisy(2), HERE, 16), None);
        let mut speck = Pixels::filled(40, 20, &[120, 120, 120]);
        speck.data[300..306].fill(255);
        assert_eq!(change(&Pixels::filled(40, 20, &[120, 120, 120]), &speck, HERE, 16), None);
        // One point asked for is one point that counts.
        let one = |v: u8| Pixels::filled(1, 1, &[v, v, v]);
        assert_eq!(change(&one(0), &one(200), [3.0, 4.0, 1.0, 1.0], 30).unwrap().area, [3.0, 4.0, 1.0, 1.0]);
        assert_eq!(change(&one(0), &one(20), [3.0, 4.0, 1.0, 1.0], 30), None);
    }
}
