//! What a reflex sees in a frame: colors, what moved, pieces of an earlier
//! picture. Everything that has to be quick is here and not in the program
//! that asks.

use crate::{Picture, Rect};

/// A place in a picture that belongs together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Found {
    pub rect: Rect,
    /// How many pixels of it fit.
    pub n: usize,
}

/// A color, from its darkest to its lightest allowed value in each channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Range(pub [u8; 3], pub [u8; 3]);

impl Range {
    pub fn near(c: [u8; 3], by: u8) -> Range {
        Range(c.map(|v| v.saturating_sub(by)), c.map(|v| v.saturating_add(by)))
    }

    pub fn holds(&self, p: &[u8]) -> bool {
        p[0] >= self.0[0] && p[0] <= self.1[0] && p[1] >= self.0[1] && p[1] <= self.1[1] && p[2] >= self.0[2] && p[2] <= self.1[2]
    }
}

/// `#rgb` or `#rrggbb`.
pub fn color(text: &str) -> Option<[u8; 3]> {
    let hex = text.trim().trim_start_matches('#');
    if !hex.is_ascii() {
        return None;
    }
    let part = |s: &str| u8::from_str_radix(s, 16).ok();
    match hex.len() {
        3 => Some([part(&hex[..1])? * 17, part(&hex[1..2])? * 17, part(&hex[2..])? * 17]),
        6 => Some([part(&hex[..2])?, part(&hex[2..4])?, part(&hex[4..])?]),
        _ => None,
    }
}

/// Whether a pixel is what people call by this word, however light or dark it
/// is drawn: enough for a first order, before the exact color is known. None:
/// no such word is known.
pub fn named(word: &str) -> Option<fn(&[u8]) -> bool> {
    /// The angle of its hue, how colorful and how light it is.
    fn parts(p: &[u8]) -> (f32, f32, f32) {
        let [r, g, b] = [p[0] as f32, p[1] as f32, p[2] as f32];
        let (most, least) = (r.max(g).max(b), r.min(g).min(b));
        let d = (most - least).max(0.001);
        let hue = if most == r { ((g - b) / d).rem_euclid(6.0) } else if most == g { (b - r) / d + 2.0 } else { (r - g) / d + 4.0 };
        (hue * 60.0, d / most.max(1.0), most / 255.0)
    }
    fn hue(p: &[u8], from: f32, to: f32) -> bool {
        let (h, s, v) = parts(p);
        s > 0.35 && v > 0.3 && if from < to { h >= from && h < to } else { h >= from || h < to }
    }
    fn dull(p: &[u8]) -> bool {
        p.iter().max().zip(p.iter().min()).is_some_and(|(a, b)| a - b < 36)
    }
    Some(match word.trim().to_lowercase().as_str() {
        "red" => |p| hue(p, 345.0, 14.0),
        "orange" => |p| hue(p, 14.0, 44.0) && parts(p).2 >= 0.65,
        "brown" => |p| hue(p, 10.0, 46.0) && parts(p).2 < 0.65,
        "yellow" | "gold" => |p| hue(p, 44.0, 68.0),
        "green" | "lime" => |p| hue(p, 68.0, 165.0),
        "teal" | "cyan" | "turquoise" => |p| hue(p, 155.0, 200.0),
        "blue" => |p| hue(p, 195.0, 255.0),
        "purple" | "violet" => |p| hue(p, 250.0, 300.0),
        "pink" | "magenta" => |p| hue(p, 290.0, 350.0),
        "black" => |p| p.iter().all(|c| *c < 50),
        "white" => |p| p.iter().all(|c| *c > 215),
        "grey" | "gray" => |p| dull(p) && p[1] >= 60 && p[1] <= 215,
        _ => return None,
    })
}

fn whole(p: &Picture) -> Rect {
    Rect::new(0, 0, p.w as i32, p.h as i32)
}

