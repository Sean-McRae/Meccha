//! One picture shown many times: printed on a canvas, framed, cropped,
//! recolored, made smaller. However often a page repeats it, it is one
//! picture to learn from.
//!
//! The middle of one is looked for in the other, at any size and place:
//! first in very small copies of both, then the best places again with the
//! fine detail compared too. Blurred light and dark agree by chance, edges
//! and texture do not.

use crate::picture;
use image::{imageops, RgbaImage};
use std::path::PathBuf;

/// How well the fine detail has to agree. Measured on pictures from real
/// searches: of the copies on cloth, on cases and in frames all but one reach
/// 0.65 to 0.9 with the nearest other copy; what only looks alike, 0.61.
const SAME: f32 = 0.65;
/// The long side of the small copy a picture is searched in.
const COARSE: f32 = 32.0;
/// The long side of the piece whose detail is compared.
const FINE: f32 = 40.0;
/// How many places are looked at closely.
const PLACES: usize = 4;

/// Brightness, row by row.
#[derive(Clone)]
struct Grey {
    w: usize,
    h: usize,
    px: Vec<f32>,
}

impl Grey {
    fn of(img: &RgbaImage) -> Grey {
        let light = |p: &image::Rgba<u8>| {
            let l = p[0] as f32 * 0.299 + p[1] as f32 * 0.587 + p[2] as f32 * 0.114;
            let a = p[3] as f32 / 255.0;
            l * a + 255.0 * (1.0 - a)
        };
        Grey { w: img.width() as usize, h: img.height() as usize, px: img.pixels().map(light).collect() }
    }

    /// Each new pixel is the mean of what it covers.
    fn sized(&self, w: f32, h: f32) -> Grey {
        let (w, h) = ((w.round() as usize).clamp(1, self.w), (h.round() as usize).clamp(1, self.h));
        let mut px = Vec::with_capacity(w * h);
        for y in 0..h {
            let (y0, y1) = (y * self.h / h, ((y + 1) * self.h / h).max(y * self.h / h + 1));
            for x in 0..w {
                let (x0, x1) = (x * self.w / w, ((x + 1) * self.w / w).max(x * self.w / w + 1));
                let sum: f32 = (y0..y1).map(|r| self.px[r * self.w + x0..r * self.w + x1].iter().sum::<f32>()).sum();
                px.push(sum / ((y1 - y0) * (x1 - x0)) as f32);
            }
        }
        Grey { w, h, px }
    }

    fn cut(&self, x: usize, y: usize, w: usize, h: usize) -> Grey {
        Grey { w, h, px: (y..y + h).flat_map(|r| self.px[r * self.w + x..r * self.w + x + w].iter().copied()).collect() }
    }

    /// The share of it that shows something: small squares that are not even.
    fn filled(&self) -> f32 {
        const SIDE: usize = 8;
        let (mut all, mut some) = (0, 0);
        for y in (0..self.h).step_by(SIDE) {
            for x in (0..self.w).step_by(SIDE) {
                let square = self.cut(x, y, SIDE.min(self.w - x), SIDE.min(self.h - y));
                all += 1;
                some += usize::from(centred(&square.px).1 > 3.0 * (square.px.len() as f32).sqrt());
            }
        }
        some as f32 / all.max(1) as f32
    }

    /// What is left without the soft light and dark.
    fn detail(&self) -> Vec<f32> {
        let mut out = Vec::with_capacity(self.px.len());
        for y in 1..self.h.saturating_sub(1) {
            for x in 1..self.w.saturating_sub(1) {
                let mean: f32 = (y - 1..=y + 1).map(|r| self.px[r * self.w + x - 1..=r * self.w + x + 1].iter().sum::<f32>()).sum::<f32>() / 9.0;
                out.push(self.px[y * self.w + x] - mean);
            }
        }
        out
    }
}

fn centred(v: &[f32]) -> (Vec<f32>, f32) {
    let mean = v.iter().sum::<f32>() / v.len().max(1) as f32;
    let out: Vec<f32> = v.iter().map(|x| x - mean).collect();
    let size = out.iter().map(|x| x * x).sum::<f32>().sqrt();
    (out, size)
}

/// -1 to 1, whatever the brightness and contrast.
fn agree(a: &[f32], b: &[f32]) -> f32 {
    let ((a, sa), (b, sb)) = (centred(a), centred(b));
    a.iter().zip(&b).map(|(x, y)| x * y).sum::<f32>() / (sa * sb + 1e-6)
}

