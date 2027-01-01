//! Marks on a picture: lines that show where something is, words beside it, a
//! part of it shown larger, and what nobody may read covered.
//!
//! - What is covered is gone: it is painted over before anything else is
//!   done, so no part that is shown larger can hold it.
//! - Lines have a light and a dark edge, so they can be seen on any ground.
//!   How thick they are, and how large the letters, goes by the picture.
//! - What is written keeps clear of the places that are marked, and goes where
//!   the picture is empty. Is that not right beside its place, a line joins them.
//! - Where rows stand close together the line around one of them is thinner,
//!   and lies between them.
//! - Letters come from the fonts of the system. A letter that none has is
//!   said, never drawn as an empty box.

use crate::ink::Ink;
use ab_glyph::{point, Font, FontArc, FontRef, FontVec, GlyphId, PxScale, ScaleFont};
use image::{imageops, DynamicImage, Rgb, RgbImage};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// A place in the picture, in its pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Place {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Place {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    /// Around both.
    pub fn and(&self, other: &Self) -> Self {
        let (x, y) = (self.x.min(other.x), self.y.min(other.y));
        Self::new(x, y, self.right().max(other.right()) - x, self.bottom().max(other.bottom()) - y)
    }

    /// How far apart they are, from edge to edge.
    fn away(&self, other: &Self) -> f32 {
        let x = (other.x - self.right()).max(self.x - other.right()).max(0.0);
        let y = (other.y - self.bottom()).max(self.y - other.bottom()).max(0.0);
        x.hypot(y)
    }

    fn right(&self) -> f32 {
        self.x + self.w
    }

    fn bottom(&self) -> f32 {
        self.y + self.h
    }

    pub fn middle(&self) -> (f32, f32) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }

    pub fn grown(&self, by: f32) -> Self {
        Self::new(self.x - by, self.y - by, self.w + 2.0 * by, self.h + 2.0 * by)
    }

    /// The part of it that is in `other`.
    pub fn within(&self, other: &Self) -> Self {
        let (x, y) = (self.x.max(other.x), self.y.max(other.y));
        Self::new(x, y, (self.right().min(other.right()) - x).max(0.0), (self.bottom().min(other.bottom()) - y).max(0.0))
    }

    fn area(&self) -> f32 {
        self.w * self.h
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Box,
    Circle,
    Arrow,
    Highlight,
    /// Its text, a number, on a disc beside the place.
    Number,
    Label,
    /// The place once more, larger, where the picture has room.
    Inset,
    /// Nothing of what is there stays.
    Cover,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
    pub kind: Kind,
    pub at: Place,
    pub text: String,
    pub color: Option<[u8; 3]>,
    /// Of an inset: how many times as large.
    pub times: Option<f32>,
    /// The place is that of a whole control: only what is seen of it is meant.
    pub snug: bool,
}

pub const RED: [u8; 3] = [226, 38, 48];
const YELLOW: [u8; 3] = [255, 226, 40];
const WHITE: [u8; 3] = [255, 255, 255];
const DARK: [u8; 3] = [24, 24, 28];
const FIELD: [u8; 3] = [48, 48, 56];

/// Draws them all. Where each one lies afterwards, in the order given, with
/// its words. An error means that nothing was drawn.
pub fn draw(picture: &mut RgbImage, marks: &[Mark]) -> Result<Vec<Place>, String> {
    let all = Place::new(0.0, 0.0, picture.width() as f32, picture.height() as f32);
    let plan = Plan::new(picture, &Ink::of(picture), &all, marks, 1.0)?;
    plan.paint(picture, |_| true);
    Ok(plan.lies())
}

/// Marks that have their place: they can be drawn on one picture after the
/// other, all or some, and stay where they are.
pub struct Plan {
    letters: Letters,
    canvas: Place,
    pen: f32,
    size: f32,
    laid: Vec<Laid>,
    /// How well what is written lies: less is better.
    pub cost: f32,
    /// All of it lies beside its place, and over nothing.
    pub clear: bool,
}

/// What stands where in a picture, of which `view` is shown in `canvas`.
struct Ground<'a> {
    ink: &'a Ink,
    view: Place,
    canvas: Place,
}

impl Ground<'_> {
    fn times(&self) -> (f32, f32) {
        (self.canvas.w / self.view.w, self.canvas.h / self.view.h)
    }

    /// A place of the picture where it is shown.
    fn on(&self, at: &Place) -> Place {
        let (kx, ky) = self.times();
        Place::new((at.x - self.view.x) * kx, (at.y - self.view.y) * ky, at.w * kx, at.h * ky)
    }

    fn of(&self, at: &Place) -> Place {
        let (kx, ky) = self.times();
        Place::new(at.x / kx + self.view.x, at.y / ky + self.view.y, at.w / kx, at.h / ky)
    }

    fn share(&self, at: &Place) -> f32 {
        self.ink.share(&self.of(at))
    }

    /// What a line that lies here goes over.
    fn under(&self, line: &Place) -> f32 {
        self.ink.touched(&self.of(line))
    }

    fn framed(&self, at: &Place) -> bool {
        self.ink.framed(&self.of(at))
    }
}

struct Laid {
    mark: Mark,
    /// How thick its line is.
    pen: f32,
    color: [u8; 3],
    lies: Place,
    how: How,
    words: Option<Words>,
}

enum How {
    /// By its place alone.
    Plain,
    Circle { middle: (f32, f32), r: (f32, f32) },
    Arrow { tail: (f32, f32), tip: (f32, f32) },
    /// The size of its figures.
    Number { size: f32 },
    /// How many points the larger part has, and how they are made.
    Inset { w: u32, h: u32, by: imageops::FilterType },
}

struct Words {
    at: Place,
    lines: Vec<String>,
    /// From here, where they are not right beside it.
    joined: Option<Place>,
}