/// Places whose pixels fit, the largest first. Pixels belong together when
/// they touch or lie at most `gap` apart.
fn places(area: Rect, gap: i32, fits: impl Fn(i32, i32) -> bool) -> Vec<Found> {
    // Runs in a row, joined with those of the rows just above.
    struct Run {
        y: i32,
        from: i32,
        to: i32,
    }
    fn root(of: &mut [usize], mut i: usize) -> usize {
        while of[i] != i {
            of[i] = of[of[i]];
            i = of[i];
        }
        i
    }
    let mut runs: Vec<Run> = Vec::new();
    let mut of: Vec<usize> = Vec::new();
    // Where the runs of the last `gap + 1` rows begin.
    let mut rows: Vec<usize> = Vec::new();
    let mut counts: Vec<usize> = Vec::new();
    for y in area.y..area.y + area.h {
        rows.push(runs.len());
        let mut x = area.x;
        let end = area.x + area.w;
        while x < end {
            if !fits(x, y) {
                x += 1;
                continue;
            }
            let from = x;
            let (mut to, mut n) = (x, 0);
            while x < end && x - to <= gap + 1 {
                if fits(x, y) {
                    to = x;
                    n += 1;
                }
                x += 1;
            }
            let me = runs.len();
            runs.push(Run { y, from, to });
            of.push(me);
            counts.push(n);
        }
        let above = rows[rows.len().saturating_sub(2 + gap as usize)];
        let first = rows[rows.len() - 1];
        let mut low = above;
        for me in first..runs.len() {
            for other in low..first {
                // Rows above are each sorted, all of them together are not.
                if runs[other].to + gap + 1 >= runs[me].from && runs[other].from <= runs[me].to + gap + 1 {
                    let (a, b) = (root(&mut of, me), root(&mut of, other));
                    of[a.max(b)] = a.min(b);
                }
                if gap == 0 && other == low && runs[other].to + 1 < runs[me].from {
                    low += 1;
                }
            }
        }
    }
    let mut out: Vec<Option<Found>> = vec![None; runs.len()];
    for i in 0..runs.len() {
        let r = root(&mut of, i);
        let line = Rect::new(runs[i].from, runs[i].y, runs[i].to - runs[i].from + 1, 1);
        let f = out[r].get_or_insert(Found { rect: line, n: 0 });
        f.rect = f.rect.join(&line);
        f.n += counts[i];
    }
    let mut out: Vec<Found> = out.into_iter().flatten().collect();
    out.sort_by_key(|f| std::cmp::Reverse(f.n));
    out
}

/// Where a color is.
pub fn find(p: &Picture, want: Range, area: Rect, gap: i32, least: usize) -> Vec<Found> {
    find_by(p, |c| want.holds(c), area, gap, least)
}

/// Where pixels are that pass. A long line and what stands on it are apart,
/// also in one color: the ground stays while the others come along it.
pub fn find_by(p: &Picture, passes: impl Fn(&[u8]) -> bool, area: Rect, gap: i32, least: usize) -> Vec<Found> {
    let area = area.meet(&whole(p));
    let w = p.w as usize;
    let fits = |x: i32, y: i32| {
        let at = (y as usize * w + x as usize) * 3;
        passes(&p.rgb[at..at + 3])
    };
    let mut out = places(area, gap, fits);
    let mut lines: Vec<Rect> = Vec::new();
    for f in out.iter().filter(|f| f.rect.w.max(f.rect.h) * 3 >= area.w.max(area.h)) {
        let its = through(&f.rect, fits);
        // Something stands on it that is no line itself: a frame is one thing.
        let stands = |g: &Found| its.iter().any(|l| {
            let near = Rect::new(l.x - gap - 1, l.y - gap - 1, l.w + 2 * gap + 2, l.h + 2 * gap + 2);
            g.rect.w.min(g.rect.h) > 2 * l.w.min(l.h) && !near.meet(&g.rect).empty()
        });
        if !its.is_empty() && places(f.rect, gap, |x, y| fits(x, y) && !its.iter().any(|l| l.holds(x, y))).iter().any(stands) {
            lines.extend(its);
        }
    }
    if !lines.is_empty() {
        out = places(area, gap, |x, y| fits(x, y) && !lines.iter().any(|l| l.holds(x, y)));
        out.extend(lines.iter().map(|l| Found { rect: *l, n: (l.y..l.y + l.h).flat_map(|y| (l.x..l.x + l.w).map(move |x| (x, y))).filter(|(x, y)| fits(*x, *y)).count() }));
        out.sort_by_key(|f| std::cmp::Reverse(f.n));
    }
    out.retain(|f| f.n >= least);
    out
}

