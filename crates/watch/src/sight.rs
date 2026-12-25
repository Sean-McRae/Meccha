//! What happens in a run of pictures: cuts, stretches where nothing moves or
//! nothing is shown, what moves where, and movements that repeat.

use crate::source::{Film, Source};
use crate::{spans, times};

/// A pixel this much lighter or darker has changed (of 255).
const CHANGED: u8 = 8;
/// The coarse picture used to tell scenes and poses apart.
const COARSE: (usize, usize) = (24, 14);

/// The largest moving thing at one moment, in pixels of the small picture.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Thing {
    pub i: usize,
    pub x: f32,
    pub y: f32,
    pub bounds: [usize; 4],
}

pub(crate) struct Repeat {
    pub every: f64,
    pub at: Vec<f64>,
}

/// How smoothly it moves: new pictures a second while something does, the
/// usual wait for the next, the longest and when.
pub(crate) struct Fresh {
    pub rate: f64,
    pub usual: f64,
    pub longest: f64,
    pub at: f64,
}

pub(crate) struct Seen {
    pub film: Film,
    /// By picture: share of it that changed since the one before.
    pub share: Vec<f32>,
    /// First pictures of new scenes.
    pub cuts: Vec<usize>,
    pub flashes: Vec<usize>,
    pub still: Vec<(f64, f64)>,
    /// With the first color and the last.
    pub blank: Vec<(f64, f64, [u8; 3], [u8; 3])>,
    /// By picture; none where nothing stands out from the background.
    pub things: Vec<Option<Thing>>,
    pub repeat: Option<Repeat>,
    pub fresh: Option<Fresh>,
    pub coarse: Vec<Vec<f32>>,
}

pub(crate) struct Change {
    pub share: f32,
    /// x, y, width, height in the small picture.
    pub bounds: [usize; 4],
}

/// What differs between two pictures of the same size.
pub(crate) fn change(a: &[u8], b: &[u8], w: usize, least: u8) -> Change {
    let (mut n, mut across, mut down) = (0usize, vec![0usize; w], vec![0usize; a.len() / w.max(1)]);
    for (y, (ra, rb)) in a.chunks_exact(w).zip(b.chunks_exact(w)).enumerate() {
        for (x, _) in ra.iter().zip(rb).enumerate().filter(|(_, (p, q))| p.abs_diff(**q) > least) {
            n += 1;
            across[x] += 1;
            down[y] += 1;
        }
    }
    // A few stray pixels of a compressor's noise do not stretch the box.
    let ends = |counts: &[usize]| {
        let first = |it: &mut dyn Iterator<Item = &usize>| {
            let mut sum = 0;
            it.take_while(|c| { sum += **c; sum <= n / 250 }).count()
        };
        (first(&mut counts.iter()), counts.len() - first(&mut counts.iter().rev()))
    };
    let ((x0, x1), (y0, y1)) = (ends(&across), ends(&down));
    Change { share: n as f32 / a.len().max(1) as f32, bounds: if n == 0 { [0; 4] } else { [x0, y0, x1 - x0, y1 - y0] } }
}

fn shrink(gray: &[u8], w: usize, h: usize) -> Vec<f32> {
    let (cw, ch) = (COARSE.0.min(w), COARSE.1.min(h));
    let mut out = Vec::with_capacity(cw * ch);
    for cy in 0..ch {
        for cx in 0..cw {
            let (mut sum, mut n) = (0u32, 0u32);
            for y in cy * h / ch..(cy + 1) * h / ch {
                for p in &gray[y * w + cx * w / cw..y * w + (cx + 1) * w / cw] {
                    sum += *p as u32;
                    n += 1;
                }
            }
            out.push(sum as f32 / n.max(1) as f32);
        }
    }
    out
}

/// Mean difference of two coarse pictures, 0 to 1.
pub(crate) fn apart(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(p, q)| (p - q).abs()).sum::<f32>() / a.len().min(b.len()).max(1) as f32 / 255.0
}

