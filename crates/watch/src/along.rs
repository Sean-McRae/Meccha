//! Watching as it happens. Pictures come one after the other; an [`Eye`]
//! knows within a few thousandths of a second what moves in them, a
//! [`Pace`] says when that is worth a look, and a [`leaf`] shows the moment
//! as one sheet of small pictures with their times, for a model that takes
//! only stills. Nothing here judges what is seen.
//!
//! Times are seconds since the watching began.

use crate::sheet;
use image::{imageops, Rgb, RgbImage};
use std::collections::VecDeque;

/// Cells across a picture.
const ACROSS: usize = 80;
/// What moves is told by the picture so long before.
const BEFORE: f64 = 0.09;
/// Less of the picture than this is the noise of a camera.
const NOISE: f32 = 0.003;
/// Gray levels a cell differs by where something else is shown.
const OTHER: f32 = 12.0;
/// So much of the picture is another one: a new scene.
const SCENE: f32 = 0.5;
/// A pause in a movement that is still the same movement.
const PAUSE: f64 = 0.6;
/// How long back it is known what moved.
const KNOWN: f64 = 15.0;

/// A time as people read it: `1:02.5`.
pub fn clock(at: f64) -> String {
    let tenths = (at.max(0.0) * 10.0).round() as u64;
    format!("{}:{:02}.{}", tenths / 600, tenths / 10 % 60, tenths % 10)
}

/// A picture as a grid of gray levels, its general brightness taken out: a
/// lamp that flickers moves nothing.
#[derive(Clone)]
struct Cells {
    at: f64,
    gray: Vec<f32>,
    cols: usize,
    rows: usize,
}

impl Cells {
    fn of(at: f64, image: &RgbImage) -> Cells {
        let (w, h) = (image.width() as usize, image.height() as usize);
        if w == 0 || h == 0 {
            return Cells { at, gray: vec![0.0], cols: 1, rows: 1 };
        }
        let cols = w.min(ACROSS);
        let rows = (h * cols / w).clamp(1, h.min(4 * ACROSS));
        let column: Vec<usize> = (0..w).map(|x| x * cols / w).collect();
        let (mut sum, mut count) = (vec![0u32; cols * rows], vec![0u32; cols * rows]);
        for (y, line) in image.as_raw().chunks_exact(w * 3).enumerate() {
            let row = y * rows / h * cols;
            for (x, p) in line.chunks_exact(3).enumerate() {
                let cell = row + column[x];
                sum[cell] += u32::from(p[0]) + 2 * u32::from(p[1]) + u32::from(p[2]);
                count[cell] += 1;
            }
        }
        let mut gray: Vec<f32> = sum.iter().zip(&count).map(|(s, n)| *s as f32 / (4 * n.max(&1)) as f32).collect();
        let mut sorted = gray.clone();
        let middle = sorted.len() / 2;
        let usual = *sorted.select_nth_unstable_by(middle, f32::total_cmp).1;
        gray.iter_mut().for_each(|g| *g -= usual);
        Cells { at, gray, cols, rows }
    }

    fn same_size(&self, other: &Cells) -> bool {
        (self.cols, self.rows) == (other.cols, other.rows)
    }

    /// How much of the picture shows something else.
    fn unlike(&self, other: &Cells) -> f32 {
        if !self.same_size(other) {
            return 1.0;
        }
        let other = self.gray.iter().zip(&other.gray).filter(|(a, b)| (*a - *b).abs() > OTHER).count();
        other as f32 / self.gray.len() as f32
    }
}

/// What moved at one moment. Places are shares of the picture.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Motion {
    pub at: f64,
    /// How much of the picture; 0 where nothing moves.
    pub share: f32,
    pub middle: (f32, f32),
    /// Left, top, right, bottom.
    pub area: [f32; 4],
    /// Another picture altogether.
    pub cut: bool,
}

/// How a picture looked, to ask later whether it still does.
#[derive(Clone)]
pub struct Mark(Cells);

/// Sees every picture. Each cell is held against itself a tenth of a second
/// ago and knows its own usual unrest.
#[derive(Default)]
pub struct Eye {
    old: VecDeque<Cells>,
    unrest: Vec<f32>,
    track: VecDeque<Motion>,
    began: Option<f64>,
    /// When the movement of now, or the last one, began, and when something
    /// last moved.
    stir: Option<f64>,
    moved: Option<f64>,
    /// When the scene of now and the one before it began.
    scene: f64,
    last_scene: f64,
}