impl Plan {
    /// For a picture that is as large as this one and shows only `view` of it.
    /// The marks are given in this one. `letters`: so many times as large as
    /// usual.
    pub fn new(picture: &RgbImage, ink: &Ink, view: &Place, marks: &[Mark], letters: f32) -> Result<Plan, String> {
        let (w, h) = (picture.width() as f32, picture.height() as f32);
        let canvas = Place::new(0.0, 0.0, w, h);
        if let Some(m) = marks.iter().find(|m| m.at.within(view).area() <= 0.0) {
            return Err(format!("[{:.0},{:.0},{:.0},{:.0}] is not in the picture ({w} by {h})", m.at.x, m.at.y, m.at.w, m.at.h));
        }
        let long = w.max(h);
        // As thick and as large as somebody needs who sees all of it at once.
        let pen = (long / 320.0).clamp(2.5, 24.0);
        let size = (long / 52.0).clamp(15.0, 140.0) * letters;
        let letters = Letters::for_all(&marks.iter().map(|m| m.text.as_str()).collect::<String>())?;
        if marks.is_empty() {
            return Ok(Plan { letters, canvas, pen, size, laid: Vec::new(), cost: 0.0, clear: true });
        }
        let ground = Ground { ink, view: *view, canvas };
        let (mut cost, mut clear) = (0.0, true);
        let mut laid: Vec<Laid> = marks.iter().map(|m| {
            let mut mark = m.clone();
            if m.snug && m.kind != Kind::Cover {
                mark.at = ink.snug(&m.at);
            }
            mark.at = ground.on(&mark.at);
            let usual = if m.kind == Kind::Highlight { YELLOW } else { RED };
            Laid { pen, color: m.color.unwrap_or(usual), lies: mark.at.within(&canvas), mark, how: How::Plain, words: None }
        }).collect();
        // What is written or shown larger keeps clear of every place that is meant.
        let mut taken: Vec<Place> = laid.iter().map(|l| l.lies).collect();
        let places = taken.clone();
        for l in laid.iter_mut().filter(|l| l.mark.kind == Kind::Inset) {
            let (w, h, by) = enlarged_to(picture, &ground.of(&l.lies), l.mark.times, long, ground.times().0);
            let edge = pen * 0.8;
            let to = spot(w as f32 + 2.0 * edge, h as f32 + 2.0 * edge, &l.lies, &taken, &ground, pen * 3.0).at;
            taken.push(to);
            (l.how, l.lies) = (How::Inset { w, h, by }, to);
        }
        for l in &mut laid {
            let at = l.mark.at;
            let mut near = l.lies;
            match l.mark.kind {
                // The line lies around the thing, and in the picture.
                Kind::Box => {
                    let line;
                    (line, l.pen) = round_it(&at, pen, &places, &ground);
                    l.lies = line.within(&canvas.grown(-l.pen / 2.0)).grown(l.pen / 2.0);
                }
                Kind::Circle => {
                    let middle = at.middle();
                    let r = |pen: f32| ((at.w * 0.71 + pen).max(pen * 4.0), (at.h * 0.71 + pen).max(pen * 4.0));
                    // What it goes over, seen at points along it.
                    let over = |pen: f32| (0..48).map(|n| {
                        let (turn, r) = (n as f32 * std::f32::consts::TAU / 48.0, r(pen));
                        ground.under(&Place::new(middle.0 + r.0 * turn.cos(), middle.1 + r.1 * turn.sin(), 0.0, 0.0).grown(whole_line(pen) / 2.0))
                    }).sum::<f32>();
                    let (_, thin) = THINNER.iter().map(|(share, cost)| (over((pen * share).max(THIN)) + cost, (pen * share).max(THIN))).min_by(|a, b| a.0.total_cmp(&b.0)).unwrap_or((0.0, pen));
                    let r = r(thin);
                    (l.how, l.pen) = (How::Circle { middle, r }, thin);
                    l.lies = Place::new(middle.0 - r.0, middle.1 - r.1, 2.0 * r.0, 2.0 * r.1).grown(thin / 2.0);
                }
                Kind::Arrow => {
                    let (tail, tip) = arrow(&at, pen, &taken, &ground);
                    l.how = How::Arrow { tail, tip };
                    l.lies = Place::new(tail.0.min(tip.0), tail.1.min(tip.1), (tail.0 - tip.0).abs(), (tail.1 - tip.1).abs()).grown(pen * 5.0);
                    near = Place::new(tail.0, tail.1, 1.0, 1.0);
                }
                Kind::Number => {
                    let r = size * 0.85;
                    let to = spot(2.0 * r, 2.0 * r, &at, &taken, &ground, pen);
                    (cost, clear) = (cost + to.cost, clear && to.free);
                    l.lies = to.at;
                    // Two digits have to go into the same disc.
                    l.how = How::Number { size: size * (1.7 * r / letters.width(&l.mark.text, size).max(1.0)).min(1.0) };
                    taken.push(l.lies);
                }
                Kind::Highlight | Kind::Label | Kind::Inset | Kind::Cover => {}
            }
            if l.mark.text.is_empty() || l.mark.kind == Kind::Number {
                continue;
            }
            taken.push(l.lies.within(&canvas));
            if l.mark.kind != Kind::Arrow {
                near = l.lies;
            }
            let (lines, wide, high) = letters.block(&l.mark.text, size, &canvas);
            let to = spot(wide, high, &near, &taken, &ground, size * 0.35);
            let beside = near.away(&to.at) <= size * 0.6;
            (cost, clear) = (cost + to.cost, clear && to.free && beside);
            let to = to.at;
            taken.push(to);
            l.words = Some(Words { at: to, lines, joined: (!beside).then_some(near) });
            if l.mark.kind == Kind::Label {
                l.lies = to;
            }
        }
        Ok(Plan { letters, canvas, pen, size, laid, cost, clear })
    }

    /// Where each one lies, with its words.
    pub fn lies(&self) -> Vec<Place> {
        self.laid.iter().map(|l| l.lies).collect()
    }

    /// The points of a picture that each one is drawn on.
    pub fn over(&self, bare: &RgbImage) -> Vec<Vec<u32>> {
        (0..self.laid.len()).map(|n| {
            let mut with = bare.clone();
            self.paint(&mut with, |m| m == n);
            bare.as_raw().chunks_exact(3).zip(with.as_raw().chunks_exact(3)).enumerate().filter(|(_, (a, b))| a != b).map(|(at, _)| at as u32).collect()
        }).collect()
    }

    /// Draws those that are wanted, by their number. The picture has the size
    /// of the one they were laid out for.
    pub fn paint(&self, picture: &mut RgbImage, wanted: impl Fn(usize) -> bool) {
        let (pen, canvas) = (self.pen, &self.canvas);
        let some: Vec<&Laid> = self.laid.iter().enumerate().filter(|(i, _)| wanted(*i)).map(|(_, l)| l).collect();
        for l in some.iter().filter(|l| l.mark.kind == Kind::Cover) {
            cover(picture, &l.mark.at);
        }
        // Cut now, after what is covered and before anything is drawn on it.
        let larger: Vec<Option<RgbImage>> = some.iter().map(|l| match l.how {
            How::Inset { w, h, by } => Some(imageops::resize(&around_of(picture, &l.mark.at.within(canvas)), w, h, by)),
            _ => None,
        }).collect();
        for l in some.iter().filter(|l| l.mark.kind == Kind::Highlight) {
            highlight(picture, &l.lies, l.color);
        }
        for (l, part) in some.iter().zip(&larger) {
            let Some(part) = part else { continue };
            let (from, to, edge) = (l.mark.at.within(canvas), l.lies, pen * 0.8);
            joined(picture, &from.grown(pen), &to, pen * 0.6, l.color);
            solid(picture, &to, l.color);
            imageops::replace(picture, part, (to.x + edge) as i64, (to.y + edge) as i64);
            outline(picture, &from.grown(pen).within(canvas), pen * 0.6, l.color);
        }
        for l in &some {
            match l.how {
                How::Circle { middle: (cx, cy), r: (rx, ry) } => edged(picture, &l.lies.grown(l.pen / 2.0), l.pen, l.color, |x, y| ellipse(x - cx, y - cy, rx, ry).abs() - l.pen / 2.0),
                How::Arrow { tail, tip } => edged(picture, &l.lies, pen, l.color, |x, y| pointer(x, y, tail, tip, pen * 1.2)),
                How::Number { size } => {
                    let ((cx, cy), r) = (l.lies.middle(), l.lies.w / 2.0);
                    edged(picture, &l.lies.grown(pen * 2.0), pen, l.color, |x, y| (x - cx).hypot(y - cy) - r);
                    let wide = self.letters.width(&l.mark.text, size);
                    self.letters.write(picture, &l.mark.text, cx - wide / 2.0, cy - size * 0.5, size, light_or_dark(l.color));
                }
                How::Plain if l.mark.kind == Kind::Box => outline(picture, &l.lies.grown(-l.pen / 2.0), l.pen, l.color),
                How::Plain | How::Inset { .. } => {}
            }
            let Some(words) = &l.words else { continue };
            if let Some(from) = &words.joined {
                // Which place they are about is not plain by itself then.
                if l.mark.kind == Kind::Label {
                    outline(picture, &from.grown(pen).within(&canvas.grown(-pen)), pen * 0.6, l.color);
                }
                joined(picture, &from.grown(pen), &words.at, pen * 0.6, l.color);
            }
            label(picture, &self.letters, words, self.size, l.color);
        }
    }
}

