//! What moves in a window, in words: which color, how large, where and how
//! fast, out of a few pictures taken a moment apart. A model that reads this
//! can give its hands an order without looking closer first.

use crate::{eyes, Picture, Rect};

/// Neighbouring pixels of one patch differ by no more than this, all three
/// channels together.
const LIKE: u16 = 24;
/// A smaller patch is an edge or a speck.
const LEAST: usize = 12;
/// So little is no movement but the edge of something.
const STIRS: f64 = 1.5;

/// Pixels that touch and hardly differ.
#[derive(Clone, Copy, Debug)]
struct Patch {
    rect: Rect,
    n: usize,
    color: [u8; 3],
    /// Its middle, by its pixels.
    at: (f64, f64),
}

/// Something that moves, or stands there.
#[derive(Clone, Debug, PartialEq)]
pub struct Mover {
    pub rect: Rect,
    pub color: [u8; 3],
    pub n: usize,
    /// Pixels a second to the right and down; none where it has just come.
    pub speed: Option<(f64, f64)>,
    /// By which part of its size it grows in a second: it comes nearer.
    pub grow: f64,
}

/// What a few pictures of the same place tell.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Moves {
    pub movers: Vec<Mover>,
    pub still: Vec<Mover>,
    /// The whole view slides, in pixels a second.
    pub slides: Option<(f64, f64)>,
    /// What changes without going anywhere.
    pub stirs: Vec<Rect>,
}

fn apart(a: &[u8], b: &[u8]) -> u16 {
    a[0].abs_diff(b[0]) as u16 + a[1].abs_diff(b[1]) as u16 + a[2].abs_diff(b[2]) as u16
}

/// All patches of a place in a picture.
fn patches(p: &Picture, area: Rect) -> Vec<Patch> {
    struct Run {
        from: i32,
        to: i32,
    }
    #[derive(Clone, Copy)]
    struct Sum {
        rect: Rect,
        n: usize,
        /// Of the middle of its longest run, not mixed with its edges.
        color: [u8; 3],
        long: i32,
        at: (f64, f64),
    }
    fn root(of: &mut [u32], mut i: usize) -> usize {
        while of[i] as usize != i {
            of[i] = of[of[i] as usize];
            i = of[i] as usize;
        }
        i
    }
    let px = |x: i32, y: i32| {
        let at = (y as usize * p.w as usize + x as usize) * 3;
        &p.rgb[at..at + 3]
    };
    let mut of: Vec<u32> = Vec::new();
    let mut sums: Vec<Sum> = Vec::new();
    let mut above: Vec<Run> = Vec::new();
    let mut above_from = 0;
    for y in area.y..area.y + area.h {
        let from = sums.len();
        let mut runs: Vec<Run> = Vec::new();
        let mut x = area.x;
        while x < area.x + area.w {
            let first = x;
            loop {
                x += 1;
                if x >= area.x + area.w || apart(px(x - 1, y), px(x, y)) > LIKE {
                    break;
                }
            }
            let n = (x - first) as usize;
            of.push(sums.len() as u32);
            let c = px((first + x) / 2, y);
            sums.push(Sum { rect: Rect::new(first, y, x - first, 1), n, color: [c[0], c[1], c[2]], long: x - first, at: ((first + x) as f64 / 2.0 * n as f64, (y as f64 + 0.5) * n as f64) });
            runs.push(Run { from: first, to: x });
        }
        // Both rows are sorted, so one pass finds all that touch.
        let (mut a, mut b) = (0, 0);
        while a < above.len() && b < runs.len() {
            let (l, r) = (above[a].from.max(runs[b].from), above[a].to.min(runs[b].to));
            if l < r {
                let x = (l + r) / 2;
                if apart(px(x, y - 1), px(x, y)) <= LIKE {
                    let (i, j) = (root(&mut of, above_from + a), root(&mut of, from + b));
                    of[i.max(j)] = i.min(j) as u32;
                }
            }
            if above[a].to < runs[b].to { a += 1 } else { b += 1 }
        }
        (above, above_from) = (runs, from);
    }
    for i in (0..sums.len()).rev() {
        let r = root(&mut of, i);
        if r != i {
            let s = sums[i];
            let t = &mut sums[r];
            t.rect = t.rect.join(&s.rect);
            t.n += s.n;
            if s.long > t.long {
                (t.color, t.long) = (s.color, s.long);
            }
            t.at = (t.at.0 + s.at.0, t.at.1 + s.at.1);
        }
    }
    let whole = |i: &usize| of[*i] as usize == *i && sums[*i].n >= LEAST;
    (0..sums.len()).filter(whole).map(|i| sums[i]).map(|s| Patch { rect: s.rect, n: s.n, color: s.color, at: (s.at.0 / s.n as f64, s.at.1 / s.n as f64) }).collect()
}