impl Eye {
    pub fn see(&mut self, at: f64, image: &RgbImage) -> Motion {
        let now = Cells::of(at, image);
        let first = self.began.is_none();
        if first {
            self.began = Some(at);
            (self.scene, self.last_scene) = (at, at);
        }
        let resized = self.old.back().is_some_and(|o| !o.same_size(&now));
        let before = self.old.iter().rev().find(|o| at - o.at >= BEFORE);
        let cut = resized || before.is_some_and(|b| at - self.scene > 0.3 && now.unlike(b) > SCENE);
        let mut motion = Motion { at, cut, ..Motion::default() };
        if cut {
            (self.last_scene, self.scene) = (self.scene, at);
            motion = Motion { share: 1.0, middle: (0.5, 0.5), area: [0.0, 0.0, 1.0, 1.0], ..motion };
            self.old.clear();
            if resized {
                self.unrest.clear();
            }
        } else if let Some(before) = before {
            let change: Vec<f32> = now.gray.iter().zip(&before.gray).map(|(a, b)| (a - b).abs()).collect();
            motion = self.moves(motion, &change, now.cols, now.rows);
        }
        if motion.share > 0.0 {
            if self.moved.is_none_or(|m| at - m > PAUSE) || cut {
                self.stir = Some(at);
            }
            self.moved = Some(at);
        }
        self.track.push_back(motion);
        while self.track.front().is_some_and(|m| at - m.at > KNOWN) {
            self.track.pop_front();
        }
        self.old.push_back(now);
        // One that is old enough stays, however slowly the pictures come.
        while self.old.len() > 2 && at - self.old[1].at >= BEFORE {
            self.old.pop_front();
        }
        motion
    }

    fn moves(&mut self, mut motion: Motion, change: &[f32], cols: usize, rows: usize) -> Motion {
        if self.unrest.len() != change.len() {
            self.unrest = vec![1.0; change.len()];
        }
        let hot: Vec<bool> = change.iter().zip(&self.unrest).map(|(c, u)| *c > (4.0 * u).max(6.0)).collect();
        for (unrest, change) in self.unrest.iter_mut().zip(change) {
            *unrest = (*unrest + 0.05 * (change.min(3.0 * *unrest) - *unrest)).max(0.4);
        }
        let (mut count, mut weight, mut x_sum, mut y_sum) = (0usize, 0.0f32, 0.0f32, 0.0f32);
        let (mut left, mut top, mut right, mut bottom) = (cols, rows, 0, 0);
        for y in 0..rows {
            for x in 0..cols {
                // A cell alone is noise.
                let near = |y: usize, x: usize| (y.saturating_sub(1)..(y + 2).min(rows)).flat_map(|b| (x.saturating_sub(1)..(x + 2).min(cols)).map(move |a| b * cols + a)).filter(|i| hot[*i]).count();
                if !hot[y * cols + x] || near(y, x) < 4 {
                    continue;
                }
                let w = change[y * cols + x];
                count += 1;
                weight += w;
                x_sum += w * (x as f32 + 0.5);
                y_sum += w * (y as f32 + 0.5);
                (left, top, right, bottom) = (left.min(x), top.min(y), right.max(x + 1), bottom.max(y + 1));
            }
        }
        let share = count as f32 / (cols * rows) as f32;
        if share >= NOISE {
            let (w, h) = (cols as f32, rows as f32);
            motion.share = share;
            motion.middle = (x_sum / weight / w, y_sum / weight / h);
            motion.area = [left as f32 / w, top as f32 / h, right as f32 / w, bottom as f32 / h];
        }
        motion
    }

    /// How long nothing has moved.
    pub fn still_for(&self, now: f64) -> f64 {
        self.moved.or(self.began).map_or(0.0, |m| (now - m).max(0.0))
    }

    /// When the scene of now began.
    pub fn scene(&self) -> f64 {
        self.scene
    }

    pub fn mark(&self) -> Option<Mark> {
        self.old.back().cloned().map(Mark)
    }

    /// Whether another picture is shown than at `mark`: not somebody who has
    /// moved, but a scene that is over.
    pub fn another_since(&self, mark: &Mark) -> bool {
        self.old.back().is_some_and(|now| now.unlike(&mark.0) > SCENE)
    }