/// Black, every pixel that is touched, and one more around it: letters are
/// drawn with soft edges.
fn cover(picture: &mut RgbImage, at: &Place) {
    let around = Place::new((at.x - 1.0).floor(), (at.y - 1.0).floor(), 0.0, 0.0);
    let (right, bottom) = ((at.right() + 1.0).ceil(), (at.bottom() + 1.0).ceil());
    solid(picture, &Place::new(around.x, around.y, right - around.x, bottom - around.y), [0, 0, 0]);
}

/// The pixels a place holds in a picture of this size: from, to.
fn pixels_of(at: &Place, picture: &RgbImage) -> (u32, u32, u32, u32) {
    let end = |v: f32, most: u32| (v.max(0.0) as u32).min(most);
    (end(at.x.floor(), picture.width()), end(at.y.floor(), picture.height()), end(at.right().ceil(), picture.width()), end(at.bottom().ceil(), picture.height()))
}

fn solid(picture: &mut RgbImage, at: &Place, color: [u8; 3]) {
    let (x0, y0, x1, y1) = pixels_of(at, picture);
    for y in y0..y1 {
        for x in x0..x1 {
            picture.put_pixel(x, y, Rgb(color));
        }
    }
}

pub(crate) fn blend(pixel: &mut Rgb<u8>, color: [u8; 3], share: f32) {
    for c in 0..3 {
        pixel.0[c] = (f32::from(pixel.0[c]) * (1.0 - share) + f32::from(color[c]) * share).round() as u8;
    }
}

fn brightness(c: [u8; 3]) -> f32 {
    0.299 * f32::from(c[0]) + 0.587 * f32::from(c[1]) + 0.114 * f32::from(c[2])
}

fn light_or_dark(ground: [u8; 3]) -> [u8; 3] {
    if brightness(ground) > 150.0 { DARK } else { WHITE }
}

/// A line that would cover what stands beside its place may be so thin: the
/// share of the usual pen, and what that costs.
const THINNER: [(f32, f32); 4] = [(1.0, 0.0), (0.75, 0.1), (0.55, 0.2), (0.4, 0.3)];
/// No line is thinner than this.
const THIN: f32 = 2.0;

/// The light and the dark edge of a line.
fn edges(pen: f32) -> (f32, f32) {
    ((pen * 0.45).max(1.2), (pen * 0.2).max(0.8))
}

/// How thick a line is with both of its edges on both sides.
fn whole_line(pen: f32) -> f32 {
    let (light, dark) = edges(pen);
    pen + 2.0 * (light + dark)
}

/// The line around a place, and how thick it is: a little outside of it, or
/// nearer where something else stands there, but never over what is in it.
fn round_it(at: &Place, pen: f32, places: &[Place], ground: &Ground) -> (Place, f32) {
    let others: Vec<&Place> = places.iter().filter(|p| p.within(at).area() <= 0.0).collect();
    // How far out one side lies, and what that costs.
    let side = |pen: f32, long: f32, strip: &dyn Fn(f32) -> Place| {
        let (usual, half) = (pen * 1.6, whole_line(pen) / 2.0);
        let (mut best, mut out) = ((f32::MAX, usual), usual);
        while out >= -long / 4.0 {
            let strip = strip(out);
            let on = ground.under(&strip) + others.iter().map(|p| p.within(&strip).area()).sum::<f32>() / strip.area().max(1.0);
            let cost = on * 100.0 + (usual - out) / pen * 0.02;
            if cost < best.0 - 1e-6 {
                best = (cost, out);
            }
            // Here begins what is meant.
            if out + half <= 0.0 && on > 0.003 {
                break;
            }
            out -= 0.5;
        }
        best
    };
    let mut best = (f32::MAX, *at, pen);
    for (share, cost) in THINNER {
        let pen = (pen * share).max(THIN);
        let (thick, half) = (whole_line(pen), whole_line(pen) / 2.0);
        let top = side(pen, at.h, &|out| Place::new(at.x, at.y - out - half, at.w, thick));
        let bottom = side(pen, at.h, &|out| Place::new(at.x, at.bottom() + out - half, at.w, thick));
        let left = side(pen, at.w, &|out| Place::new(at.x - out - half, at.y, thick, at.h));
        let right = side(pen, at.w, &|out| Place::new(at.right() + out - half, at.y, thick, at.h));
        let cost = cost + top.0 + bottom.0 + left.0 + right.0;
        if cost < best.0 - 1e-6 {
            best = (cost, Place::new(at.x - left.1, at.y - top.1, at.w + left.1 + right.1, at.h + top.1 + bottom.1), pen);
        }
    }
    (best.1, best.2)
}

/// A shape with its two edges. `far` tells how far a point is from it,
/// negative inside.
fn edged(picture: &mut RgbImage, around: &Place, pen: f32, color: [u8; 3], far: impl Fn(f32, f32) -> f32) {
    let (light, dark) = edges(pen);
    let (x0, y0, x1, y1) = pixels_of(&around.grown(pen + light + dark + 1.0), picture);
    for y in y0..y1 {
        for x in x0..x1 {
            let d = far(x as f32 + 0.5, y as f32 + 0.5);
            if d > light + dark + 0.5 {
                continue;
            }
            let pixel = picture.get_pixel_mut(x, y);
            for (color, by) in [(DARK, light + dark), (WHITE, light), (color, 0.0)] {
                let share = (0.5 - (d - by)).clamp(0.0, 1.0);
                if share > 0.0 {
                    blend(pixel, color, share);
                }
            }
        }
    }
}