/// The steady speed that fits these places best, each with its time.
fn slope(line: &[(f64, f64, f64)]) -> (f64, f64) {
    let n = line.len().max(1) as f64;
    let mid = line.iter().fold((0.0, 0.0, 0.0), |a, p| (a.0 + p.0 / n, a.1 + p.1 / n, a.2 + p.2 / n));
    let sum = line.iter().fold((0.0, 0.0, 0.0), |a, p| {
        let t = p.0 - mid.0;
        (a.0 + t * t, a.1 + t * (p.1 - mid.1), a.2 + t * (p.2 - mid.2))
    });
    if sum.0 > 0.0 { (sum.1 / sum.0, sum.2 / sum.0) } else { (0.0, 0.0) }
}

/// Whether two patches may be the same thing a moment apart.
fn same(a: &Patch, b: &Patch) -> bool {
    apart(&a.color, &b.color) < 60 && a.n * 2 >= b.n && b.n * 2 >= a.n
}

/// By which part of its size it grew in a second, if it did so in width and
/// height alike: what comes out from behind another, or in at the edge, grows
/// in one of them. By the size it had, one that comes at an even pace is here
/// after 1 / this.
pub fn grown(a: (i32, i32), b: (i32, i32), time: f64) -> f64 {
    let (w, h) = ((b.0 - a.0) as f64 / a.0.max(1) as f64, (b.1 - a.1) as f64 / a.1.max(1) as f64);
    let sure = (b.0 - a.0).abs().min((b.1 - a.1).abs()) >= 2 && w * h > 0.0 && w.abs().min(h.abs()) * 2.5 > w.abs().max(h.abs());
    if sure { (w + h) / 2.0 / time.max(0.001) } else { 0.0 }
}