pub(crate) fn see(film: Film) -> Seen {
    let n = film.gray.len();
    let share: Vec<f32> = (0..n).map(|i| if i == 0 { 0.0 } else { change(&film.gray[i - 1], &film.gray[i], film.w, CHANGED).share }).collect();
    let coarse: Vec<Vec<f32>> = film.gray.iter().map(|g| shrink(g, film.w, film.h)).collect();
    let step: Vec<f32> = (0..n).map(|i| if i == 0 { 0.0 } else { apart(&coarse[i - 1], &coarse[i]) }).collect();
    let (mut cuts, mut flashes) = (Vec::new(), Vec::new());
    let mut i = 1;
    while i < n {
        // A cut stands far above the movement on both sides of it.
        let mut near: Vec<f32> = (i.saturating_sub(6).max(1)..(i + 7).min(n)).filter(|k| *k != i).map(|k| step[k]).collect();
        near.sort_by(f32::total_cmp);
        let usual = near.get(near.len() / 2).copied().unwrap_or(0.0);
        let sudden = step[i] > 0.05 && share[i] > 0.3 && step[i] > usual * 3.5 + 0.015;
        if sudden && !film.sparse {
            // Back to what it was within a fifth of a second: a flash.
            let back = (i + 1..n).take_while(|k| film.at[*k] - film.at[i] < 0.21).find(|k| apart(&coarse[i - 1], &coarse[*k]) < step[i] * 0.25);
            if let Some(k) = back {
                flashes.push(i);
                i = k + 1;
                continue;
            }
        }
        if sudden || (film.sparse && step[i] > 0.08 && share[i] > 0.5) {
            cuts.push(i);
        }
        i += 1;
    }
    let until = |i: usize| film.at.get(i).copied().unwrap_or(film.end);
    let (mut still, mut blank) = (Vec::new(), Vec::<(f64, f64, [u8; 3], [u8; 3])>::new());
    let mut held = 0;
    for i in 1..=n {
        // Held against the first of the stretch, so a slow drift is no stillness.
        if i < n && change(&film.gray[held], &film.gray[i], film.w, CHANGED).share == 0.0 {
            continue;
        }
        if until(i) - film.at[held] >= 0.5 && !film.sparse {
            still.push((film.at[held], until(i)));
        }
        held = i;
    }
    for i in 0..n {
        let (lo, hi) = film.gray[i].iter().fold((255u8, 0u8), |(l, h), p| (l.min(*p), h.max(*p)));
        if hi - lo > 6 {
            continue;
        }
        match blank.last_mut() {
            Some(b) if (b.1 - film.at[i]).abs() < 1e-6 && cuts.binary_search(&i).is_err() => (b.1, b.3) = (until(i + 1), film.tint[i]),
            _ => blank.push((film.at[i], until(i + 1), film.tint[i], film.tint[i])),
        }
    }
    let mut seen = Seen { share, cuts, flashes, still, blank, things: vec![None; n], repeat: None, fresh: None, coarse, film };
    if !seen.film.sparse {
        let mut edges = vec![0];
        edges.extend(&seen.cuts);
        edges.push(n);
        for scene in edges.windows(2) {
            seen.follow(scene[0], scene[1]);
        }
        let longest = edges.windows(2).max_by_key(|s| s[1] - s[0]).map(|s| (s[0], s[1]));
        seen.repeat = longest.and_then(|(a, b)| seen.repeats(a, b));
        seen.fresh = seen.freshness();
    }
    seen
}

impl Seen {
    fn is_still(&self, t: f64) -> bool {
        self.still.iter().any(|s| t > s.0 && t < s.1)
    }