/// How far a point is from a rectangle's edge.
fn rectangle(x: f32, y: f32, at: &Place, round: f32) -> f32 {
    let (cx, cy) = at.middle();
    let (dx, dy) = ((x - cx).abs() - at.w / 2.0 + round, (y - cy).abs() - at.h / 2.0 + round);
    dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - round
}

fn ellipse(x: f32, y: f32, rx: f32, ry: f32) -> f32 {
    let (a, b) = ((x / rx).hypot(y / ry), (x / (rx * rx)).hypot(y / (ry * ry)));
    if b < 1e-9 { -rx.min(ry) } else { a * (a - 1.0) / b }
}

fn segment(x: f32, y: f32, a: (f32, f32), b: (f32, f32)) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let along = (((x - a.0) * dx + (y - a.1) * dy) / (dx * dx + dy * dy).max(1e-6)).clamp(0.0, 1.0);
    (x - a.0 - dx * along).hypot(y - a.1 - dy * along)
}

/// A line with a head: the head is a triangle whose point is `tip`.
fn pointer(x: f32, y: f32, tail: (f32, f32), tip: (f32, f32), thick: f32) -> f32 {
    let (dx, dy) = (tip.0 - tail.0, tip.1 - tail.1);
    let long = dx.hypot(dy).max(1.0);
    let (ux, uy) = (dx / long, dy / long);
    let head = (thick * 4.0).min(long);
    let neck = (tip.0 - ux * head, tip.1 - uy * head);
    let line = segment(x, y, tail, neck) - thick / 2.0;
    // Along the arrow from its point back, and to the side of it.
    let (back, side) = ((tip.0 - x) * ux + (tip.1 - y) * uy, ((x - tip.0) * uy - (y - tip.1) * ux).abs());
    let slope = 0.5f32;
    let norm = (1.0 + slope * slope).sqrt();
    let triangle = ((side - back * slope) / norm).max(back - head).max(-back);
    line.min(triangle)
}

fn outline(picture: &mut RgbImage, at: &Place, pen: f32, color: [u8; 3]) {
    edged(picture, at, pen, color, |x, y| rectangle(x, y, at, pen).abs() - pen / 2.0);
}

/// Like a marker pen on light ground; on dark ground it shines a little.
fn highlight(picture: &mut RgbImage, at: &Place, color: [u8; 3]) {
    let (x0, y0, x1, y1) = pixels_of(at, picture);
    let (mut sum, mut n) = (0.0f64, 0u32);
    for y in y0..y1 {
        for x in x0..x1 {
            sum += f64::from(brightness(picture.get_pixel(x, y).0));
            n += 1;
        }
    }
    let light = sum / f64::from(n.max(1)) > 110.0;
    for y in y0..y1 {
        for x in x0..x1 {
            let pixel = picture.get_pixel_mut(x, y);
            if light {
                for c in 0..3 {
                    pixel.0[c] = (u32::from(pixel.0[c]) * u32::from(color[c]) / 255) as u8;
                }
            } else {
                blend(pixel, color, 0.35);
            }
        }
    }
}

/// The place with a little around it.
fn around_of(picture: &RgbImage, at: &Place) -> RgbImage {
    let (x0, y0, x1, y1) = pixels_of(&at.grown(at.w.max(at.h) * 0.08), picture);
    imageops::crop_imm(picture, x0, y0, (x1 - x0).max(1), (y1 - y0).max(1)).to_image()
}

/// How large a place is shown once more, and how: a third of the picture's
/// long side unless it was said. `shown`: so many times as large it is already.
fn enlarged_to(picture: &RgbImage, at: &Place, times: Option<f32>, long: f32, shown: f32) -> (u32, u32, imageops::FilterType) {
    let part = around_of(picture, at);
    let (w, h) = (part.width() as f32 * shown, part.height() as f32 * shown);
    let most = (picture.width() as f32 * 0.7 / w).min(picture.height() as f32 * 0.7 / h);
    let times = times.unwrap_or(long / 3.0 / w.max(h)).clamp(1.0, 12.0).min(most.max(0.1));
    let edges = shown == 1.0 && super::Picture::of(DynamicImage::ImageRgb8(part)).hard_edges();
    // Letters and lines stay as sharp as they are.
    let (times, by) = if edges && times >= 2.0 { (times.floor(), imageops::FilterType::Nearest) } else { (times, imageops::FilterType::CatmullRom) };
    (((w * times) as u32).max(1), ((h * times) as u32).max(1), by)
}

/// Where something is written.
struct Spot {
    at: Place,
    cost: f32,
    /// Over nothing that stands there.
    free: bool,
}

/// Where something of this size goes: near the place it belongs to, over
/// nothing that is meant, where the picture is empty, whole in it.
fn spot(w: f32, h: f32, near: &Place, taken: &[Place], ground: &Ground, gap: f32) -> Spot {
    let canvas = &ground.canvas;
    let mut all = Vec::new();
    for gap in [gap, gap + h / 4.0, gap + h / 2.0, gap + h, gap + 2.0 * h] {
        for x in [near.x, near.middle().0 - w / 2.0, near.right() - w] {
            all.extend([(x, near.y - h - gap), (x, near.bottom() + gap)]);
        }
        for y in [near.middle().1 - h / 2.0, near.y, near.bottom() - h] {
            all.extend([(near.right() + gap, y), (near.x - w - gap, y)]);
        }
    }
    let beside = all.len();
    for i in 0..=12 {
        for j in 0..=12 {
            all.push(((canvas.w - w) * i as f32 / 12.0, (canvas.h - h) * j as f32 / 12.0));
        }
    }
    let mut best = Spot { at: Place::default(), cost: f32::MAX, free: false };
    for (n, (x, y)) in all.into_iter().enumerate() {
        let at = Place::new(x.min(canvas.w - w).max(0.0), y.min(canvas.h - h).max(0.0), w, h);
        let over: f32 = taken.iter().map(|t| t.within(&at).area() / t.area().min(at.area()).max(1.0)).sum();
        let on = ground.share(&at.grown(3.0));
        let cost = over * 100.0 + on * 40.0 + near.away(&at) / canvas.w.max(canvas.h) * 3.0 + if n < beside { 0.0 } else { 0.1 };
        // Of two that are as good the first one.
        if cost >= best.cost - 1e-4 {
            continue;
        }
        // In a field of something else it would be read as what stands there.
        let framed = ground.framed(&at);
        // And in one line with the next thing as if it were about that. Above
        // the place it stands beside its name.
        let side = Place::new(canvas.x, at.y, canvas.w, h);
        let shared = at.y >= near.bottom() && ground.share(&side) > 0.0;
        let cost = cost + if framed { 4.0 } else { 0.0 } + if shared { 1.0 } else { 0.0 };
        if cost < best.cost - 1e-4 {
            best = Spot { at, cost, free: over == 0.0 && on < 0.01 && !framed && !shared };
        }
    }
    best
}