    /// Where something moved between two times.
    pub fn area(&self, from: f64, to: f64) -> Option<[f32; 4]> {
        self.within(from, to).map(|m| m.area).reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])])
    }

    fn within(&self, from: f64, to: f64) -> impl Iterator<Item = &Motion> {
        self.track.iter().filter(move |m| m.at >= from && m.at <= to && m.share > 0.0)
    }

    /// What is certain of the time between two moments, in words.
    pub fn words(&self, from: f64, to: f64) -> String {
        if let Some(cut) = self.track.iter().rev().find(|m| m.cut && m.at >= from && m.at <= to) {
            return format!("the whole picture changed at once at {}: a new scene", clock(cut.at));
        }
        let moved: Vec<&Motion> = self.within(from, to).collect();
        let Some(last) = moved.last() else {
            let since = self.moved.filter(|m| *m <= to).or(self.began).unwrap_or(from);
            return format!("nothing has moved for {:.1} s", (to - since).max(0.0));
        };
        let mut shares: Vec<f32> = moved.iter().map(|m| m.share).collect();
        shares.sort_by(f32::total_cmp);
        let share = shares[shares.len() / 2];
        let place = |v: f32, names: [&'static str; 3]| names[((v * 3.0) as usize).min(2)];
        let place = [place(last.middle.1, ["at the top", "in the middle", "at the bottom"]), place(last.middle.0, ["left", "", "right"])].join(" ");
        let mut out = if share > 0.35 { "much moves all over the picture".to_string() } else { format!("about {:.0} % of the picture moved for {:.1} s, last {}", (share * 100.0).max(1.0), last.at - moved[0].at + BEFORE, place.trim_end()) };
        out += &match to - last.at {
            rest if rest > 0.25 => format!("; nothing has moved for {rest:.1} s since"),
            _ => "; it still moves".to_string(),
        };
        out
    }
}

/// The last pictures, small: only in memory, and only for seconds.
#[derive(Default)]
pub struct Reel {
    kept: VecDeque<(f64, RgbImage)>,
}

impl Reel {
    /// Width of what is kept, and how close together the pictures are.
    const WIDE: u32 = 480;
    const APART: f64 = 0.08;
    /// The longest moment a sheet shows.
    pub const LONGEST: f64 = 6.0;

    pub fn keep(&mut self, at: f64, image: &RgbImage) {
        if self.kept.back().is_some_and(|(last, _)| at - last < Self::APART) {
            return;
        }
        self.kept.push_back((at, smaller(image, Self::WIDE)));
        while self.kept.front().is_some_and(|(t, _)| at - t > Self::LONGEST + 1.0) {
            self.kept.pop_front();
        }
    }

    /// At most `most` of them, evenly over the time, the newest always.
    pub fn pick(&self, from: f64, to: f64, most: usize) -> Vec<(f64, &RgbImage)> {
        let within: Vec<&(f64, RgbImage)> = self.kept.iter().filter(|(t, _)| *t <= to + 1e-6).collect();
        let Some(last) = within.last() else { return Vec::new() };
        let from = from.min(last.0);
        let steps = most.max(2) - 1;
        let mut out: Vec<(f64, &RgbImage)> = Vec::new();
        for k in 0..=steps {
            let at = from + (last.0 - from) * k as f64 / steps as f64;
            let Some(near) = within.iter().min_by(|a, b| (a.0 - at).abs().total_cmp(&(b.0 - at).abs())) else { continue };
            if out.last().is_none_or(|o| near.0 > o.0) {
                out.push((near.0, &near.1));
            }
        }
        out
    }

    pub fn clear(&mut self) {
        self.kept.clear();
    }
}

fn smaller(image: &RgbImage, wide: u32) -> RgbImage {
    let (w, h) = image.dimensions();
    if w <= wide || h == 0 {
        return image.clone();
    }
    imageops::thumbnail(image, wide, (u64::from(h) * u64::from(wide) / u64::from(w)).max(1) as u32)
}

/// One sheet for one look.
#[derive(Clone, Debug)]
pub struct Leaf {
    pub jpeg: Vec<u8>,
    pub w: u32,
    pub h: u32,
}