/// Tell what happens in `area` of these pictures, each with its time in
/// seconds. They are of one size; the last is how it is now.
pub fn seen(frames: &[(f64, &Picture)], area: Rect) -> Moves {
    let mut out = Moves::default();
    let [first, .., last] = frames else { return out };
    let area = area.meet(&Rect::new(0, 0, last.1.w as i32, last.1.h as i32));
    if area.empty() || frames.iter().any(|f| (f.1.w, f.1.h) != (last.1.w, last.1.h)) {
        return out;
    }
    // Where anything changed at all.
    let mut stirred: Vec<Rect> = Vec::new();
    for pair in frames.windows(2) {
        stirred.extend(eyes::moving(pair[0].1, pair[1].1, area, 3, 4).iter().map(|f| f.rect));
    }
    if stirred.is_empty() {
        return out;
    }
    let touched = |r: &Rect| stirred.iter().any(|s| !s.meet(r).empty());
    let time = (last.0 - first.0).max(0.001);
    // The ground everything stands on is no thing.
    let ground = |p: &Patch| p.n as i64 * 5 > area.area() || p.rect.area() * 5 > area.area() * 3;
    let (now, things) = (last.0, patches(last.1, area).into_iter().filter(|p| !ground(p)).collect::<Vec<_>>());
    // Earlier only what has to do with a change counts.
    let near = things.iter().map(|p| p.rect).filter(touched).chain(stirred.iter().copied()).fold(Rect::default(), |a, r| a.join(&r));
    let near = Rect::new(near.x - 24, near.y - 24, near.w + 48, near.h + 48).meet(&area);
    let before: Vec<(f64, Vec<Patch>)> = std::thread::scope(|s| {
        let all: Vec<_> = frames[..frames.len() - 1].iter().map(|(t, p)| (*t, s.spawn(move || patches(p, near)))).collect();
        all.into_iter().map(|(t, p)| (t, p.join().unwrap_or_default())).collect()
    });
    let far = area.w.max(area.h) as f64 * 0.35;
    let mut parts: Vec<Mover> = Vec::new();
    let mut resting: Vec<&Patch> = Vec::new();
    for thing in &things {
        if !touched(&thing.rect) {
            resting.push(thing);
            continue;
        }
        // Back from picture to picture: where it would have been, going on as
        // it did since.
        let (mut at, mut t, mut speed) = (*thing, now, None::<(f64, f64)>);
        let mut line = vec![(now, thing.at.0, thing.at.1)];
        for (then, patches) in before.iter().rev() {
            let (vx, vy) = speed.unwrap_or_default();
            let there = (at.at.0 - vx * (t - then), at.at.1 - vy * (t - then));
            let off = |p: &Patch| (p.at.0 - there.0).hypot(p.at.1 - there.1);
            let near = patches.iter().filter(|p| same(p, thing)).min_by(|a, b| off(a).total_cmp(&off(b)));
            let Some(p) = near.filter(|p| off(p) < if speed.is_some() { 24.0 + (vx.hypot(vy) * (t - then) * 0.5) } else { far }) else { break };
            (at, t) = (*p, *then);
            line.push((t, p.at.0, p.at.1));
            speed = Some(slope(&line));
        }
        let went = (thing.at.0 - at.at.0).hypot(thing.at.1 - at.at.1);
        // Something that lies half behind another has moved only one edge.
        let (a, b) = (at.rect, thing.rect);
        let edges = |a: i32, long: i32, b: i32, wide: i32| (b - a) * (b + wide - a - long) > 0;
        let whole = edges(a.x, a.w, b.x, b.w) || edges(a.y, a.h, b.y, b.h);
        let grow = grown((a.w, a.h), (b.w, b.h), now - t);
        if line.len() == 1 {
            parts.push(Mover { rect: thing.rect, color: thing.color, n: thing.n, speed: None, grow: 0.0 });
        } else if went >= STIRS && !whole && grow == 0.0 {
            continue;
        } else if went >= STIRS || grow != 0.0 {
            parts.push(Mover { rect: thing.rect, color: thing.color, n: thing.n, speed, grow });
        } else {
            resting.push(thing);
        }
    }
    // What goes with the whole view does not move by itself. It is the view
    // only if most of what is there goes with it.
    let slid = eyes::shift(first.1, last.1, area);
    if slid != (0, 0) {
        let (x, y) = (slid.0 as f64 / time, slid.1 as f64 / time);
        let with = |m: &Mover| m.speed.is_some_and(|(a, b)| (a - x).hypot(b - y) <= 0.2 * x.hypot(y) + 10.0);
        let n = parts.iter().filter(|m| with(m)).count();
        if n >= 4 && n * 5 >= (parts.len() + resting.len()) * 3 || parts.is_empty() && resting.len() < 3 {
            parts.retain(|m| !with(m));
            out.slides = Some((x, y));
        }
    }
    out.movers = joined(parts);
    let known: Vec<Rect> = out.movers.iter().map(|m| m.rect).collect();
    // Where something was a moment ago the ground shows again: that belongs to
    // it and is no change of its own.
    let mut stirs: Vec<Rect> = Vec::new();
    for r in &stirred {
        let owned = known.iter().zip(&out.movers).any(|(k, m)| {
            let (vx, vy) = m.speed.unwrap_or_default();
            let back = Rect::new(k.x - (vx * time) as i32, k.y - (vy * time) as i32, k.w, k.h);
            let way = k.join(&back);
            !Rect::new(way.x - 6, way.y - 6, way.w + 12, way.h + 12).meet(r).empty()
        });
        if owned {
            continue;
        }
        match stirs.iter_mut().find(|s| !Rect::new(s.x - 8, s.y - 8, s.w + 16, s.h + 16).meet(r).empty()) {
            Some(s) => *s = s.join(r),
            None => stirs.push(*r),
        }
    }
    stirs.sort_by_key(|r| std::cmp::Reverse(r.area()));
    out.stirs = stirs;
    // Letters and patterns are many of one color; a thing to act with is not.
    let many = |p: &&Patch| resting.iter().filter(|o| apart(&o.color, &p.color) < 30).count() > 4;
    let solid = |p: &&Patch| p.n >= 60 && p.rect.w >= 4 && p.rect.h >= 4 && p.n as i64 * 20 >= p.rect.area() * 11 && p.n as i64 * 25 < area.area();
    let mut still: Vec<Mover> = resting.iter().copied().filter(solid).filter(|p| !many(p)).map(|p| Mover { rect: p.rect, color: p.color, n: p.n, speed: Some((0.0, 0.0)), grow: 0.0 }).collect();
    still.sort_by_key(|m| std::cmp::Reverse(m.n));
    still.truncate(6);
    out.still = still;
    out
}