/// Where an arrow begins and ends: it comes from where the picture has room,
/// its point just outside the place.
fn arrow(at: &Place, pen: f32, taken: &[Place], ground: &Ground) -> ((f32, f32), (f32, f32)) {
    let canvas = &ground.canvas;
    let (cx, cy) = at.middle();
    let full = (canvas.w.max(canvas.h) / 9.0).max(pen * 12.0);
    let mut best = (f32::MAX, ((cx, cy), (cx, cy)));
    for (step, long) in [full, full * 0.6].into_iter().flat_map(|long| (0..16).map(move |step| (step, long))) {
        // Slanting ones first: they lie along no line of a table or page. And
        // from above: what comes of a thing mostly appears under it.
        let turn = -std::f32::consts::FRAC_PI_8 * ((step * 2 + 1) % 16 + step / 8) as f32;
        let (ux, uy) = (turn.cos(), turn.sin());
        // To the edge of the place, seen from its middle.
        let edge = (at.w / 2.0 / ux.abs().max(1e-3)).min(at.h / 2.0 / uy.abs().max(1e-3));
        let tip = (cx + ux * (edge + pen * 1.5), cy + uy * (edge + pen * 1.5));
        let tail = (tip.0 + ux * long, tip.1 + uy * long);
        let out = |p: (f32, f32)| (canvas.x - p.0).max(p.0 - canvas.right()).max(canvas.y - p.1).max(p.1 - canvas.bottom()).max(-pen * 2.0) + pen * 2.0;
        let way = Place::new(tail.0.min(tip.0), tail.1.min(tip.1), (tail.0 - tip.0).abs(), (tail.1 - tip.1).abs());
        let over: f32 = taken.iter().map(|t| t.within(&way).area()).sum();
        // What stands along it, from its point to a little behind its end.
        let on: f32 = (0..=10).map(|n| {
            let part = n as f32 / 8.0;
            let (x, y) = (tip.0 + (tail.0 - tip.0) * part, tip.1 + (tail.1 - tip.1) * part);
            ground.share(&Place::new(x, y, 0.0, 0.0).grown(pen * 2.0))
        }).sum::<f32>() / 11.0;
        let cost = out(tail) * 10.0 + out(tip) * 100.0 + over / way.area().max(1.0) * 50.0 + on * 60.0 + step as f32 * 0.01 + if long < full { 0.2 } else { 0.0 };
        if cost < best.0 {
            best = (cost, (tail, tip));
        }
    }
    best.1
}

/// The line from a place to where it is shown larger.
fn joined(picture: &mut RgbImage, from: &Place, to: &Place, pen: f32, color: [u8; 3]) {
    let (a, b) = (from.middle(), to.middle());
    let around = Place::new(a.0.min(b.0), a.1.min(b.1), (a.0 - b.0).abs(), (a.1 - b.1).abs());
    edged(picture, &around, pen, color, |x, y| {
        // Not over the place itself.
        let line = segment(x, y, a, b) - pen / 2.0;
        line.max(-rectangle(x, y, from, 0.0))
    });
}

/// Words on a ground of their own.
fn label(picture: &mut RgbImage, letters: &Letters, words: &Words, size: f32, color: [u8; 3]) {
    let (to, pad) = (&words.at, size * 0.4);
    edged(picture, to, size * 0.12, DARK, |x, y| rectangle(x, y, to, size * 0.25));
    // A bar in the color of what it belongs to.
    solid(picture, &Place::new(to.x, to.y + size * 0.25, size * 0.16, to.h - size * 0.5), color);
    for (i, line) in words.lines.iter().enumerate() {
        letters.write(picture, line, to.x + pad, to.y + pad * 0.7 + size * 1.25 * i as f32, size, WHITE);
    }
}

/// Words on a dark strip of this size, in one line or two and as large as
/// they fit; what is longer than that ends with dots.
pub fn strip(text: &str, w: u32, h: u32) -> Result<RgbImage, String> {
    let mut out = RgbImage::from_pixel(w.max(1), h.max(1), Rgb(DARK));
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.is_empty() {
        return Ok(out);
    }
    let letters = Letters::for_all(&format!("{text}…")).or_else(|_| Letters::for_all(&text))?;
    let (w, h) = (w as f32, h as f32);
    let room = (w - h).max(w * 0.5);
    let mut size = h * 0.42;
    let mut lines = letters.lines(&text, size, room);
    while (lines.len() > 2 || lines.len() == 2 && size > h * 0.32) && size > h * 0.24 {
        size *= 0.92;
        lines = letters.lines(&text, size, room);
    }
    if lines.len() > 2 {
        lines.truncate(2);
        lines[1].push('…');
    }
    let high = size * 1.25;
    let top = (h - high * lines.len() as f32) / 2.0;
    for (i, line) in lines.iter().enumerate() {
        letters.write(&mut out, line, (w - letters.width(line, size)) / 2.0, top + high * i as f32, size, WHITE);
    }
    Ok(out)
}

/// An address in its field, as it stands over a page. Of one that is too long
/// the middle is left out: where it leads and how it ends both count.
pub fn address(text: &str, w: u32, h: u32) -> Result<RgbImage, String> {
    let (w, h) = (w.max(1), h.max(1));
    let mut out = RgbImage::from_pixel(w, h, Rgb(DARK));
    let edge = h / 7;
    for y in edge..h - edge {
        for x in 2 * edge..w.saturating_sub(2 * edge) {
            out.put_pixel(x, y, Rgb(FIELD));
        }
    }
    let text = text.trim();
    if text.is_empty() {
        return Ok(out);
    }
    let letters = Letters::for_all(&format!("{text}…")).or_else(|_| Letters::for_all(text))?;
    let (high, size) = (h as f32, h as f32 * 0.5);
    let line = letters.without_middle(text, size, (w as f32 - 1.6 * high).max(high));
    letters.write(&mut out, &line, high * 0.8, (high - size * 1.05) / 2.0, size, WHITE);
    Ok(out)
}

/// The fonts that together have every letter that is needed.
#[derive(Clone)]
struct Letters {
    fonts: Arc<Vec<FontArc>>,
}

/// Those that were needed last: a film writes the same words many times.
static LAST: Mutex<Option<(Vec<char>, Letters)>> = Mutex::new(None);

/// The letters of these are joined or run from right to left: set one beside
/// the other they would be wrong.
fn joins(c: char) -> bool {
    matches!(u32::from(c), 0x0590..=0x0DFF | 0x0F00..=0x109F | 0x1780..=0x18AF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF)
}

/// Whether this font draws the letter.
pub(crate) fn has(font: &impl Font, c: char) -> bool {
    let id = font.glyph_id(c);
    id != GlyphId(0) && font.outline(id).is_some()
}

/// Letters that would each be named.
fn listed(of: &[char]) -> String {
    of.iter().take(12).collect()
}

