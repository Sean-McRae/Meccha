//! Paints a new shape the way a real piece is painted.
//!
//! Light and folds can be described, but the hand of a real maker cannot:
//! where the short strokes run, how an edge breaks, how tones lie next to
//! each other. So the finish is taken from a real piece, pixel by pixel:
//! each pixel of the new shape looks for the place in the real one that is
//! in the same position (how far in from its edges, how high, which way its
//! edge faces) and has the same surroundings, and the neighbours keep to
//! runs that belong together. The outline is new, the colors can be, and
//! the brushwork is that of the real thing.

use crate::{luma, Rgb};

/// A piece of a picture: which pixels belong to it, and their colors.
pub(crate) struct Piece {
    pub w: usize,
    pub h: usize,
    pub on: Vec<bool>,
    pub rgb: Vec<Rgb>,
}

/// Where a pixel is within its piece.
#[derive(Clone, Copy, Default)]
struct Place {
    x: f32,
    y: f32,
    across: f32,
    down: f32,
    deep: f32,
    face: (f32, f32),
}

fn places(p: &Piece) -> Vec<Place> {
    let (w, h) = (p.w as i64, p.h as i64);
    let on = |x: i64, y: i64| x >= 0 && y >= 0 && x < w && y < h && p.on[(y * w + x) as usize];
    let all = || (0..h).flat_map(|y| (0..w).map(move |x| (x, y)));
    let (mut x0, mut x1, mut y0, mut y1) = (w, 0, h, 0);
    let (mut rows, mut cols) = (vec![(w, 0i64); p.h], vec![(h, 0i64); p.w]);
    for (x, y) in all().filter(|(x, y)| on(*x, *y)) {
        (x0, x1, y0, y1) = (x0.min(x), x1.max(x), y0.min(y), y1.max(y));
        let (r, c) = (&mut rows[y as usize], &mut cols[x as usize]);
        (*r, *c) = ((r.0.min(x), r.1.max(x)), (c.0.min(y), c.1.max(y)));
    }
    let part = |at: i64, from: i64, to: i64| (at - from) as f32 / (to - from).max(1) as f32;
    // How far in, in steps to the nearest pixel outside.
    let mut deep: Vec<f32> = p.on.iter().map(|o| if *o { 99.0 } else { 0.0 }).collect();
    let near = |deep: &[f32], x: i64, y: i64, around: [(i64, i64, f32); 4]| around.iter().map(|(dx, dy, s)| if on(x + dx, y + dy) { deep[((y + dy) * w + x + dx) as usize] + s } else { *s }).fold(f32::MAX, f32::min);
    for (x, y) in all().filter(|(x, y)| on(*x, *y)) {
        let i = (y * w + x) as usize;
        deep[i] = deep[i].min(near(&deep, x, y, [(-1, 0, 1.0), (0, -1, 1.0), (-1, -1, 1.4), (1, -1, 1.4)]));
    }
    for (x, y) in all().collect::<Vec<_>>().into_iter().rev().filter(|(x, y)| on(*x, *y)) {
        let i = (y * w + x) as usize;
        deep[i] = deep[i].min(near(&deep, x, y, [(1, 0, 1.0), (0, 1, 1.0), (1, 1, 1.4), (-1, 1, 1.4)]));
    }
    all()
        .map(|(x, y)| {
            if !on(x, y) {
                return Place::default();
            }
            let d = |x: i64, y: i64| if on(x, y) { deep[(y * w + x) as usize] } else { 0.0 };
            let face = (d(x - 1, y) - d(x + 1, y), d(x, y - 1) - d(x, y + 1));
            let long = (face.0 * face.0 + face.1 * face.1).sqrt().max(1.0);
            let (row, col) = (rows[y as usize], cols[x as usize]);
            Place { x: part(x, x0, x1), y: part(y, y0, y1), across: part(x, row.0, row.1), down: part(y, col.0, col.1), deep: d(x, y).min(4.0) / 4.0, face: (face.0 / long, face.1 / long) }
        })
        .collect()
}

/// Pixels looked at for each new one; more changes nothing visible.
const LOOK: usize = 1_500;