/// Pictures in the order they came, row by row, each with its time. With
/// `near`, the part that moved: the first and the last picture whole at the
/// left, and beside them that part of each, larger.
pub fn leaf(frames: &[(f64, &RgbImage)], wide: u32, near: Option<[f32; 4]>) -> Result<Leaf, String> {
    let (Some(first), Some(last)) = (frames.first(), frames.last()) else { return Err("There is no picture.".into()) };
    let (w, h) = first.1.dimensions();
    let wide = wide.clamp(80, 640);
    let high = ((f64::from(h) * f64::from(wide) / f64::from(w.max(1))).round() as u32).clamp(40, 1_200);
    let whole = |image: &RgbImage| imageops::resize(image, wide, high, imageops::FilterType::Triangle);
    let mut cells: Vec<(f64, RgbImage)> = Vec::new();
    let columns;
    match near.map(|area| part(area, w, h)).filter(|p| p[2] * 10 < w * 8) {
        Some([x, y, cw, ch]) => {
            let close = |image: &RgbImage| whole(&imageops::crop_imm(image, x.min(image.width() - 1), y.min(image.height() - 1), cw, ch).to_image());
            let half = frames.len().div_ceil(2);
            for (side, part) in [(first, &frames[..half]), (last, &frames[half..])] {
                cells.push((side.0, whole(side.1)));
                cells.extend(part.iter().map(|(at, image)| (*at, close(image))));
            }
            columns = half as u32 + 1;
        }
        None => {
            cells.extend(frames.iter().map(|(at, image)| (*at, whole(image))));
            columns = (frames.len() as u32).min(3);
        }
    }
    let rows = (cells.len() as u32).div_ceil(columns);
    let mut out = RgbImage::from_pixel(columns * wide, rows * high, Rgb([0, 0, 0]));
    for (i, (at, image)) in cells.iter().enumerate() {
        let (x, y) = (i as u32 % columns * wide, i as u32 / columns * high);
        imageops::replace(&mut out, image, i64::from(x), i64::from(y));
        // A line between them, so that two are not taken for one.
        sheet::fill(&mut out, x, y, 1, high, Rgb([0, 0, 0]));
        sheet::fill(&mut out, x, y, wide, 1, Rgb([0, 0, 0]));
        let time = clock(*at);
        sheet::fill(&mut out, x, y, sheet::wide(&time, 2) + 4, 16, Rgb([0, 0, 0]));
        sheet::write(&mut out, &time, x + 3, y + 3, 2, Rgb([255, 255, 255]));
    }
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 70).encode_image(&out).map_err(|e| format!("The sheet could not be written: {e}."))?;
    Ok(Leaf { jpeg, w: out.width(), h: out.height() })
}

/// The part around what moved, in pixels, in the shape of the picture.
fn part([left, top, right, bottom]: [f32; 4], w: u32, h: u32) -> [u32; 4] {
    let size = (1.35 * (right - left)).max(1.35 * (bottom - top)).clamp(0.42, 1.0);
    let start = |a: f32, b: f32| ((a + b) / 2.0 - size / 2.0).clamp(0.0, 1.0 - size);
    let px = |v: f32, all: u32| (v * all as f32) as u32;
    [px(start(left, right), w), px(start(top, bottom), h), px(size, w).max(1), px(size, h).max(1)]
}

/// Why a look is due.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// To know what is there at all.
    First,
    Stirs,
    GoesOn,
    Settled,
    NewScene,
    Said,
    /// Nothing has moved for long: that may be what is waited for.
    Quiet,
}

/// The time a look shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Turn {
    pub from: f64,
    pub to: f64,
    pub why: Why,
}

/// When a look is worth it. It follows what happens more than a clock:
/// where an answer has to be quick, the beginning of a movement is enough;
/// else the end of a scene or of a sentence is the better moment.
pub struct Pace {
    quick: bool,
    looked: Option<f64>,
    again: bool,
    spoken: bool,
    quiet: f64,
}

impl Pace {
    /// So much of a movement shows what it is: a hand that goes up is a wave
    /// only once it swings.
    const ENOUGH: f64 = 0.75;
    /// The time a look at a movement shows.
    const MOMENT: f64 = 0.65;
    /// Nothing has moved for so long: it is over.
    const SETTLED: f64 = 0.4;
    /// Quiet: the first look after so long, then each time after twice that,
    /// up to the last.
    const QUIET: (f64, f64) = (10.0, 120.0);

    pub fn new(quick: bool) -> Pace {
        Pace { quick, looked: None, again: false, spoken: false, quiet: Self::QUIET.0 }
    }

    /// Somebody has ended a sentence.
    pub fn said(&mut self) {
        self.spoken = true;
    }