/// Parts that touch and go the same way are one thing, in the color of its
/// largest part.
fn joined(mut parts: Vec<Mover>) -> Vec<Mover> {
    parts.sort_by_key(|m| std::cmp::Reverse(m.n));
    parts.truncate(300);
    let mut out: Vec<Mover> = Vec::new();
    for part in parts {
        let grown = Rect::new(part.rect.x - 3, part.rect.y - 3, part.rect.w + 6, part.rect.h + 6);
        let with = |o: &Mover| match (o.speed, part.speed) {
            (Some(a), Some(b)) => (a.0 - b.0).hypot(a.1 - b.1) < (0.15 * a.0.hypot(a.1)).max(25.0),
            // A part that turned up just now belongs to what it lies in.
            _ => true,
        };
        match out.iter_mut().find(|o| !o.rect.meet(&grown).empty() && with(o)) {
            Some(o) => (o.rect, o.n) = (o.rect.join(&part.rect), o.n + part.n),
            None => out.push(part),
        }
    }
    out
}

fn shape(m: &Mover) -> &'static str {
    let (w, h) = (m.rect.w.max(1) as f64, m.rect.h.max(1) as f64);
    let full = m.n as f64 / (w * h);
    let long = w.max(h) / w.min(h);
    match () {
        _ if full > 0.68 && full < 0.88 && long < 1.3 && w.min(h) >= 5.0 => "round",
        _ if full >= 0.88 && long >= 3.0 => "bar",
        _ if full >= 0.88 => "box",
        _ => "shape",
    }
}

fn way((vx, vy): (f64, f64)) -> String {
    let one = |v: f64, less: &str, more: &str| (v.abs() >= 8.0).then(|| format!("{} {:.0}/s", if v < 0.0 { less } else { more }, v.abs()));
    let all: Vec<String> = [one(vy, "up", "down"), one(vx, "left", "right")].into_iter().flatten().collect();
    if all.is_empty() { "slowly".into() } else { all.join(" ") }
}

/// In words, how it grows or shrinks.
pub fn growing(grow: f64) -> String {
    match (grow.abs() * 100.0).round() {
        by if by < 5.0 => String::new(),
        by => format!(" {} {by:.0}%/s", if grow > 0.0 { "growing" } else { "shrinking" }),
    }
}

/// Of each color and shape one entry, with all its places.
fn listed(all: &[Mover], most: usize) -> String {
    let mut kinds: Vec<Vec<&Mover>> = Vec::new();
    for m in all {
        let like = |o: &Mover| apart(&o.color, &m.color) < 40 && shape(o) == shape(m) && o.n < m.n * 2 + 20 && m.n < o.n * 2 + 20;
        match kinds.iter_mut().find(|k| like(k[0])) {
            Some(k) => k.push(m),
            None => kinds.push(vec![m]),
        }
    }
    let said = kinds.iter().take(most).map(|k| {
        let m = k[0];
        let [r, g, b] = m.color;
        let places: Vec<String> = k.iter().take(4).map(|m| {
            let (x, y) = m.rect.center();
            let how = match m.speed {
                None => ", just there".into(),
                Some((0.0, 0.0)) => String::new(),
                Some(s) if m.grow != 0.0 && s.0.hypot(s.1) < 8.0 => String::new(),
                Some(s) => format!(" {}", way(s)),
            };
            format!("at ({x},{y}){how}{}", growing(m.grow))
        }).collect();
        let more = if k.len() > 4 { format!(" and {} more", k.len() - 4) } else { String::new() };
        format!("{} #{r:02x}{g:02x}{b:02x} {}x{} {}{more}", shape(m), m.rect.w, m.rect.h, places.join(", "))
    });
    let mut out = said.collect::<Vec<_>>().join("; ");
    if kinds.len() > most {
        out.push_str(&format!("; {} other kinds", kinds.len() - most));
    }
    out
}