/// The thin lines that go through a shape from end to end. None where it is
/// nothing but a line, or no part of it is thin for its length.
fn through(r: &Rect, fits: impl Fn(i32, i32) -> bool) -> Vec<Rect> {
    let across = r.w >= r.h;
    let (long, deep) = if across { (r.w, r.h) } else { (r.h, r.w) };
    let on = |k: i32| (0..long).filter(|i| if across { fits(r.x + i, r.y + k) } else { fits(r.x + k, r.y + i) }).count() as i32 * 5 >= long * 3;
    let mut bands: Vec<(i32, i32)> = Vec::new();
    for k in (0..deep).filter(|k| on(*k)) {
        match bands.last_mut() {
            Some(b) if b.0 + b.1 == k => b.1 += 1,
            _ => bands.push((k, 1)),
        }
    }
    let thick: i32 = bands.iter().map(|b| b.1).sum();
    if thick == deep || thick * 12 > long {
        return Vec::new();
    }
    bands.into_iter().map(|(k, d)| if across { Rect::new(r.x, r.y + k, r.w, d) } else { Rect::new(r.x + k, r.y, d, r.h) }).collect()
}

fn differs(a: &[u8], b: &[u8]) -> bool {
    a[0].abs_diff(b[0]) as u16 + a[1].abs_diff(b[1]) as u16 + a[2].abs_diff(b[2]) as u16 > 48
}

/// How much of a place is not as it was, 0 to 1.
pub fn changed(was: &Picture, now: &Picture, area: Rect) -> f64 {
    let area = area.meet(&whole(now));
    if area.empty() {
        return 0.0;
    }
    if (was.w, was.h) != (now.w, now.h) {
        return 1.0;
    }
    let (w, mut n) = (now.w as usize, 0usize);
    for y in area.y as usize..(area.y + area.h) as usize {
        let row = (y * w + area.x as usize) * 3..(y * w + (area.x + area.w) as usize) * 3;
        n += was.rgb[row.clone()].chunks_exact(3).zip(now.rgb[row].chunks_exact(3)).filter(|(a, b)| differs(a, b)).count();
    }
    n as f64 / area.area() as f64
}

/// The places that are not as they were.
pub fn moving(was: &Picture, now: &Picture, area: Rect, gap: i32, least: usize) -> Vec<Found> {
    if (was.w, was.h) != (now.w, now.h) {
        return Vec::new();
    }
    let w = now.w as usize;
    let mut out = places(area.meet(&whole(now)), gap, |x, y| {
        let at = (y as usize * w + x as usize) * 3;
        differs(&was.rgb[at..at + 3], &now.rgb[at..at + 3])
    });
    out.retain(|f| f.n >= least);
    out
}