    /// The last look was not sure: the next need not wait.
    pub fn unsure(&mut self) {
        self.again = true;
    }

    /// Whether [`Pace::due`] would give a look now.
    pub fn is_due(&self, now: f64, eye: &Eye) -> bool {
        self.turn(now, eye).is_some()
    }

    /// Whether to look now. Ask only when a look can be taken: with an
    /// answer it counts as taken.
    pub fn due(&mut self, now: f64, eye: &Eye) -> Option<Turn> {
        let turn = self.turn(now, eye)?;
        self.looked = Some(now);
        self.spoken = false;
        self.again = false;
        self.quiet = if turn.why == Why::Quiet { (2.0 * self.quiet).min(Self::QUIET.1) } else { Self::QUIET.0 };
        Some(turn)
    }

    /// Nothing more will come: what has happened since the last look, however
    /// short it was.
    pub fn last(&self, now: f64, eye: &Eye) -> Option<Turn> {
        let began = eye.began?;
        let looked = self.looked.unwrap_or(f64::NEG_INFINITY);
        if eye.scene > looked {
            return Some(Turn { from: eye.scene.max(now - Reel::LONGEST), to: now, why: Why::NewScene });
        }
        let news = self.again || eye.moved.is_some_and(|moved| moved > looked);
        news.then(|| Turn { from: (looked - 0.15).max(now - 1.5).max(began), to: now, why: Why::Settled })
    }