/// Colors for every pixel of `shape` (a mask, `w` wide), after `real`.
pub(crate) fn like(real: &Piece, shape: &[bool], w: usize, h: usize, seed: u64) -> Vec<Rgb> {
    let mut mine = Piece { w, h, on: shape.to_vec(), rgb: vec![[0.0; 3]; w * h] };
    let (there, here) = (places(real), places(&mine));
    let sources: Vec<usize> = (0..real.on.len()).filter(|i| real.on[*i]).collect();
    let targets: Vec<usize> = (0..shape.len()).filter(|i| shape[*i]).collect();
    if sources.is_empty() {
        return mine.rgb;
    }
    let where_ = |a: &Place, b: &Place| {
        let q = |v: f32| v * v;
        q(a.x - b.x) + 1.4 * q(a.y - b.y) + 0.8 * q(a.across - b.across) + 0.6 * q(a.down - b.down) + 1.2 * q(a.deep - b.deep) + 0.25 * (q(a.face.0 - b.face.0) + q(a.face.1 - b.face.1))
    };
    let (rw, rh) = (real.w as i64, real.h as i64);
    let around: Vec<(i64, i64, f32)> = (-2i64..=2).flat_map(|y| (-2i64..=2).map(move |x| (x, y))).filter(|p| *p != (0, 0)).map(|(x, y)| (x, y, 1.0 / (x * x + y * y) as f32)).collect();
    let mut from: Vec<Option<usize>> = vec![None; w * h];
    let mut roll = seed | 1;
    let mut next = move |n: usize| {
        roll ^= roll << 13;
        roll ^= roll >> 7;
        roll ^= roll << 17;
        (roll % n as u64) as usize
    };
    for pass in 0..5 {
        for step in 0..targets.len() {
            // Every other time from the other end, so nothing is dragged one way.
            let t = targets[if pass % 2 == 0 { step } else { targets.len() - 1 - step }];
            let (x, y) = ((t % w) as i64, (t / w) as i64);
            let cost = |s: usize, best: f32| {
                let (sx, sy) = ((s % real.w) as i64, (s / real.w) as i64);
                let mut c = 1.1 * where_(&here[t], &there[s]);
                let (mut sum, mut n) = (0.0f32, 0.0f32);
                for (dx, dy, k) in &around {
                    let (tx, ty, px, py) = (x + dx, y + dy, sx + dx, sy + dy);
                    let ton = tx >= 0 && ty >= 0 && tx < w as i64 && ty < h as i64 && shape[ty as usize * w + tx as usize];
                    let son = px >= 0 && py >= 0 && px < rw && py < rh && real.on[(py * rw + px) as usize];
                    if ton != son {
                        sum += 0.12 * k;
                        n += k;
                    } else if ton && from[ty as usize * w + tx as usize].is_some() {
                        let (a, b) = (mine.rgb[ty as usize * w + tx as usize], real.rgb[(py * rw + px) as usize]);
                        sum += k * (0..3).map(|c| ((a[c] - b[c]) / 255.0).powi(2)).sum::<f32>();
                        n += k;
                    }
                }
                if n > 0.0 {
                    c += 5.0 * sum / n;
                }
                if c < best { c } else { f32::MAX }
            };
            let (mut best, mut low) = (from[t], f32::MAX);
            if let Some(s) = best {
                low = cost(s, f32::MAX);
            }
            // The ones that go on from where a neighbour came from first.
            for (dx, dy) in [(-1i64, 0i64), (0, -1), (1, 0), (0, 1), (-1, -1), (1, 1)] {
                let (nx, ny) = (x + dx, y + dy);
                if nx < 0 || ny < 0 || nx >= w as i64 || ny >= h as i64 {
                    continue;
                }
                let Some(s) = from[ny as usize * w + nx as usize] else { continue };
                let (sx, sy) = ((s % real.w) as i64 - dx, (s / real.w) as i64 - dy);
                if sx >= 0 && sy >= 0 && sx < rw && sy < rh && real.on[(sy * rw + sx) as usize] {
                    let s = (sy * rw + sx) as usize;
                    let c = cost(s, f32::MAX) * 0.8;
                    if c < low {
                        (best, low) = (Some(s), c);
                    }
                }
            }
            for k in 0..sources.len().min(LOOK) {
                let s = if sources.len() <= LOOK { sources[k] } else { sources[next(sources.len())] };
                let c = cost(s, low);
                if c < low {
                    (best, low) = (Some(s), c);
                }
            }
            if let Some(s) = best {
                from[t] = best;
                mine.rgb[t] = real.rgb[s];
            }
        }
    }
    mine.rgb
}

/// The darkest and lightest a piece uses, without its odd pixels.
pub(crate) fn range(real: &Piece) -> (f32, f32) {
    let mut l: Vec<f32> = real.rgb.iter().zip(&real.on).filter(|(_, on)| **on).map(|(c, _)| luma(*c)).collect();
    l.sort_by(f32::total_cmp);
    match l.len() {
        0 => (0.0, 1.0),
        n => (l[n / 50], l[(n - 1) - n / 50].max(l[n / 50] + 1.0)),
    }
}