/// How far everything in a place slid since the frame before: a camera that
/// turns, a level that scrolls. From the sums of columns and of rows.
pub fn shift(was: &Picture, now: &Picture, area: Rect) -> (i32, i32) {
    let area = area.meet(&whole(now));
    if (was.w, was.h) != (now.w, now.h) || area.w < 16 || area.h < 16 {
        return (0, 0);
    }
    let sums = |p: &Picture| -> (Vec<i64>, Vec<i64>) {
        let (mut across, mut down) = (vec![0i64; area.w as usize], vec![0i64; area.h as usize]);
        for y in 0..area.h as usize {
            let from = ((area.y as usize + y) * p.w as usize + area.x as usize) * 3;
            for (x, c) in p.rgb[from..from + area.w as usize * 3].chunks_exact(3).enumerate() {
                let v = c[0] as i64 * 2 + c[1] as i64 * 5 + c[2] as i64;
                across[x] += v;
                down[y] += v;
            }
        }
        (across, down)
    };
    // Steps from one to the next, so that a change of light does not count.
    let steps = |v: Vec<i64>| -> Vec<i64> { v.windows(2).map(|w| w[1] - w[0]).collect() };
    let best = |a: Vec<i64>, b: Vec<i64>| -> i32 {
        let (a, b) = (steps(a), steps(b));
        let n = a.len() as i32;
        let cost = |d: i32| -> f64 {
            let (from, to) = (d.max(0), (n + d).min(n));
            let sum: i64 = (from..to).map(|i| (b[i as usize] - a[(i - d) as usize]).abs()).sum();
            sum as f64 / (to - from).max(1) as f64
        };
        let still = cost(0);
        let most = n / 3;
        let (d, c) = (-most..=most).map(|d| (d, cost(d))).fold((0, still), |x, y| if y.1 < x.1 { y } else { x });
        if c < still * 0.8 { d } else { 0 }
    };
    let ((ax, ay), (bx, by)) = (sums(was), sums(now));
    (best(ax, bx), best(ay, by))
}

/// Where a piece of an earlier picture is now, the most alike first, with
/// how alike it is from 0 to 1.
pub fn alike(p: &Picture, piece: &Picture, area: Rect, least: f64) -> Vec<(Rect, f64)> {
    let area = area.meet(&whole(p));
    let (tw, th) = (piece.w as i32, piece.h as i32);
    if tw < 1 || th < 1 || area.w < tw || area.h < th {
        return Vec::new();
    }
    // Some of its pixels, spread so that a few already tell most places apart.
    let across = (tw as usize).min(12);
    let down = (th as usize).min(12);
    let mut spots: Vec<(usize, [u8; 3])> = Vec::new();
    for j in 0..down {
        for i in 0..across {
            // Its edges among them: they tell a plain piece from its neighbour.
            let (x, y) = (i * (tw as usize - 1) / (across - 1).max(1), j * (th as usize - 1) / (down - 1).max(1));
            let at = (y * tw as usize + x) * 3;
            spots.push(((y * p.w as usize + x) * 3, [piece.rgb[at], piece.rgb[at + 1], piece.rgb[at + 2]]));
        }
    }
    let len = spots.len();
    let step = (0..len).rev().find(|s| *s > len / 3 && gcd(*s, len) == 1).unwrap_or(1);
    let order: Vec<(usize, [u8; 3])> = (0..len).map(|i| spots[i * step % len]).collect();
    let most = |least: f64| ((1.0 - least).max(0.0) * 765.0 * len as f64) as u32;
    let off = |x: i32, y: i32, limit: u32| -> Option<u32> {
        let base = (y as usize * p.w as usize + x as usize) * 3;
        let mut sum = 0u32;
        for (at, c) in &order {
            let q = &p.rgb[base + at..base + at + 3];
            sum += (q[0].abs_diff(c[0]) as u32) + (q[1].abs_diff(c[1]) as u32) + (q[2].abs_diff(c[2]) as u32);
            if sum > limit {
                return None;
            }
        }
        Some(sum)
    };
    // Every second place first, not too strictly; then around what fits.
    let coarse = if tw.min(th) >= 8 { 2 } else { 1 };
    let (limit, loose) = (most(least), most(if coarse > 1 { least - 0.12 } else { least }));
    let mut hits: Vec<(i32, i32, u32)> = Vec::new();
    for y in (area.y..=area.y + area.h - th).step_by(coarse) {
        for x in (area.x..=area.x + area.w - tw).step_by(coarse) {
            if let Some(s) = off(x, y, loose) {
                hits.push((x, y, s));
            }
        }
    }
    hits.sort_by_key(|h| h.2);
    let mut out: Vec<(Rect, f64)> = Vec::new();
    for (x, y, _) in hits {
        if out.iter().any(|(r, _)| (r.x - x).abs() < tw / 2 + 1 && (r.y - y).abs() < th / 2 + 1) {
            continue;
        }
        let mut best: Option<(i32, i32, u32)> = None;
        for dy in -1..=1 {
            for dx in -1..=1 {
                let (x, y) = (x + dx, y + dy);
                if x < area.x || y < area.y || x + tw > area.x + area.w || y + th > area.y + area.h {
                    continue;
                }
                if let Some(s) = off(x, y, best.map_or(limit, |b| b.2)) {
                    best = Some((x, y, s));
                }
            }
        }
        if let Some((x, y, s)) = best {
            out.push((Rect::new(x, y, tw, th), 1.0 - s as f64 / (765.0 * len as f64)));
            if out.len() >= 100 {
                break;
            }
        }
    }
    out.sort_by(|a, b| b.1.total_cmp(&a.1));
    out
}