    fn turn(&self, now: f64, eye: &Eye) -> Option<Turn> {
        let began = eye.began?;
        let turn = |from: f64, why| Some(Turn { from: from.max(now - Reel::LONGEST).max(began), to: now, why });
        let Some(looked) = self.looked else {
            return if now - began >= 0.5 { turn(began, Why::First) } else { None };
        };
        let (ago, still) = (now - looked, eye.still_for(now));
        let (stir, moved) = (eye.stir.unwrap_or(began), eye.moved.unwrap_or(began));
        if self.quick {
            if self.again && ago >= 0.2 {
                return turn(now - Self::MOMENT, Why::GoesOn);
            }
            if eye.scene > looked && now - eye.scene >= 0.3 {
                return turn(eye.scene, Why::NewScene);
            }
            if eye.moved.is_some() && still < 0.3 {
                let lasts = now - stir;
                if looked - stir < Self::ENOUGH {
                    return if lasts >= Self::ENOUGH { turn((stir - 0.15).max(now - Self::MOMENT), Why::Stirs) } else { None };
                }
                // What goes on for long is looked at less often.
                let apart = if lasts < 5.0 { 0.5 } else if lasts < 30.0 { 1.0 } else { 2.0 };
                return if ago >= apart { turn((stir - 0.15).max(now - Self::MOMENT), Why::GoesOn) } else { None };
            }
            // How it is afterwards is looked at each time: one who has left is
            // gone only then.
            if looked - moved < Self::SETTLED && still >= Self::SETTLED && eye.moved.is_some() {
                return turn((stir - 0.15).max(moved - 1.5), Why::Settled);
            }
        } else {
            if eye.scene > looked && now - eye.scene >= 0.25 && ago >= 3.0 {
                return turn(eye.last_scene.max(eye.scene - 4.0), Why::NewScene);
            }
            if self.spoken && ago >= 4.0 {
                return turn(eye.scene, Why::Said);
            }
            if moved > looked && ago >= 10.0 {
                return turn(eye.scene, Why::GoesOn);
            }
        }
        if still.min(ago) >= self.quiet { turn(now - 3.0, Why::Quiet) } else { None }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A drawn room with somebody in it. `hand`: where the open hand is.
    fn room(at: f64, x: Option<f64>, hand: Option<(f64, f64)>) -> RgbImage {
        let mut image = RgbImage::from_pixel(640, 480, Rgb([120, 130, 150]));
        let lamp = 1.0 + 0.015 * (5.0 * at).sin();
        sheet::fill(&mut image, 470, 40, 140, 360, Rgb([146, 106, 78]));
        if let Some(x) = x {
            let breath = (1.5 * (1.6 * at).sin()) as i32;
            let x = x as i32;
            for (left, top, w, h, ink) in [(x - 100, 270 + breath, 200, 210, [64, 92, 140]), (x - 50, 130 + breath, 100, 130, [224, 184, 152])] {
                let (l, r) = (left.clamp(0, 640) as u32, (left + w).clamp(0, 640) as u32);
                sheet::fill(&mut image, l, top as u32, r - l, h as u32, Rgb(ink));
            }
        }
        if let Some((hx, hy)) = hand {
            sheet::fill(&mut image, (hx - 26.0) as u32, (hy - 40.0) as u32, 52, 80, Rgb([224, 184, 152]));
        }
        // The noise of a camera: the same each time this is drawn.
        let mut seed = (at * 1_000.0) as u32 ^ 0x9E37_79B9;
        for p in image.iter_mut() {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            *p = (f64::from(*p) * lamp + f64::from(seed % 21) - 10.0).clamp(0.0, 255.0) as u8;
        }
        image
    }

    fn wave(at: f64, from: f64) -> Option<(f64, f64)> {
        let t = at - from;
        (t >= 0.0).then(|| (430.0 + 46.0 * (12.5 * t).sin(), 440.0 - 280.0 * (t / 0.28).min(1.0)))
    }

    struct Run {
        eye: Eye,
        reel: Reel,
        turns: Vec<Turn>,
        slowest: f64,
    }

    /// Thirty pictures a second; a look is taken whenever one is due.
    fn run(quick: bool, seconds: f64, picture: impl Fn(f64) -> RgbImage) -> Run {
        let (mut run, mut pace) = (Run { eye: Eye::default(), reel: Reel::default(), turns: Vec::new(), slowest: 0.0 }, Pace::new(quick));
        let mut took = Vec::new();
        for k in 0..(seconds * 30.0) as usize {
            let at = k as f64 / 30.0;
            let image = picture(at);
            let begun = std::time::Instant::now();
            run.eye.see(at, &image);
            run.reel.keep(at, &image);
            took.push(begun.elapsed().as_secs_f64());
            run.turns.extend(pace.due(at, &run.eye));
        }
        took.sort_by(f64::total_cmp);
        run.slowest = took[took.len() * 95 / 100];
        println!("eye and reel: {:.2} ms typical, {:.2} ms in one of twenty", took[took.len() / 2] * 1e3, run.slowest * 1e3);
        run
    }

    #[test]
    fn a_wave_is_looked_at_before_a_second_has_passed() {
        let run = run(true, 8.0, |t| room(t, Some(300.0), wave(t, 5.0)));
        assert_eq!(run.turns[0].why, Why::First);
        assert!(run.turns.iter().filter(|t| t.to < 5.0).count() == 1, "somebody who only breathes needs no second look: {:?}", run.turns);
        let first = run.turns.iter().find(|t| t.to >= 5.0).unwrap();
        assert!(first.why == Why::Stirs && first.to <= 5.95 && first.to - first.from > 0.5, "{first:?}");
        // While it goes on it is looked at again.
        assert!(run.turns.iter().filter(|t| t.to > first.to).count() >= 3, "{:?}", run.turns);
        assert!(run.eye.words(6.0, 7.0).ends_with("it still moves"), "{}", run.eye.words(6.0, 7.0));
        assert!(cfg!(debug_assertions) || run.slowest < 0.015, "{}", run.slowest);
    }

    #[test]
    fn who_was_not_sure_looks_again_at_once() {
        let (mut eye, mut pace) = (Eye::default(), Pace::new(true));
        let mut turns = Vec::new();
        for k in 0..60 {
            let at = f64::from(k) / 30.0;
            eye.see(at, &room(at, Some(300.0), None));
            if let Some(turn) = pace.due(at, &eye) {
                turns.push(turn.to);
                if turns.len() == 1 {
                    pace.unsure();
                }
            }
        }
        assert!(turns.len() == 2 && turns[1] - turns[0] < 0.3, "{turns:?}");
    }

    #[test]
    fn quiet_is_looked_at_ever_less_often_and_told_as_what_it_is() {
        let run = run(true, 45.0, |t| room(t, Some(300.0), Some((430.0, 160.0))));
        let quiet: Vec<f64> = run.turns.iter().filter(|t| t.why == Why::Quiet).map(|t| t.to).collect();
        assert!(run.turns.len() == quiet.len() + 1 && quiet.len() == 2, "{:?}", run.turns);
        assert!(quiet[1] - quiet[0] > 19.0);
        assert!(run.eye.words(40.0, 44.9).starts_with("nothing has moved for 4"), "{}", run.eye.words(40.0, 44.9));
    }

    #[test]
    fn who_leaves_is_seen_leaving_and_the_room_after() {
        let run = run(true, 9.0, |t| room(t, (t < 6.2).then(|| 300.0 + 350.0 * (t - 5.0).max(0.0)), None));
        let last = run.turns.last().unwrap();
        assert!(last.why == Why::Settled && last.to < 7.2, "{:?}", run.turns);
        assert!(!run.turns.iter().any(|t| t.why == Why::NewScene), "a person who goes is no cut");
        // Whenever they go, and once each time.
        for k in 0..6 {
            let gone = 5.95 + 0.05 * f64::from(k);
            let run = self::run(true, 9.0, |t| room(t, (t < gone).then(|| 300.0 + 350.0 * (t - 5.0).max(0.0)), None));
            assert_eq!(run.turns.iter().filter(|t| t.why == Why::Settled && t.to >= gone + 0.3).count(), 1, "{gone}: {:?}", run.turns);
        }
    }

    #[test]
    fn a_film_is_looked_at_where_a_scene_ends() {
        // Another scene every four and a half seconds, something always moves.
        let picture = |t: f64| {
            let scene = (t / 4.5) as u32;
            let mut image = RgbImage::from_pixel(640, 360, if scene % 2 == 0 { Rgb([24, 26, 44]) } else { Rgb([150, 190, 230]) });
            sheet::fill(&mut image, 0, 180, 640, 180, if scene % 2 == 0 { Rgb([110, 60, 40]) } else { Rgb([60, 90, 60]) });
            sheet::fill(&mut image, 60 + (t * 90.0) as u32 % 420, 120, 60, 90, Rgb([230, 60, 50]));
            image
        };
        let run = run(false, 20.0, picture);
        let cuts: Vec<f64> = run.turns.iter().filter(|t| t.why == Why::NewScene).map(|t| t.to).collect();
        assert_eq!(cuts.len(), 4, "{:?}", run.turns);
        assert!(cuts.iter().zip([4.5, 9.0, 13.5, 18.0]).all(|(at, cut)| at - cut < 0.4), "{cuts:?}");
        assert_eq!(run.turns.len(), 5);
        // The scene that ended is on the sheet, and what is there now.
        let turn = run.turns[2];
        assert!(turn.from < 9.0 - 3.0 && turn.to > 9.0);
        assert!(run.eye.words(17.0, 19.0).contains("a new scene"), "{}", run.eye.words(17.0, 19.0));
    }

    #[test]
    fn a_remark_can_be_held_against_what_is_there_now() {
        let mut eye = Eye::default();
        for k in 0..10 {
            eye.see(f64::from(k) / 30.0, &room(0.0, Some(300.0), None));
        }
        let mark = eye.mark().unwrap();
        eye.see(0.5, &room(0.5, Some(360.0), Some((430.0, 160.0))));
        assert!(!eye.another_since(&mark), "the same room");
        eye.see(0.9, &RgbImage::from_fn(640, 480, |x, _| if x < 330 { Rgb([10, 10, 10]) } else { Rgb([250, 250, 250]) }));
        assert!(eye.another_since(&mark));
    }

    #[test]
    fn a_sheet_shows_the_moment_small_and_what_moves_near() {
        let run = run(true, 6.0, |t| room(t, Some(300.0), wave(t, 5.0)));
        let frames = run.reel.pick(4.9, 5.6, 6);
        assert!(frames.len() == 6 && frames.windows(2).all(|w| w[0].0 < w[1].0) && frames[5].0 > 5.5, "{:?}", frames.iter().map(|f| f.0).collect::<Vec<_>>());
        let whole = leaf(&frames, 160, None).unwrap();
        assert_eq!((whole.w, whole.h), (480, 240));
        let near = leaf(&frames, 160, Some([0.6, 0.2, 0.8, 0.45])).unwrap();
        assert_eq!((near.w, near.h), (640, 240));
        assert!(whole.jpeg.starts_with(&[0xFF, 0xD8]) && whole.jpeg.len() < 20_000 && near.jpeg.len() < 30_000, "{} {}", whole.jpeg.len(), near.jpeg.len());
        assert!(leaf(&[], 160, None).is_err());
        assert!(run.reel.pick(5.9, 5.95, 6).len() <= 2, "no picture twice");
        assert!(clock(62.54) == "1:02.5" && clock(0.0) == "0:00.0" && clock(3_600.0) == "60:00.0");
    }
}