/// Every place `piece` could lie in `within`, inside the given range of
/// corners: how well it agrees there.
fn places(within: &Grey, piece: &Grey, xs: (usize, usize), ys: (usize, usize)) -> Vec<(f32, usize, usize)> {
    if piece.w > within.w || piece.h > within.h {
        return Vec::new();
    }
    let (p, size) = centred(&piece.px);
    let n = p.len() as f32;
    let mut out = Vec::new();
    for y in ys.0..=ys.1.min(within.h - piece.h) {
        for x in xs.0..=xs.1.min(within.w - piece.w) {
            let (mut sum, mut squares, mut cross) = (0.0f32, 0.0f32, 0.0f32);
            for r in 0..piece.h {
                let row = &within.px[(y + r) * within.w + x..][..piece.w];
                for (v, q) in row.iter().zip(&p[r * piece.w..]) {
                    sum += v;
                    squares += v * v;
                    cross += v * q;
                }
            }
            let there = (squares - sum * sum / n).max(0.0).sqrt();
            // An even area agrees with anything.
            if there > size * 0.2 {
                out.push((cross / (there * size + 1e-6), x, y));
            }
        }
    }
    out
}

/// Whether the middle of `a` is somewhere in `b`.
fn shown_in(a: &Grey, b: &Grey) -> bool {
    let (cw, ch) = (a.w / 2, a.h / 2);
    if cw < 8 || ch < 8 {
        return false;
    }
    let middle = a.cut(a.w / 4, a.h / 4, cw, ch);
    let (cw, ch) = (cw as f32, ch as f32);
    let (long, whole) = (cw.max(ch), b.w.max(b.h) as f32);
    let k = (COARSE / whole).min(1.0);
    let small = b.sized(b.w as f32 * k, b.h as f32 * k);
    let mut hits: Vec<(f32, f32, f32, f32)> = Vec::new();
    let mut side = whole * k * 0.95;
    while side >= 6.0 {
        let s = side / long;
        let piece = middle.sized(cw * s, ch * s);
        if s <= 1.0 && piece.w.min(piece.h) >= 4 && centred(&piece.px).1 > 4.0 * (piece.px.len() as f32).sqrt() {
            let mut all = places(&small, &piece, (0, small.w), (0, small.h));
            all.sort_by(|x, y| y.0.total_cmp(&x.0));
            // The middle of the place, and its size, in pixels of `b`.
            hits.extend(all.iter().take(2).map(|(z, x, y)| (*z, (*x as f32 + piece.w as f32 / 2.0) / k, (*y as f32 + piece.h as f32 / 2.0) / k, side / k)));
        }
        side *= 0.88;
    }
    hits.sort_by(|x, y| y.0.total_cmp(&x.0));
    for (_, x, y, side) in hits.into_iter().take(PLACES).filter(|h| h.0 > 0.6) {
        // Both at the size where the piece is as large as it is compared.
        let q = (FINE / side).min(1.0);
        let near = b.sized(b.w as f32 * q, b.h as f32 * q);
        let slack = (q / k).ceil() + 1.0;
        for grow in [0.9, 0.95, 1.0, 1.05, 1.1] {
            let s = side * grow * q / long;
            let piece = middle.sized(cw * s, ch * s);
            if s > 1.0 || piece.px.len() < 150 {
                continue;
            }
            let from = |mid: f32, len: usize| (mid * q - len as f32 / 2.0 - slack).max(0.0) as usize;
            let (x0, y0, more) = (from(x, piece.w), from(y, piece.h), slack as usize * 2 + 1);
            let Some((z, px, py)) = places(&near, &piece, (x0, x0 + more), (y0, y0 + more)).into_iter().max_by(|a, b| a.0.total_cmp(&b.0)) else { continue };
            if z >= SAME && agree(&piece.detail(), &near.cut(px, py, piece.w, piece.h).detail()) >= SAME {
                return true;
            }
        }
    }
    false
}

struct Seen {
    grey: Grey,
    /// How much of it shows something, in its own pixels, and how well that
    /// fills it: the picture itself does, a shirt or a wall with it does not.
    shows: f32,
    /// Drawn pixel by pixel: few colors, or cut out. Pieces of one hand
    /// share parts there; only the whole of one tells a copy.
    drawn: bool,
    bytes: Vec<u8>,
}

fn seen(path: &PathBuf) -> Option<Seen> {
    let bytes = std::fs::read(path).ok()?;
    let img = image::load_from_memory(&bytes).ok()?.to_rgba8();
    let area = img.width() as f32 * img.height() as f32;
    let mut colors = std::collections::HashSet::new();
    let few = img.pixels().all(|p| colors.len() <= 256 && (colors.insert(*p) || true)) && colors.len() <= 256;
    let drawn = few || img.pixels().any(|p| p[3] < 128);
    // Enough to compare by, and quick to go through.
    let k = 320.0 / img.width().max(img.height()) as f32;
    let small = if k < 1.0 { imageops::thumbnail(&img, ((img.width() as f32 * k) as u32).max(1), ((img.height() as f32 * k) as u32).max(1)) } else { img };
    let grey = Grey::of(&small);
    let shows = area * grey.filled().powi(2);
    Some(Seen { grey, shows, drawn, bytes })
}