    fn freshness(&self) -> Option<Fresh> {
        let film = &self.film;
        if !film.every || film.at.len() < 8 {
            return None;
        }
        let moved: Vec<f32> = (0..film.at.len()).map(|i| if i == 0 { 0.0 } else { film.gray[i].iter().zip(&film.gray[i - 1]).map(|(a, b)| a.abs_diff(*b) as u32).sum::<u32>() as f32 / film.gray[i].len() as f32 }).collect();
        let (mut waits, mut time, mut longest, mut last) = (Vec::new(), 0.0, (0.0f64, 0.0f64), None::<usize>);
        for i in 1..film.at.len() {
            let t = film.at[i];
            if self.is_still(t) || self.is_still(film.at[i - 1]) || self.cuts.binary_search(&i).is_ok() {
                last = None;
                continue;
            }
            time += t - film.at[i - 1];
            // A picture shown twice still differs a little once it is
            // compressed: new is what moves like the ones around it.
            let mut near = moved[i.saturating_sub(12).max(1)..(i + 13).min(moved.len())].to_vec();
            near.sort_by(f32::total_cmp);
            let usual = near[near.len() * 9 / 10];
            if moved[i] > 0.0 && moved[i] > usual * 0.2 {
                // A wait counts between two moves at full speed; one that
                // slows down first, as at the top of a jump, is meant.
                if let Some(l) = last.filter(|l| i - l == 1 || moved[*l].min(moved[i]) > usual * 0.5) {
                    let wait = t - film.at[l];
                    waits.push(wait);
                    if wait > longest.0 {
                        longest = (wait, film.at[l]);
                    }
                }
                last = Some(i);
            }
        }
        let new = waits.len() as f64;
        waits.sort_by(f64::total_cmp);
        (time > 0.4 && waits.len() > 5).then(|| Fresh { rate: new / waits.iter().sum::<f64>().max(1e-6), usual: waits[waits.len() / 2], longest: longest.0, at: longest.1 })
    }