impl Letters {
    fn for_all(text: &str) -> Result<Self, String> {
        let mut need: Vec<char> = text.chars().filter(|c| !c.is_whitespace() && !c.is_control()).collect();
        need.sort_unstable();
        need.dedup();
        let joined: Vec<char> = need.iter().copied().filter(|c| joins(*c)).collect();
        if !joined.is_empty() {
            return Err(format!("words in this script cannot be written on a picture here ({}): mark the place with a number and say what it means in the text beside the picture", listed(&joined)));
        }
        if let Some((_, last)) = LAST.lock().unwrap_or_else(|p| p.into_inner()).as_ref().filter(|(of, _)| *of == need) {
            return Ok(last.clone());
        }
        let all = need.clone();
        let fonts = fonts_with(&mut need);
        if !need.is_empty() {
            return Err(format!("no font on this computer has these letters: {}. Write it with others, or mark the place with a number and say what it means in the text beside the picture", listed(&need)));
        }
        let new = Self { fonts: Arc::new(fonts) };
        if !all.is_empty() {
            *LAST.lock().unwrap_or_else(|p| p.into_inner()) = Some((all, new.clone()));
        }
        Ok(new)
    }

    fn font(&self, c: char) -> Option<&FontArc> {
        self.fonts.iter().find(|f| has(*f, c)).or(self.fonts.first())
    }

    fn step(&self, c: char, size: f32) -> f32 {
        self.font(c).map_or(0.0, |f| f.as_scaled(PxScale::from(size)).h_advance(f.glyph_id(c)))
    }

    fn width(&self, line: &str, size: f32) -> f32 {
        line.chars().map(|c| self.step(c, size)).sum()
    }

    /// The text in one line of at most this width.
    fn without_middle(&self, text: &str, size: f32, most: f32) -> String {
        let all: Vec<(char, f32)> = text.chars().map(|c| (c, self.step(c, size))).collect();
        if all.iter().map(|(_, wide)| wide).sum::<f32>() <= most {
            return text.to_string();
        }
        let room = most - self.step('…', size);
        fn fit<'a>(of: impl Iterator<Item = &'a (char, f32)>, room: f32) -> usize {
            let mut had = 0.0;
            of.take_while(|one| {
                had += one.1;
                had <= room
            })
            .count()
        }
        let first = fit(all.iter(), room * 0.4);
        let last = fit(all[first..].iter().rev(), room * 0.6);
        let letters = |of: &[(char, f32)]| of.iter().map(|(c, _)| *c).collect::<String>();
        format!("{}…{}", letters(&all[..first]), letters(&all[all.len() - last..]))
    }

    /// The lines of a label, and how wide and high it is.
    fn block(&self, text: &str, size: f32, canvas: &Place) -> (Vec<String>, f32, f32) {
        let pad = size * 0.4;
        let lines = self.lines(text, size, (canvas.w * 0.42).max(size * 10.0).min(canvas.w - 2.0 * pad));
        let wide = lines.iter().map(|l| self.width(l, size)).fold(0.0, f32::max);
        let high = size * 1.25 * lines.len() as f32;
        (lines, wide + 2.0 * pad, high + 1.4 * pad)
    }

    /// Broken between words, or where one is too long, between letters.
    fn lines(&self, text: &str, size: f32, most: f32) -> Vec<String> {
        let mut out = Vec::new();
        for given in text.lines() {
            let mut line = String::new();
            for word in given.split_whitespace() {
                let joined = if line.is_empty() { word.to_string() } else { format!("{line} {word}") };
                if self.width(&joined, size) <= most {
                    line = joined;
                    continue;
                }
                if !line.is_empty() {
                    out.push(std::mem::take(&mut line));
                }
                for c in word.chars() {
                    if !line.is_empty() && self.width(&line, size) + self.step(c, size) > most {
                        out.push(std::mem::take(&mut line));
                    }
                    line.push(c);
                }
            }
            out.push(line);
        }
        out
    }

    /// `y` is the upper edge of the line.
    fn write(&self, picture: &mut RgbImage, line: &str, x: f32, y: f32, size: f32, color: [u8; 3]) {
        let mut pen = x;
        for c in line.chars() {
            let Some(font) = self.font(c) else { continue };
            let scaled = font.as_scaled(PxScale::from(size));
            // Fonts beside each other stand on one line.
            let base = y + size * 0.8;
            let glyph = font.glyph_id(c).with_scale_and_position(PxScale::from(size), point(pen, base));
            if let Some(drawn) = font.outline_glyph(glyph) {
                let from = drawn.px_bounds().min;
                drawn.draw(|gx, gy, share| {
                    let (px, py) = (from.x as i64 + i64::from(gx), from.y as i64 + i64::from(gy));
                    if px >= 0 && py >= 0 && px < i64::from(picture.width()) && py < i64::from(picture.height()) {
                        blend(picture.get_pixel_mut(px as u32, py as u32), color, share.clamp(0.0, 1.0));
                    }
                });
            }
            pen += scaled.h_advance(font.glyph_id(c));
        }
    }
}

/// Of a file that holds several fonts the first one.
fn font_in(file: &Path) -> Option<FontArc> {
    FontVec::try_from_vec_and_index(std::fs::read(file).ok()?, 0).ok().map(FontArc::from)
}

/// The fonts that together have these letters; those none has stay in `need`.
pub(crate) fn fonts_with(need: &mut Vec<char>) -> Vec<FontArc> {
    let mut fonts = Vec::new();
    for file in font_files() {
        if need.is_empty() {
            break;
        }
        let Some(font) = font_in(&file) else { continue };
        let before = need.len();
        need.retain(|c| !has(&font, *c));
        if need.len() < before {
            fonts.push(font);
        }
    }
    // The one Meccha brings along has the letters of English.
    let own = FontRef::try_from_slice(include_bytes!("../../browser/src/capture/aileron_subset.ttf"));
    if let Some(font) = own.ok().filter(|font| need.iter().any(|c| has(font, *c))) {
        need.retain(|c| !has(&font, *c));
        fonts.push(FontArc::from(font));
    }
    fonts
}

/// The first font that is `good`, those with the lowest `rank` of their file's
/// name before the others; one without a rank is not looked at.
pub(crate) fn first_font(rank: impl Fn(&str) -> Option<usize>, good: impl Fn(&FontArc) -> bool) -> Option<FontArc> {
    let mut files: Vec<(usize, PathBuf)> = font_files().into_iter().filter_map(|file| Some((rank(&file.file_name()?.to_string_lossy().to_lowercase())?, file))).collect();
    files.sort();
    files.iter().filter_map(|(_, file)| font_in(file)).find(good)
}