fn gcd(a: usize, b: usize) -> usize {
    if b == 0 { a } else { gcd(b, a % b) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paint(p: &mut Picture, r: Rect, c: [u8; 3]) {
        for y in r.y..r.y + r.h {
            for x in r.x..r.x + r.w {
                let at = (y as usize * p.w as usize + x as usize) * 3;
                p.rgb[at..at + 3].copy_from_slice(&c);
            }
        }
    }

    #[test]
    fn colors_are_found_with_size_and_place() {
        let mut p = Picture::new(200, 100);
        paint(&mut p, Rect::new(10, 10, 20, 10), [250, 10, 10]);
        paint(&mut p, Rect::new(100, 50, 8, 8), [240, 0, 20]);
        paint(&mut p, Rect::new(60, 60, 5, 5), [10, 250, 10]);
        let red = find(&p, Range::near([245, 5, 15], 20), whole(&p), 0, 1);
        assert_eq!(red, [Found { rect: Rect::new(10, 10, 20, 10), n: 200 }, Found { rect: Rect::new(100, 50, 8, 8), n: 64 }]);
        assert_eq!(find(&p, Range::near([245, 5, 15], 20), Rect::new(90, 40, 50, 50), 0, 1).len(), 1);
        assert_eq!(find(&p, Range::near([245, 5, 15], 20), whole(&p), 0, 100).len(), 1);
        assert_eq!((color("#0af"), color("ff8000"), color("#12"), color("#äöü")), (Some([0, 170, 255]), Some([255, 128, 0]), None, None));
    }

    #[test]
    fn a_line_and_what_stands_on_it_are_apart() {
        let grey = [83, 83, 83];
        let seen = |all: &[Rect]| {
            let mut p = Picture::new(600, 80);
            all.iter().for_each(|r| paint(&mut p, *r, grey));
            find(&p, Range::near(grey, 28), whole(&p), 2, 12).into_iter().map(|f| f.rect).collect::<Vec<_>>()
        };
        let (ground, stone, far) = (Rect::new(0, 50, 540, 2), Rect::new(300, 14, 18, 34), Rect::new(560, 14, 18, 34));
        assert_eq!(seen(&[ground, stone, far]), [ground, stone, far]);
        // It may stand before the line and reach below it.
        assert_eq!(seen(&[ground, Rect::new(300, 24, 18, 34)]), [ground, Rect::new(300, 24, 18, 34)]);
        let wall = Rect::new(20, 0, 3, 80);
        assert_eq!(seen(&[wall, stone]), [stone, wall]);
        // A line alone is one thing, and so is a shape with a broad foot.
        assert_eq!(seen(&[ground]), [ground]);
        assert_eq!(seen(&[Rect::new(100, 20, 20, 30), Rect::new(60, 50, 100, 10)]), [Rect::new(60, 20, 100, 40)]);
        // A frame is one thing, also around another.
        let frame = [Rect::new(10, 5, 400, 1), Rect::new(10, 74, 400, 1), Rect::new(10, 5, 1, 70), Rect::new(409, 5, 1, 70)];
        assert_eq!(seen(&frame), [Rect::new(10, 5, 400, 70)]);
        assert_eq!(seen(&[&frame[..], &[Rect::new(300, 20, 18, 34)]].concat()), [Rect::new(10, 5, 400, 70), Rect::new(300, 20, 18, 34)]);
    }

    #[test]
    fn a_word_is_enough_for_a_color() {
        let is = |word: &str, c: &str| named(word).unwrap()(&color(c).unwrap());
        for (word, c) in [("orange", "#ff8c1a"), ("orange", "#ffa500"), ("grey", "#888899"), ("gray", "#c0c0c0"), ("teal", "#19c7b0"), ("red", "#ff3030"), ("green", "#30c850"), ("blue", "#2040c0"), ("yellow", "#ffe000"), ("white", "#ffffff"), ("brown", "#8b4513")] {
            assert!(is(word, c), "{c} is {word}");
        }
        for (word, c) in [("orange", "#888899"), ("grey", "#ff8c1a"), ("grey", "#0d2130"), ("orange", "#0d2130"), ("red", "#ff8c1a"), ("orange", "#ffe000")] {
            assert!(!is(word, c), "{c} is not {word}");
        }
        assert!(named("nice").is_none());
    }

    #[test]
    fn a_shape_with_arms_is_one_and_neighbours_join_over_a_gap() {
        let mut p = Picture::new(60, 60);
        // A U: two arms that meet only at the bottom.
        paint(&mut p, Rect::new(10, 10, 4, 30), [255; 3]);
        paint(&mut p, Rect::new(30, 10, 4, 30), [255; 3]);
        paint(&mut p, Rect::new(10, 38, 24, 4), [255; 3]);
        // And two dots three apart, one above the other.
        paint(&mut p, Rect::new(50, 10, 2, 2), [255; 3]);
        paint(&mut p, Rect::new(50, 15, 2, 2), [255; 3]);
        let white = Range::near([255; 3], 5);
        let apart = find(&p, white, whole(&p), 0, 1);
        assert_eq!(apart.len(), 3, "{apart:?}");
        assert_eq!(apart[0].rect, Rect::new(10, 10, 24, 32));
        assert_eq!(find(&p, white, whole(&p), 3, 1).len(), 2);
    }

    #[test]
    fn what_moved_is_told() {
        let (mut a, mut b) = (Picture::new(120, 80), Picture::new(120, 80));
        paint(&mut a, Rect::new(20, 20, 10, 10), [200; 3]);
        paint(&mut b, Rect::new(70, 40, 10, 10), [200; 3]);
        assert_eq!(moving(&a, &b, whole(&a), 0, 1).len(), 2);
        assert!((changed(&a, &b, Rect::new(70, 40, 20, 10)) - 0.5).abs() < 1e-9);
        assert_eq!(changed(&a, &a, whole(&a)), 0.0);
    }

    /// Pixels that do not repeat.
    fn noise(w: u32, h: u32, dx: i32, dy: i32) -> Picture {
        let mut p = Picture::new(w, h);
        for y in 0..h as i32 {
            for x in 0..w as i32 {
                let (bx, by) = (((x - dx + 1_000) / 9) as u32, ((y - dy + 1_000) / 7) as u32);
                let v = (bx.wrapping_mul(2_654_435_761) ^ by.wrapping_mul(1_597_334_677)).wrapping_mul(2_246_822_519) >> 24;
                paint(&mut p, Rect::new(x, y, 1, 1), [v as u8, (v / 2) as u8, 255 - v as u8]);
            }
        }
        p
    }

    #[test]
    fn a_view_that_slides_and_a_piece_that_moved() {
        let (a, b) = (noise(240, 160, 0, 0), noise(240, 160, 11, -6));
        assert_eq!(shift(&a, &b, whole(&a)), (11, -6));
        assert_eq!(shift(&a, &a, whole(&a)), (0, 0));
        let piece = a.cut(Rect::new(100, 60, 24, 20));
        let hits = alike(&b, &piece, whole(&b), 0.9);
        assert_eq!(hits.first().map(|h| h.0), Some(Rect::new(111, 54, 24, 20)));
        assert!(hits[0].1 > 0.99);
        assert!(alike(&b, &Picture::new(24, 20), whole(&b), 0.95).is_empty());
    }
}