    /// Finds what stands out from the background of one scene, picture by
    /// picture. The background is what each place shows most of the time.
    fn follow(&mut self, from: usize, to: usize) {
        let (w, h) = (self.film.w, self.film.h);
        if to - from < 4 {
            return;
        }
        // Rests count once, or what rests for long would become background.
        let moving: Vec<usize> = (from..to).filter(|i| *i == from || self.share[*i] > 0.0).collect();
        let few = moving.len().min(31);
        let samples: Vec<&Vec<u8>> = (0..few).map(|k| &self.film.gray[moving[k * moving.len() / few]]).collect();
        // When the camera moves, nothing stands still to stand out from.
        let far = samples.windows(2).step_by((few / 8).max(1)).filter(|p| self.share_all(p[0], p[1]));
        let (mut slid, mut asked) = (0, 0);
        for p in far {
            asked += 1;
            slid += usize::from(self.slide(p[0], p[1]).is_some());
        }
        if few < 4 || (asked > 0 && slid * 2 > asked) {
            return;
        }
        let mut column = vec![0u8; samples.len()];
        let ground: Vec<u8> = (0..w * h).map(|p| {
            column.iter_mut().zip(&samples).for_each(|(c, s)| *c = s[p]);
            column.sort_unstable();
            column[column.len() / 2]
        }).collect();
        let slope = |g: &[u8], p: usize| -> u32 {
            let (x, y) = (p % w, p / w);
            let right = if x + 1 < w { g[p].abs_diff(g[p + 1]) } else { 0 };
            right as u32 + if y + 1 < h { g[p].abs_diff(g[p + w]) as u32 } else { 0 }
        };
        let mut before: Option<Thing> = None;
        for i in from..to {
            let gray = &self.film.gray[i];
            let out: Vec<bool> = gray.iter().zip(&ground).map(|(a, b)| a.abs_diff(*b) > 18).collect();
            let all = out.iter().filter(|o| **o).count();
            if all < 4.max(w * h / 5000) || all * 5 > w * h * 2 {
                before = None;
                continue;
            }
            // Joined pieces, also across a gap of two pixels.
            let mut group = vec![0u32; w * h];
            let mut best: Option<(f32, Thing, usize)> = None;
            let mut stack = Vec::new();
            for p in (0..w * h).filter(|p| out[*p]) {
                if group[p] != 0 {
                    continue;
                }
                group[p] = 1;
                stack.push(p);
                let (mut n, mut sx, mut sy, mut b, mut mine, mut under) = (0usize, 0usize, 0usize, [usize::MAX, usize::MAX, 0, 0], 0u32, 0u32);
                while let Some(q) = stack.pop() {
                    let (x, y) = (q % w, q / w);
                    n += 1;
                    (sx, sy) = (sx + x, sy + y);
                    b = [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)];
                    mine += slope(gray, q);
                    under += slope(&ground, q);
                    for ny in y.saturating_sub(2)..(y + 3).min(h) {
                        for nx in x.saturating_sub(2)..(x + 3).min(w) {
                            let r = ny * w + nx;
                            if out[r] && group[r] == 0 {
                                group[r] = 1;
                                stack.push(r);
                            }
                        }
                    }
                }
                // Where the background holds the edges, the thing has left.
                let (bw, bh) = (b[2] - b[0] + 1, b[3] - b[1] + 1);
                // Scattered or as large as the scene: no single thing.
                if n < 4 || under > mine * 2 || bw * bh * 3 > w * h || n * 8 < bw * bh {
                    continue;
                }
                let thing = Thing { i, x: sx as f32 / n as f32, y: sy as f32 / n as f32, bounds: [b[0], b[1], bw, bh] };
                let near = before.map_or(1.0, |t| 1.0 / (1.0 + (t.x - thing.x).hypot(t.y - thing.y) / (w.max(h) as f32 * 0.15)));
                let score = n as f32 * near;
                if best.as_ref().is_none_or(|o| score > o.0) {
                    best = Some((score, thing, n));
                }
            }
            // Only where it is most of what moves.
            before = best.filter(|b| b.2 * 5 >= all * 2).map(|b| b.1);
            self.things[i] = before;
        }
        // Seen now and then, or never the same twice: not followed at all.
        let found = (from..to).filter(|i| self.things[*i].is_some()).count();
        let kept = (from + 1..to).filter(|i| self.same_thing(i - 1, *i)).count();
        if found * 3 < to - from || kept * 10 < found * 8 {
            self.things[from..to].fill(None);
        }
    }

    /// Whether two pictures show one and the same moving thing, by its size.
    fn same_thing(&self, a: usize, b: usize) -> bool {
        let (Some(a), Some(b)) = (self.things[a], self.things[b]) else { return false };
        let close = |p: usize, q: usize| p.max(q) <= p.min(q) * 8 / 5 + 3;
        close(a.bounds[2], b.bounds[2]) && close(a.bounds[3], b.bounds[3])
    }

    /// A movement that comes back to the same extreme pose again and again.
    fn repeats(&self, from: usize, to: usize) -> Option<Repeat> {
        if to - from < 12 || (self.film.at[to - 1] - self.film.at[from]) / (to - from) as f64 > 0.2 {
            return None;
        }
        let part = &self.coarse[from..to];
        let mean: Vec<f32> = (0..part[0].len()).map(|k| part.iter().map(|c| c[k]).sum::<f32>() / part.len() as f32).collect();
        let far: Vec<f32> = part.iter().map(|c| apart(c, &mean)).collect();
        let mut order: Vec<usize> = (0..part.len()).collect();
        order.sort_by(|a, b| far[*b].total_cmp(&far[*a]));
        let mut tried: Vec<usize> = Vec::new();
        for pose in order {
            if tried.len() >= 6 {
                break;
            }
            if tried.iter().any(|t| apart(&part[*t], &part[pose]) < far[pose] * 0.6) {
                continue;
            }
            tried.push(pose);
            let gap: Vec<f32> = part.iter().map(|c| apart(c, &part[pose])).collect();
            let mut sorted = gap.clone();
            sorted.sort_by(f32::total_cmp);
            let (lo, hi) = (sorted[sorted.len() / 50], sorted[sorted.len() * 9 / 10]);
            if hi - lo < 0.004 {
                continue;
            }
            // Each visit: in below a third of the way, out above two thirds.
            let (enter, leave) = (lo + (hi - lo) * 0.33, lo + (hi - lo) * 0.62);
            let (mut visits, mut inside): (Vec<usize>, Option<usize>) = (Vec::new(), None);
            for (i, g) in gap.iter().enumerate() {
                inside = match inside {
                    None if *g < enter => Some(i),
                    Some(b) if *g > leave => {
                        visits.push(b);
                        None
                    }
                    Some(b) => Some(if *g < gap[b] { i } else { b }),
                    None => None,
                };
            }
            visits.extend(inside);
            let at: Vec<f64> = visits.iter().map(|i| self.film.at[from + i]).collect();
            if at.len() < 3 {
                continue;
            }
            let gaps: Vec<f64> = at.windows(2).map(|p| p[1] - p[0]).collect();
            let mut middle = gaps.clone();
            middle.sort_by(f64::total_cmp);
            let every = middle[middle.len() / 2];
            let even = gaps.iter().filter(|g| (*g / every - 1.0).abs() < 0.35).count();
            if even * 4 >= gaps.len() * 3 && every * (at.len() as f64) > (self.film.at[to - 1] - self.film.at[from]) * 0.4 {
                return Some(Repeat { every, at });
            }
        }
        None
    }

    /// Which pictures tell the most: evenly spread, denser where more changes.
    pub fn pick(&self, n: usize) -> Vec<f64> {
        let film = &self.film;
        let all = film.at.len();
        let moving = (0..all).filter(|i| *i == 0 || self.share[*i] > 0.0).count();
        if all <= n || n < 3 {
            return film.at[..all.min(n)].to_vec();
        }
        let n = n.min(moving.max(3) + 1);
        let sum: f32 = self.share.iter().sum();
        let most = sum / (2 * n) as f32;
        let capped: Vec<f32> = self.share.iter().map(|s| s.min(most)).collect();
        let sum = capped.iter().sum::<f32>().max(1e-9) as f64;
        let time = (film.end - film.at[0]).max(1e-9);
        let mut so_far = Vec::with_capacity(all);
        let mut total = 0.0;
        for (i, moved) in capped.iter().enumerate() {
            total += *moved as f64 / sum + if i > 0 { (film.at[i] - film.at[i - 1]) / time } else { 0.0 };
            so_far.push(total);
        }
        let mut chosen: Vec<usize> = (0..n).map(|k| so_far.partition_point(|s| *s < total * k as f64 / (n - 1) as f64 - 1e-9).min(all - 1)).collect();
        chosen.dedup();
        // Show the beginning of each scene, and leave out what shows nothing new.
        for k in 1..chosen.len() {
            if let Some(c) = self.cuts.iter().rfind(|c| **c <= chosen[k]).filter(|c| **c > chosen[k - 1]) {
                chosen[k] = *c;
            }
        }
        chosen.dedup();
        let mut last = usize::MAX;
        chosen.retain(|i| {
            let new = last == usize::MAX || change(&film.gray[last], &film.gray[*i], film.w, 3).share > 0.0;
            if new { last = *i; }
            new
        });
        chosen.into_iter().map(|i| film.at[i]).collect()
    }

    /// Where on the true picture a place on the small one is.
    fn true_place(&self, area: [u32; 4], x: f32, y: f32) -> (f32, f32) {
        (area[0] as f32 + x * area[2] as f32 / self.film.w as f32, area[1] as f32 + y * area[3] as f32 / self.film.h as f32)
    }

    pub fn place(&self, area: [u32; 4], b: [usize; 4]) -> String {
        let (x, y) = self.true_place(area, b[0] as f32, b[1] as f32);
        let (x1, y1) = self.true_place(area, (b[0] + b[2]) as f32, (b[1] + b[3]) as f32);
        let part = |v: usize, len: usize, all: usize, names: [&'static str; 3]| names[((2 * v + len) * 3 / (2 * all).max(1)).min(2)];
        let (across, down) = (part(b[0], b[2], self.film.w, ["left", "middle", "right"]), part(b[1], b[3], self.film.h, ["upper", "middle", "lower"]));
        let words = match (down, across) {
            _ if b[2] * 10 > self.film.w * 8 && b[3] * 10 > self.film.h * 8 => "all over".to_string(),
            ("middle", "middle") => "in the middle".into(),
            ("middle", side) => format!("on the {side}"),
            (side, "middle") => format!("{side} middle"),
            (d, a) => format!("{d} {a}"),
        };
        format!("{words}, {:.0}x{:.0} at {x:.0},{y:.0}", x1 - x, y1 - y)
    }

    /// Whether enough changed, in all parts, for the whole picture to have moved.
    fn share_all(&self, a: &[u8], b: &[u8]) -> bool {
        let c = change(a, b, self.film.w, CHANGED);
        c.share > 0.2 || (c.share > 0.05 && c.bounds[2] * 5 > self.film.w * 4 && c.bounds[3] * 5 > self.film.h * 4)
    }

    /// The whole picture sliding: (right, down) in pixels of the small one.
    fn slide(&self, a: &[u8], b: &[u8]) -> Option<(i32, i32)> {
        let (w, h) = (self.film.w as i32, self.film.h as i32);
        let off = |dx: i32, dy: i32, every: i32| -> f32 {
            let (mut sum, mut n) = (0u32, 0u32);
            let mut y = dy.max(0);
            while y < h.min(h + dy) {
                let mut x = dx.max(0);
                while x < w.min(w + dx) {
                    sum += b[(y * w + x) as usize].abs_diff(a[((y - dy) * w + x - dx) as usize]) as u32;
                    n += 1;
                    x += every;
                }
                y += every;
            }
            sum as f32 / n.max(1) as f32
        };
        let stay = off(0, 0, 1);
        if stay < 2.0 {
            return None;
        }
        let (rx, ry) = (w / 4, h / 4);
        let mut best = (f32::MAX, 0, 0);
        for dy in (-ry..=ry).step_by(2) {
            for dx in (-rx..=rx).step_by(2) {
                let e = off(dx, dy, 5);
                if e < best.0 { best = (e, dx, dy); }
            }
        }
        let (_, cx, cy) = best;
        best.0 = f32::MAX;
        for (dx, dy) in (-2..=2).flat_map(|y| (-2..=2).map(move |x| (cx + x, cy + y))) {
            if dx.abs() < w && dy.abs() < h {
                let e = off(dx, dy, 1);
                if e < best.0 { best = (e, dx, dy); }
            }
        }
        (best.0 < stay * 0.5 && (best.1, best.2) != (0, 0)).then_some((best.1, best.2))
    }

    /// The whole picture growing or shrinking about a point near its middle, as
    /// a zoom or a camera going forward does: the factor.
    fn grow(&self, a: &[u8], b: &[u8]) -> Option<f32> {
        let (w, h) = (self.film.w as i32, self.film.h as i32);
        let off = |k: f32, dx: i32, dy: i32| -> f32 {
            let (mut sum, mut n) = (0u32, 0u32);
            for y in (h / 10..h * 9 / 10).step_by(2) {
                for x in (w / 10..w * 9 / 10).step_by(2) {
                    let sx = ((x - w / 2 - dx) as f32 / k).round() as i32 + w / 2;
                    let sy = ((y - h / 2 - dy) as f32 / k).round() as i32 + h / 2;
                    if (0..w).contains(&sx) && (0..h).contains(&sy) {
                        sum += b[(y * w + x) as usize].abs_diff(a[(sy * w + sx) as usize]) as u32;
                        n += 1;
                    }
                }
            }
            sum as f32 / n.max(1) as f32
        };
        let stay = off(1.0, 0, 0);
        let mut best = (stay, 1.0, 0, 0);
        for k in (-20..=25).filter(|k| *k != 0).map(|k| 1.0 + k as f32 / 100.0) {
            for (dx, dy) in (-2..=2).flat_map(|y| (-2..=2).map(move |x| (x * 2, y * 2))) {
                let e = off(k, dx, dy);
                if e < best.0 { best = (e, k, dx, dy); }
            }
        }
        (stay >= 2.0 && best.0 < stay * 0.7).then_some(best.1)
    }

    /// One line for each shown picture: what happened since the one before.
    pub fn story(&self, area: [u32; 4], shown: &[f64]) -> String {
        let film = &self.film;
        let scale = (area[2] as f32 / film.w as f32, area[3] as f32 / film.h as f32);
        let mut out = String::new();
        for (k, t) in shown.iter().enumerate() {
            let i = film.on_show(*t);
            out += &format!("\n{:>3}  {t:.2} s", k + 1);
            if let Some(b) = self.blank.iter().find(|b| *t >= b.0 && *t < b.1) {
                out += &format!("  blank ({})", if b.2 == b.3 { color(b.2) } else { color(film.tint[i]) });
            }
            if k > 0 {
                let j = film.on_show(shown[k - 1]);
                let changed = change(&film.gray[j], &film.gray[i], film.w, CHANGED);
                if self.cuts.iter().any(|c| *c > j && *c <= i) {
                    out += "  new scene";
                } else if changed.share == 0.0 {
                    out += "  the same";
                } else if let Some((dx, dy)) = self.share_all(&film.gray[j], &film.gray[i]).then(|| self.slide(&film.gray[j], &film.gray[i])).flatten() {
                    out += &format!("  everything slides {}", way(dx as f32 * scale.0, dy as f32 * scale.1));
                } else if let Some(k) = self.share_all(&film.gray[j], &film.gray[i]).then(|| self.grow(&film.gray[j], &film.gray[i])).flatten() {
                    out += &format!("  everything {} by {:.0}%", if k > 1.0 { "grows" } else { "shrinks" }, (k - 1.0).abs() * 100.0);
                } else {
                    out += &format!("  {} changed, {}", portion(changed.share), self.place(area, changed.bounds));
                }
                if let (Some(a), Some(b)) = (self.things[j], self.things[i]) {
                    if self.same_thing(j, i) && !self.cuts.iter().any(|c| *c > j && *c <= i) {
                        let moved = ((b.x - a.x) * scale.0, (b.y - a.y) * scale.1);
                        if moved.0.hypot(moved.1) >= 0.5 * scale.0 {
                            out += &format!("; moved {}", way(moved.0, moved.1));
                        }
                    }
                }
            }
            if let Some(t) = self.things[i] {
                let (x, y) = self.true_place(area, t.x + 0.5, t.y + 0.5);
                out += &format!("; thing at {x:.0},{y:.0} ({:.0}x{:.0})", t.bounds[2] as f32 * scale.0, t.bounds[3] as f32 * scale.1);
            }
        }
        out
    }

    /// Where the largest moving thing turns round: (time, what it was at).
    pub fn turns(&self) -> Vec<(f64, &'static str, f32, f32)> {
        let mut out = Vec::new();
        for (axis, size, names) in [(0, self.film.w, ["leftmost", "rightmost"]), (1, self.film.h, ["highest", "lowest"])] {
            let least = (size as f32 * 0.04).max(1.5);
            // The furthest point so far, each way.
            let (mut low, mut high, mut going) = (None::<(f32, Thing)>, None::<(f32, Thing)>, 0);
            for (i, thing) in self.things.iter().enumerate() {
                let Some(t) = thing.filter(|_| i == 0 || self.same_thing(i - 1, i)) else {
                    (low, high, going) = (None, None, 0);
                    continue;
                };
                let v = if axis == 0 { t.x } else { t.y };
                if low.is_none_or(|l| v < l.0) { low = Some((v, t)); }
                if high.is_none_or(|h| v > h.0) { high = Some((v, t)); }
                let (Some(l), Some(h)) = (low, high) else { continue };
                if going >= 0 && h.0 - v > least {
                    if going > 0 { out.push((self.film.at[h.1.i], names[1], h.1.x, h.1.y)); }
                    (going, low) = (-1, Some((v, t)));
                } else if going <= 0 && v - l.0 > least {
                    if going < 0 { out.push((self.film.at[l.1.i], names[0], l.1.x, l.1.y)); }
                    (going, high) = (1, Some((v, t)));
                }
            }
        }
        out.sort_by(|a, b| a.0.total_cmp(&b.0));
        out
    }

    pub fn cut_times(&self) -> Vec<f64> {
        self.cuts.iter().map(|i| self.film.at[*i]).collect()
    }

    pub fn facts(&self, source: &Source) -> String {
        let film = &self.film;
        let cuts = self.cut_times();
        let mut out = String::new();
        if film.sparse {
            out += "This part is long, so only its key frames (seconds apart) were looked at: movement and short events are not measured. Give start and end around a moment to see it closely.\n";
        } else if !film.every {
            out += &format!("Looked at {:.1} of its {:.1} pictures a second; give start and end to see every one.\n", film.at.len() as f64 / (film.end - film.at[0]).max(0.001), source.sight.as_ref().map_or(0.0, |s| s.fps));
        }
        out += &if cuts.is_empty() { "Cuts: none, one scene.".to_string() } else { format!("Cuts: {}, new scenes at {} s.", cuts.len(), times(&cuts, 20)) };
        if !self.flashes.is_empty() {
            out += &format!("\nFlashes: {} s.", times(&self.flashes.iter().map(|i| film.at[*i]).collect::<Vec<_>>(), 12));
        }
        if !film.sparse {
            out += &if self.still.is_empty() { "\nNothing moves: never for half a second or more.".to_string() } else { format!("\nNothing moves: {}.", spans(&self.still)) };
        }
        out += &if self.blank.is_empty() { "\nBlank: never.".to_string() } else { format!("\nBlank: {}.", self.blank.iter().take(8).map(|b| format!("{:.2}–{:.2} s ({})", b.0, b.1, if color(b.2) == color(b.3) || b.2.iter().zip(b.3).all(|(p, q)| p.abs_diff(q) < 8) { color(b.2) } else { format!("{} to {}", color(b.2), color(b.3)) })).collect::<Vec<_>>().join(", ")) };
        if let (Some(f), Some(sight)) = (&self.fresh, &source.sight) {
            if f.rate < sight.fps * 0.85 || f.longest > f.usual * 2.5 {
                out += &format!("\nWhile it moves, {:.1} of {:.1} pictures a second are new: one every {:.0} ms as a rule, the longest wait {:.0} ms at {:.2} s.{}", f.rate, sight.fps, f.usual * 1000.0, f.longest * 1000.0, f.at, if f.longest > f.usual * 1.9 { " It does not move evenly: it stutters, or rests there." } else { "" });
            }
        }
        if let Some(r) = &self.repeat {
            out += &format!("\nA movement repeats: {} times, about every {:.2} s, in the same pose at {} s. Check the count in the pictures.", r.at.len(), r.every, times(&r.at, 30));
        }
        let turns = self.turns();
        if !turns.is_empty() {
            out += &format!("\nThe largest moving thing turns round {} times: {}{}.", turns.len(), turns.iter().take(16).map(|(t, name, x, y)| {
                let (x, y) = self.true_place(source.area, x + 0.5, y + 0.5);
                format!("{t:.2} s {name} ({x:.0},{y:.0})")
            }).collect::<Vec<_>>().join(", "), if turns.len() > 16 { " and more" } else { "" });
        }
        out
    }
}

fn way(dx: f32, dy: f32) -> String {
    let across = (dx.abs() >= 0.5).then(|| format!("{:.0} {}", dx.abs(), if dx > 0.0 { "right" } else { "left" }));
    let down = (dy.abs() >= 0.5).then(|| format!("{:.0} {}", dy.abs(), if dy > 0.0 { "down" } else { "up" }));
    match (across, down) {
        (Some(a), Some(d)) => format!("{a}, {d}"),
        (a, d) => a.or(d).unwrap_or_else(|| "a little".into()),
    }
}

pub(crate) fn portion(share: f32) -> String {
    let p = share * 100.0;
    if p < 0.1 { "under 0.1%".into() } else if p < 10.0 { format!("{p:.1}%") } else { format!("{p:.0}%") }
}

fn color(c: [u8; 3]) -> String {
    match c {
        [r, g, b] if r < 20 && g < 20 && b < 20 => "black".into(),
        [r, g, b] if r > 235 && g > 235 && b > 235 => "white".into(),
        [r, g, b] => format!("#{r:02x}{g:02x}{b:02x}"),
    }
}