/// For each picture, the one that stands for it: itself, or the copy that
/// shows the same thing in the most detail.
pub fn originals(files: &[PathBuf]) -> Vec<usize> {
    let all: Vec<Option<Seen>> = files.iter().map(seen).collect();
    let mut group: Vec<usize> = (0..files.len()).collect();
    for i in 0..files.len() {
        for j in 0..i {
            let (Some(a), Some(b)) = (&all[i], &all[j]) else { continue };
            if group[i] == group[j] {
                continue;
            }
            let same = a.bytes == b.bytes || if a.drawn && b.drawn {
                let follows = |x: &Seen, y: &Seen| picture::small(&x.bytes).and_then(|x| picture::follows(&x, &y.bytes)).unwrap_or(0.0) >= crate::set::TAKEN;
                follows(a, b) && follows(b, a)
            } else {
                shown_in(&a.grey, &b.grey) || shown_in(&b.grey, &a.grey)
            };
            if same {
                let (from, to) = (group[j], group[i]);
                group.iter_mut().filter(|g| **g == from).for_each(|g| *g = to);
            }
        }
    }
    let shows = |i: usize| all[i].as_ref().map_or(0.0, |s| s.shows);
    (0..files.len())
        .map(|i| (0..files.len()).filter(|k| group[*k] == group[i]).max_by(|a, b| shows(*a).total_cmp(&shows(*b)).then(b.cmp(a))).unwrap_or(i))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    /// A scene with something to see everywhere, different for each seed.
    pub(crate) fn scene(w: u32, h: u32, seed: u32) -> RgbaImage {
        let mut img = RgbaImage::from_pixel(w, h, Rgba([40, 50, 70, 255]));
        let mut n = seed.wrapping_mul(2_654_435_761).wrapping_add(17);
        let mut next = |most: u32| {
            n ^= n << 13;
            n ^= n >> 17;
            n ^= n << 5;
            n % most.max(1)
        };
        for _ in 0..90 {
            let (x, y, bw, bh) = (next(w), next(h), next(w / 6) + w / 40, next(h / 6) + h / 40);
            let color = Rgba([next(256) as u8, next(256) as u8, next(256) as u8, 255]);
            for (px, py) in (x..(x + bw).min(w)).flat_map(|px| (y..(y + bh).min(h)).map(move |py| (px, py))) {
                img.put_pixel(px, py, color);
            }
        }
        // As a camera saves it: no two pixels quite alike.
        for (x, y, p) in img.enumerate_pixels_mut() {
            p[0] = p[0].saturating_add((x * 7 % 13) as u8);
            p[1] = p[1].saturating_add((y * 5 % 11) as u8);
            p[2] = p[2].saturating_add(((x + y) * 3 % 17) as u8);
        }
        img
    }

    #[test]
    fn a_print_a_frame_a_crop_and_a_tint_are_the_one_picture_they_show() {
        let dir = std::env::temp_dir().join(format!("meccha-copies-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let save = |name: &str, img: &RgbaImage| {
            let path = dir.join(name);
            img.save(&path).unwrap();
            path
        };
        let own = scene(600, 400, 1);
        let mut framed = RgbaImage::from_pixel(700, 700, Rgba([250, 250, 250, 255]));
        imageops::overlay(&mut framed, &imageops::thumbnail(&own, 420, 280), 140, 190);
        let small = imageops::thumbnail(&own, 180, 120);
        let crop = imageops::crop_imm(&own, 90, 40, 400, 330).to_image();
        let mut tint = own.clone();
        tint.pixels_mut().for_each(|p| *p = Rgba([p[0] / 2 + 60, p[1] / 3, p[2] / 2 + 20, 255]));
        let mut bag = RgbaImage::from_pixel(660, 660, Rgba([250, 250, 250, 255]));
        imageops::overlay(&mut bag, &imageops::thumbnail(&crop, 460, 380), 100, 240);
        let files = [save("framed.png", &framed), save("other.png", &scene(600, 400, 2)), save("small.png", &small), save("own.png", &own), save("crop.png", &crop), save("tint.png", &tint), save("third.png", &scene(500, 420, 3)), save("bag.png", &bag)];
        let stands = originals(&files);
        assert_eq!((stands[1], stands[6]), (1, 6), "{stands:?}");
        let one = stands[3];
        assert!(one == 3 || one == 5, "{stands:?}");
        assert!([0, 2, 4, 5, 7].iter().all(|i| stands[*i] == one), "{stands:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `MECCHA_PICTURES=folder`: what a real search brought.
    #[test]
    #[ignore = "reads a folder of pictures"]
    fn pictures_of_a_real_search() {
        let Ok(dir) = std::env::var("MECCHA_PICTURES") else { return };
        let mut files: Vec<PathBuf> = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()).filter(|p| !p.ends_with("sheet.png")).collect();
        files.sort();
        let began = std::time::Instant::now();
        let stands = originals(&files);
        println!("{:?}", began.elapsed());
        for (i, s) in stands.iter().enumerate().filter(|(i, s)| i != *s) {
            println!("{} is {}", files[i].file_name().unwrap().to_string_lossy(), files[*s].file_name().unwrap().to_string_lossy());
        }
    }
}