impl Moves {
    /// Whether it is worth a word: a caret that blinks is not.
    pub fn any(&self) -> bool {
        !self.movers.is_empty() || self.slides.is_some() || self.stirs.iter().any(|r| r.area() > 1_600)
    }

    /// Of what moves only that which lies at none of these places, all of it
    /// said so much further right and down.
    pub fn others(mut self, named: &[Rect], by: (i32, i32)) -> String {
        self.movers.retain(|m| m.speed.is_some() && named.iter().all(|r| Rect::new(r.x - 8, r.y - 8, r.w + 16, r.h + 16).meet(&m.rect).empty()));
        for m in &mut self.movers {
            (m.rect.x, m.rect.y) = (m.rect.x + by.0, m.rect.y + by.1);
        }
        if self.movers.is_empty() { String::new() } else { format!("Moving as well, without a name in your order: {}.\n", listed(&self.movers, 6)) }
    }

    /// The facts, for the model to judge. Empty where nothing moves.
    pub fn said(&self) -> String {
        if !self.any() {
            return String::new();
        }
        let mut out = Vec::new();
        if let Some(s) = self.slides {
            out.push(format!("The whole view slides {}.", way(s)));
        }
        if !self.movers.is_empty() {
            out.push(format!("Moving (middle, pixels a second): {}.", listed(&self.movers, 8)));
        }
        let stirs: Vec<String> = self.stirs.iter().filter(|r| r.area() > 60).take(3).map(|r| format!("[{},{},{},{}]", r.x, r.y, r.w, r.h)).collect();
        if !stirs.is_empty() {
            out.push(format!("Changing in place: {}.", stirs.join(" ")));
        }
        if !self.still.is_empty() && !self.movers.is_empty() {
            out.push(format!("Still so far: {}.", listed(&self.still, 6)));
        }
        out.join(" ") + "\n"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paint(p: &mut Picture, r: Rect, c: [u8; 3]) {
        for y in r.y.max(0)..(r.y + r.h).min(p.h as i32) {
            for x in r.x.max(0)..(r.x + r.w).min(p.w as i32) {
                let at = (y as usize * p.w as usize + x as usize) * 3;
                p.rgb[at..at + 3].copy_from_slice(&c);
            }
        }
    }

    /// A disc with a soft edge, as programs draw it.
    fn disc(p: &mut Picture, x: f64, y: f64, r: f64, c: [u8; 3]) {
        for py in 0..p.h as i32 {
            for px in 0..p.w as i32 {
                let part = (r + 0.5 - (px as f64 + 0.5 - x).hypot(py as f64 + 0.5 - y)).clamp(0.0, 1.0);
                if part > 0.0 {
                    let at = (py as usize * p.w as usize + px as usize) * 3;
                    (0..3).for_each(|i| p.rgb[at + i] = (p.rgb[at + i] as f64 * (1.0 - part) + c[i] as f64 * part) as u8);
                }
            }
        }
    }

    /// The game the field test plays, at a time.
    fn game(t: f64) -> Picture {
        let mut p = Picture::new(600, 460);
        paint(&mut p, Rect::new(0, 0, 600, 460), [13, 33, 48]);
        disc(&mut p, 312.0, 40.0 + 170.0 * t, 12.0, [255, 140, 26]);
        disc(&mut p, 100.0, 140.0 + 170.0 * t, 12.0, [135, 135, 153]);
        paint(&mut p, Rect::new(260, 420, 80, 14), [25, 199, 176]);
        p
    }

    fn of(times: &[f64], draw: impl Fn(f64) -> Picture) -> Moves {
        let all: Vec<(f64, Picture)> = times.iter().map(|t| (*t, draw(*t))).collect();
        let area = Rect::new(0, 0, all[0].1.w as i32, all[0].1.h as i32);
        seen(&all.iter().map(|(t, p)| (*t, p)).collect::<Vec<_>>(), area)
    }

    #[test]
    fn what_moves_is_told_with_color_size_place_and_speed() {
        let m = of(&[0.0, 0.05, 0.11, 0.2], game);
        assert_eq!((m.movers.len(), m.still.len(), m.slides), (2, 1, None), "{m:?}");
        for o in &m.movers {
            let (vx, vy) = o.speed.unwrap();
            assert!(vx.abs() < 6.0 && (vy - 170.0).abs() < 8.0, "{o:?}");
        }
        let said = m.said();
        println!("{said}");
        assert!(said.contains("round #ff8c1a") && said.contains("at (312,74) down") && said.contains("round #878799") && said.contains("Still so far: bar #19c7b0 80x14 at (300,427)"), "{said}");
        assert!(!said.contains("Changing in place"), "{said}");
    }

    #[test]
    fn what_an_order_has_no_name_for_is_told() {
        let m = of(&[0.0, 0.05, 0.1], game);
        let fish = m.movers.iter().find(|m| m.color[0] == 255).unwrap().rect;
        let said = m.clone().others(&[fish], (200, 100));
        assert!(said.contains("round #878799") && said.contains("at (300,2") && !said.contains("#ff8c1a"), "{said}");
        let all: Vec<Rect> = m.movers.iter().map(|m| m.rect).collect();
        assert!(m.others(&all, (0, 0)).is_empty());
    }

    /// What comes straight on goes nowhere and yet is the one to mind.
    #[test]
    fn what_comes_nearer_grows() {
        let m = of(&[0.0, 0.05, 0.1, 0.16], |t| {
            let mut p = Picture::new(600, 460);
            disc(&mut p, 300.0, 200.0, 40.0 / (1.0 - t), [255, 140, 26]);
            p
        });
        let said = m.said();
        // Here in a second: it grows by its size in that time.
        assert!(m.movers.len() == 1 && (0.9..1.5).contains(&m.movers[0].grow) && said.contains("at (300,200) growing 1"), "{said} {m:?}");
    }

    /// A ball that passes over the catcher does not move it.
    #[test]
    fn what_is_half_hidden_does_not_move() {
        let m = of(&[2.10, 2.16, 2.22, 2.28], |t| {
            let mut p = Picture::new(600, 460);
            paint(&mut p, Rect::new(260, 420, 80, 14), [25, 199, 176]);
            disc(&mut p, 262.0, 40.0 + 170.0 * t, 12.0, [255, 140, 26]);
            p
        });
        assert!(m.movers.iter().all(|m| m.color[0] == 255), "{m:?}");
    }

    #[test]
    fn a_picture_at_rest_and_a_caret_are_no_movement() {
        assert_eq!(of(&[0.0, 0.1, 0.2], |_| game(1.0)), Moves::default());
        let caret = of(&[0.0, 0.1, 0.2], |t| {
            let mut p = game(1.0);
            if t > 0.05 {
                paint(&mut p, Rect::new(40, 300, 2, 18), [255; 3]);
            }
            p
        });
        assert!(!caret.any() && caret.said().is_empty(), "{caret:?}");
    }

    /// A figure of several colors is one thing, and what it stands on is none.
    #[test]
    fn parts_that_go_together_are_one_thing() {
        let m = of(&[0.0, 0.06, 0.12, 0.18], |t| {
            let mut p = Picture::new(400, 300);
            paint(&mut p, Rect::new(0, 0, 400, 300), [240, 240, 235]);
            let x = 50 + (200.0 * t) as i32;
            paint(&mut p, Rect::new(x, 100, 30, 40), [200, 30, 30]);
            paint(&mut p, Rect::new(x + 5, 80, 20, 20), [250, 200, 160]);
            paint(&mut p, Rect::new(x + 5, 140, 20, 24), [30, 30, 200]);
            p
        });
        assert_eq!(m.movers.len(), 1, "{m:?}");
        assert_eq!((m.movers[0].rect, m.movers[0].color), (Rect::new(86, 80, 30, 84), [200, 30, 30]));
        assert!((m.movers[0].speed.unwrap().0 - 200.0).abs() < 12.0, "{m:?}");
    }

    #[test]
    fn a_view_that_slides_is_told_as_one() {
        let m = of(&[0.0, 0.1], |t| {
            let mut p = Picture::new(320, 200);
            for i in 0..60 {
                let (x, y) = ((i * 73 + 11) % 420 - (t * 100.0) as i32, (i * 37) % 190);
                paint(&mut p, Rect::new(x, y, 9 + i % 7, 6 + i % 5), [(60 + i * 3) as u8, (200 - i * 2) as u8, 90]);
            }
            p
        });
        assert!(m.slides.is_some_and(|(x, y)| (x + 100.0).abs() < 12.0 && y == 0.0) && m.said().starts_with("The whole view slides left 100/s"), "{}", m.said());
    }
}