/// The fonts of this system: those for most languages first, then those for
/// Chinese, Japanese and Korean, then every other one.
fn font_files() -> Vec<PathBuf> {
    let from = |name: &str| std::env::var_os(name).map(PathBuf::from);
    let mut folders: Vec<PathBuf> = Vec::new();
    if cfg!(windows) {
        folders.extend(from("WINDIR").or_else(|| from("SystemRoot")).map(|w| w.join("Fonts")));
        folders.extend(from("LOCALAPPDATA").map(|l| l.join("Microsoft/Windows/Fonts")));
    } else if cfg!(target_os = "macos") {
        folders.extend(["/System/Library/Fonts", "/Library/Fonts"].map(PathBuf::from));
        folders.extend(from("HOME").map(|h| h.join("Library/Fonts")));
    } else {
        folders.extend(["/usr/share/fonts", "/usr/local/share/fonts", "/run/current-system/sw/share/X11/fonts"].map(PathBuf::from));
        folders.extend(from("HOME").map(|h| h.join(".local/share/fonts")));
    }
    let mut files = Vec::new();
    let mut depth = 0;
    while !folders.is_empty() && depth < 6 {
        let mut next = Vec::new();
        for entry in folders.iter().filter_map(|f| std::fs::read_dir(f).ok()).flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                next.push(path);
            } else if path.file_name().is_some_and(|n| n.to_string_lossy().starts_with("LastResort")) {
                // It draws a box for every letter there is.
            } else if path.extension().is_some_and(|e| ["ttf", "ttc", "otf", "otc"].iter().any(|k| e.eq_ignore_ascii_case(k))) {
                files.push(path);
            }
        }
        folders = next;
        depth += 1;
    }
    let rank = |path: &PathBuf| {
        let name = path.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
        const FIRST: &[&str] = &["segoeui.ttf", "helveticaneue.ttc", "helvetica.ttc", "arial.ttf", "notosans-regular.ttf", "dejavusans.ttf", "liberationsans-regular.ttf", "ubuntu-r.ttf", "arial unicode.ttf", "yugothm.ttc", "meiryo.ttc", "msyh.ttc", "malgun.ttf", "hiragino sans gb.ttc", "applesdgothicneo.ttc", "pingfang.ttc"];
        let known = FIRST.iter().position(|f| *f == name);
        let wide = ["cjk", "wqy", "droidsansfallback", "gothic", "nanum", "unifont"].iter().any(|k| name.contains(k));
        let plain = !["bold", "italic", "oblique", "black", "light", "thin", "mono", "serif", "emoji", "symbol"].iter().any(|k| name.contains(k));
        (known.unwrap_or(FIRST.len() + if wide { 0 } else if plain { 1 } else { 2 }), name)
    };
    files.sort_by_cached_key(rank);
    files
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mark(kind: Kind, at: [f32; 4], text: &str) -> Mark {
        Mark { kind, at: Place::new(at[0], at[1], at[2], at[3]), text: text.into(), color: None, times: None, snug: false }
    }

    /// Stripes, so that every pixel that stays can be told from one that is covered.
    fn ground(w: u32, h: u32, light: bool) -> RgbImage {
        RgbImage::from_fn(w, h, |x, y| {
            let v = if light { 235 } else { 25 } + ((x + y) % 9) as u8;
            Rgb([v, v, v])
        })
    }

    #[test]
    fn what_is_covered_is_gone_and_no_larger_part_shows_it() {
        let secret = [122, 63, 196];
        let mut p = ground(900, 600, true);
        solid(&mut p, &Place::new(300.0, 200.0, 180.0, 14.0), secret);
        let near = |p: &RgbImage| p.pixels().filter(|c| c.0.iter().zip(secret).all(|(a, b)| a.abs_diff(b) < 30)).count();
        assert!(near(&p) > 2_000);
        // The order they are given in does not matter.
        let marks = [mark(Kind::Inset, [280.0, 180.0, 240.0, 60.0], ""), mark(Kind::Box, [280.0, 180.0, 240.0, 60.0], ""), mark(Kind::Cover, [300.0, 200.0, 180.0, 14.0], "")];
        let lies = draw(&mut p, &marks).unwrap();
        assert_eq!(near(&p), 0);
        for (x, y) in [(300, 200), (479, 213), (390, 207)] {
            assert_eq!(p.get_pixel(x, y).0, [0, 0, 0]);
        }
        // The larger part lies beside the place and shows the black.
        assert_eq!(lies[0].within(&marks[0].at).area(), 0.0, "{lies:?}");
        let (x, y) = lies[0].middle();
        assert_eq!(p.get_pixel(x as u32, y as u32).0, [0, 0, 0]);
    }

    #[test]
    fn a_line_can_be_seen_on_light_and_on_dark() {
        for light in [true, false] {
            for kind in [Kind::Box, Kind::Circle, Kind::Arrow] {
                let before = ground(1_200, 800, light);
                let mut p = before.clone();
                let at = Place::new(500.0, 300.0, 120.0, 60.0);
                draw(&mut p, &[mark(kind, [at.x, at.y, at.w, at.h], "")]).unwrap();
                let seen = |c: [u8; 3]| p.pixels().filter(|q| q.0 == c).count();
                assert!(seen(RED) > 200 && seen(WHITE) > 50, "{kind:?} {light}");
                // What is meant stays as it was.
                for y in 302..358 {
                    for x in 502..618 {
                        assert_eq!(p.get_pixel(x, y), before.get_pixel(x, y), "{kind:?} at {x}, {y}");
                    }
                }
            }
        }
    }

    #[test]
    fn marks_go_by_the_size_of_the_picture() {
        let red = |w: u32, h: u32| {
            let mut p = ground(w, h, true);
            let (w, h) = (w as f32, h as f32);
            draw(&mut p, &[mark(Kind::Box, [w * 0.4, h * 0.4, w * 0.1, h * 0.1], "")]).unwrap();
            // How thick the line is, in the middle of its left side.
            (0..p.width()).filter(|x| p.get_pixel(*x, (h * 0.45) as u32).0 == RED).count() / 2
        };
        let (small, large) = (red(960, 540), red(3_840, 2_160));
        assert!(large >= small * 3 && small >= 2, "{small} {large}");
    }

    #[test]
    fn a_place_at_the_edge_is_marked_in_the_picture() {
        for at in [[0.0, 0.0, 40.0, 30.0], [760.0, 570.0, 40.0, 30.0], [790.0, 0.0, 400.0, 900.0]] {
            for kind in [Kind::Box, Kind::Circle, Kind::Arrow, Kind::Number, Kind::Label, Kind::Inset] {
                let mut p = ground(800, 600, true);
                let lies = draw(&mut p, &[mark(kind, at, "7")]).unwrap();
                assert!(p.pixels().any(|c| c.0 == RED), "{kind:?} {at:?} {lies:?}");
            }
        }
        let e = draw(&mut ground(800, 600, true), &[mark(Kind::Box, [900.0, 10.0, 20.0, 20.0], "")]).unwrap_err();
        assert!(e.contains("is not in the picture (800 by 600)"), "{e}");
    }

    /// Points of a dark label that are more light than dark: a thin letter has
    /// few that are white through and through.
    fn lit(p: &RgbImage, at: &Place) -> usize {
        p.enumerate_pixels().filter(|(x, y, c)| (at.x..at.right()).contains(&(*x as f32)) && (at.y..at.bottom()).contains(&(*y as f32)) && c.0.iter().all(|v| *v > 128)).count()
    }

    #[test]
    fn words_keep_clear_of_the_places() {
        let mut p = ground(1_000, 700, true);
        let marks = [mark(Kind::Label, [100.0, 300.0, 200.0, 40.0], "Press here first"), mark(Kind::Box, [100.0, 250.0, 200.0, 40.0], "This one is wrong"), mark(Kind::Number, [320.0, 300.0, 60.0, 40.0], "2")];
        let lies = draw(&mut p, &marks).unwrap();
        for m in &marks {
            assert!(lies[0].within(&m.at).area() < 1.0 && lies[2].within(&m.at).area() < 1.0, "{lies:?}");
        }
        assert!(lit(&p, &lies[0]) > 150);
    }

    // A form: what is written goes beside it, where nothing stands, and an
    // arrow comes from there. On dark ground it is the same.
    #[test]
    fn words_and_arrows_come_where_the_picture_is_empty() {
        for light in [true, false] {
            let mut p = ground(1_000, 600, light);
            let ink = if light { [90; 3] } else { [150; 3] };
            // Rows close to each other on the left, and text below.
            for y in (20..260).step_by(40) {
                outline(&mut p, &Place::new(150.0, y as f32, 300.0, 32.0), 1.0, ink);
            }
            for x in (150..450).step_by(6) {
                solid(&mut p, &Place::new(x as f32, 270.0, 3.0, 120.0), ink);
            }
            let before = p.clone();
            let marks = [mark(Kind::Label, [150.0, 100.0, 300.0, 32.0], "Here"), mark(Kind::Arrow, [150.0, 220.0, 300.0, 32.0], "")];
            let plan = Plan::new(&p, &Ink::of(&p), &Place::new(0.0, 0.0, 1_000.0, 600.0), &marks, 1.5).unwrap();
            let lies = plan.lies();
            assert_eq!(Ink::of(&before).share(&lies[0]), 0.0, "{light} {lies:?}");
            assert!(lies[0].away(&marks[0].at) < 40.0, "{light} {lies:?}");
            assert!(plan.clear);
            let How::Arrow { tail, .. } = plan.laid[1].how else { panic!() };
            assert!(!(150.0..450.0).contains(&tail.0), "{light} {tail:?}");
            // One alone is drawn where it would be with the others.
            let mut one = before.clone();
            plan.paint(&mut one, |i| i == 0);
            plan.paint(&mut p, |_| true);
            let (x, y) = lies[0].middle();
            assert!(one != before && one != p && one.get_pixel(x as u32, y as u32) == p.get_pixel(x as u32, y as u32));
        }
    }

    // A list of requests: what is around one row leaves the rows above and
    // below to be read, also where two that are close are marked.
    #[test]
    fn a_line_around_a_row_lies_between_the_rows() {
        for light in [true, false] {
            let mut p = ground(1_000, 620, light);
            let ink = if light { [40; 3] } else { [210; 3] };
            for row in 0..12 {
                for x in (9..280).step_by(7) {
                    solid(&mut p, &Place::new(x as f32, (5 + row * 21) as f32, 2.0, 12.0), ink);
                }
            }
            let before = p.clone();
            let marks = [mark(Kind::Box, [0.0, 84.0, 290.0, 24.0], "The first"), mark(Kind::Box, [0.0, 126.0, 290.0, 24.0], "And this")];
            draw(&mut p, &marks).unwrap();
            for row in 0..12 {
                let stands = (5 + row * 21..17 + row * 21).flat_map(|y| (9..280).step_by(7).map(move |x| (x as u32, y as u32)));
                assert!(stands.into_iter().all(|(x, y)| p.get_pixel(x, y) == before.get_pixel(x, y)), "{light}: row {row}");
            }
            assert!(p.pixels().filter(|c| c.0 == RED).count() > 500, "{light}");
        }
    }

    #[test]
    fn a_letter_that_is_missing_is_said() {
        let mut p = ground(400, 300, true);
        let before = p.clone();
        let e = draw(&mut p, &[mark(Kind::Label, [10.0, 10.0, 50.0, 20.0], "Hier \u{10FFFD}")]).unwrap_err();
        assert!(e.contains('\u{10FFFD}') && !e.contains('H'), "{e}");
        let e = draw(&mut p, &[mark(Kind::Label, [10.0, 10.0, 50.0, 20.0], "\u{0633}\u{0644}\u{0627}\u{0645}")]).unwrap_err();
        assert!(e.contains("mark the place with a number"), "{e}");
        assert_eq!(p, before, "nothing was drawn");
    }

    #[test]
    fn a_strip_holds_short_and_long_words() {
        for text in ["Save", "Choose the berth, and look whether the boat is short enough for the inner basin before you go on to the next step, which is the last"] {
            match strip(text, 760, 48) {
                Ok(s) => {
                    let lit: Vec<(u32, u32)> = s.enumerate_pixels().filter(|(_, _, p)| p.0[0] > 200).map(|(x, y, _)| (x, y)).collect();
                    assert!(lit.len() > 40 && lit.iter().all(|(x, y)| (2..758).contains(x) && (1..47).contains(y)), "{text}");
                }
                Err(e) => println!("skipped: {e}"),
            }
        }
        assert!(strip("", 100, 20).unwrap().pixels().all(|p| p.0 == DARK));
    }

    #[test]
    fn an_address_shows_where_it_leads_and_how_it_ends() {
        let long = format!("http://127.0.0.1:5000/chart?{}&file=....//sealed/flag.txt", "a=1&".repeat(200));
        let letters = Letters::for_all(&long).unwrap();
        let line = letters.without_middle(&long, 20.0, 900.0);
        assert!(line.starts_with("http://127.0.0.1:5000/") && line.ends_with("file=....//sealed/flag.txt") && line.contains('…'), "{line}");
        assert!(letters.width(&line, 20.0) <= 900.0 && letters.width(&line, 20.0) > 800.0);
        assert_eq!(letters.without_middle("http://a.example/b", 20.0, 900.0), "http://a.example/b");
        for text in [long.as_str(), "http://a.example/b"] {
            let bar = address(text, 1440, 48).unwrap();
            let lit: Vec<(u32, u32)> = bar.enumerate_pixels().filter(|(_, _, p)| p.0[0] > 200).map(|(x, y, _)| (x, y)).collect();
            assert!(lit.len() > 40 && lit.iter().all(|(x, y)| (20..1420).contains(x) && (6..42).contains(y)), "{text}");
        }
        assert!(address("", 300, 10).unwrap().pixels().all(|p| p.0 == DARK || p.0 == FIELD));
        assert!(address("x", 1, 1).is_ok());
    }

    /// Of the languages this system has fonts for.
    #[test]
    fn words_of_other_languages_are_written_with_the_fonts_there_are() {
        for text in ["Größe, déjà vu", "Zażółć gęślą", "Нажмите сюда", "ここを押す"] {
            let mut p = ground(900, 400, true);
            match draw(&mut p, &[mark(Kind::Label, [40.0, 40.0, 80.0, 30.0], text)]) {
                Ok(lies) => assert!(lit(&p, &lies[0]) > 150, "{text}"),
                Err(e) => {
                    println!("{text}: {e}");
                    assert!(e.contains("no font on this computer has these letters"), "{e}");
                }
            }
        }
    }
}
