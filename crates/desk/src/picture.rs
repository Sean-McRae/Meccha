//! Pictures of the screen: cut, made smaller, marked, told apart.

use crate::{Rect, Result};
use base64::Engine;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Three bytes a pixel, row after row.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Picture {
    pub w: u32,
    pub h: u32,
    pub rgb: Vec<u8>,
}

/// Cells across and down in [`Picture::coarse`].
pub const CELLS: usize = 48;

/// Over a pipe a picture goes as a PNG in base64.
impl Serialize for Picture {
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        let png = self.png().map_err(serde::ser::Error::custom)?;
        s.serialize_str(&base64::engine::general_purpose::STANDARD.encode(png))
    }
}

impl<'de> Deserialize<'de> for Picture {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        let png = base64::engine::general_purpose::STANDARD.decode(text.trim()).map_err(serde::de::Error::custom)?;
        Picture::read(&png).map_err(serde::de::Error::custom)
    }
}

impl Picture {
    pub fn new(w: u32, h: u32) -> Picture {
        Picture { w, h, rgb: vec![0; w as usize * h as usize * 3] }
    }

    /// From four bytes a pixel, blue first, rows of `stride` bytes.
    pub fn from_bgra(w: u32, h: u32, stride: usize, data: &[u8]) -> Picture {
        Self::from_four(w, h, stride, data, [2, 1, 0])
    }

    /// From four bytes a pixel, red first.
    pub fn from_rgba(w: u32, h: u32, stride: usize, data: &[u8]) -> Picture {
        Self::from_four(w, h, stride, data, [0, 1, 2])
    }

    fn from_four(w: u32, h: u32, stride: usize, data: &[u8], at: [usize; 3]) -> Picture {
        let mut rgb = Vec::with_capacity(w as usize * h as usize * 3);
        for row in data.chunks(stride.max(1)).take(h as usize) {
            for p in row.chunks_exact(4).take(w as usize) {
                rgb.extend_from_slice(&[p[at[0]], p[at[1]], p[at[2]]]);
            }
        }
        rgb.resize(w as usize * h as usize * 3, 0);
        Picture { w, h, rgb }
    }

    pub fn read(bytes: &[u8]) -> Result<Picture> {
        let img = image::load_from_memory(bytes).map_err(|e| format!("could not read the picture: {e}"))?.into_rgb8();
        Ok(Picture { w: img.width(), h: img.height(), rgb: img.into_raw() })
    }

    pub fn png(&self) -> Result<Vec<u8>> {
        let bad = |e: png::EncodingError| format!("could not write the picture: {e}");
        let mut out = Vec::new();
        let mut enc = png::Encoder::new(&mut out, self.w.max(1), self.h.max(1));
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::Fast);
        let mut w = enc.write_header().map_err(bad)?;
        if self.rgb.is_empty() {
            w.write_image_data(&[0, 0, 0]).map_err(bad)?;
        } else {
            w.write_image_data(&self.rgb).map_err(bad)?;
        }
        w.finish().map_err(bad)?;
        Ok(out)
    }

    /// The part at `r`, as far as there is one.
    pub fn cut(&self, r: Rect) -> Picture {
        let r = r.meet(&Rect::new(0, 0, self.w as i32, self.h as i32));
        let mut out = Vec::with_capacity(r.area() as usize * 3);
        for y in r.y..r.y + r.h {
            let at = (y as usize * self.w as usize + r.x as usize) * 3;
            out.extend_from_slice(&self.rgb[at..at + r.w as usize * 3]);
        }
        Picture { w: r.w as u32, h: r.h as u32, rgb: out }
    }

    /// The part of a picture of `all` that shows `part`.
    pub fn of(&self, all: &Rect, part: &Rect) -> Picture {
        let (kx, ky) = (self.w as f64 / all.w.max(1) as f64, self.h as f64 / all.h.max(1) as f64);
        self.cut(Rect::new(((part.x - all.x) as f64 * kx) as i32, ((part.y - all.y) as f64 * ky) as i32, (part.w as f64 * kx) as i32, (part.h as f64 * ky) as i32))
    }

    /// At most `side` pixels on the longer side; never larger than it is.
    pub fn within(self, side: u32) -> Picture {
        let long = self.w.max(self.h);
        if long <= side || long == 0 {
            return self;
        }
        let k = side as f64 / long as f64;
        let (w, h) = (((self.w as f64 * k).round() as u32).max(1), ((self.h as f64 * k).round() as u32).max(1));
        let Some(img) = image::RgbImage::from_raw(self.w, self.h, self.rgb) else { return Picture::new(w, h) };
        let small = image::imageops::resize(&img, w, h, image::imageops::FilterType::Triangle);
        Picture { w, h, rgb: small.into_raw() }
    }

    /// Every pixel as `times` by `times` of them.
    pub fn larger(self, times: u32) -> Picture {
        if times <= 1 || self.rgb.is_empty() {
            return self;
        }
        let k = times as usize;
        let mut out = Vec::with_capacity(self.rgb.len() * k * k);
        for row in self.rgb.chunks_exact(self.w as usize * 3) {
            let wide: Vec<u8> = row.chunks_exact(3).flat_map(|p| p.repeat(k)).collect();
            for _ in 0..k {
                out.extend_from_slice(&wide);
            }
        }
        Picture { w: self.w * times, h: self.h * times, rgb: out }
    }

    /// The mean brightness of [`CELLS`] by [`CELLS`] parts: enough to tell
    /// whether something changed and small enough to compare often.
    pub fn coarse(&self) -> Vec<u8> {
        let (w, h) = (self.w as usize, self.h as usize);
        if w == 0 || h == 0 {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(CELLS * CELLS);
        for cy in 0..CELLS {
            let (y0, y1) = (cy * h / CELLS, ((cy + 1) * h / CELLS).max(cy * h / CELLS + 1).min(h));
            for cx in 0..CELLS {
                let (x0, x1) = (cx * w / CELLS, ((cx + 1) * w / CELLS).max(cx * w / CELLS + 1).min(w));
                let (mut sum, mut n) = (0u32, 0u32);
                // Every pixel across, every other row: thin lines count.
                for y in (y0..y1).step_by(2) {
                    let row = &self.rgb[(y * w + x0) * 3..(y * w + x1) * 3];
                    for p in row.chunks_exact(3) {
                        sum += (p[0] as u32 * 2 + p[1] as u32 * 5 + p[2] as u32) >> 3;
                        n += 1;
                    }
                }
                out.push((sum / n.max(1)) as u8);
            }
        }
        out
    }

    /// The same with exactly so many pixels.
    pub fn sized(self, w: u32, h: u32) -> Picture {
        if (self.w, self.h) == (w, h) || self.w == 0 || self.h == 0 {
            return self;
        }
        let mut rgb = Vec::with_capacity(w as usize * h as usize * 3);
        let across: Vec<usize> = (0..w as usize).map(|x| x * self.w as usize / w as usize * 3).collect();
        for y in 0..h as usize {
            let row = y * self.h as usize / h as usize * self.w as usize * 3;
            for x in &across {
                rgb.extend_from_slice(&self.rgb[row + x..row + x + 3]);
            }
        }
        Picture { w, h, rgb }
    }

    /// Put another picture on this one, its corner there.
    pub fn lay(&mut self, other: &Picture, x: i32, y: i32) {
        let part = Rect::new(x, y, other.w as i32, other.h as i32).meet(&Rect::new(0, 0, self.w as i32, self.h as i32));
        for row in part.y..part.y + part.h {
            let to = (row as usize * self.w as usize + part.x as usize) * 3;
            let from = ((row - y) as usize * other.w as usize + (part.x - x) as usize) * 3;
            let n = part.w as usize * 3;
            self.rgb[to..to + n].copy_from_slice(&other.rgb[from..from + n]);
        }
    }

    /// Whether the eye would see that something is different.
    pub fn differs(&self, other: &Picture) -> bool {
        (self.w, self.h) != (other.w, other.h) || self.rgb.chunks_exact(3).zip(other.rgb.chunks_exact(3)).filter(|(a, b)| a.iter().zip(*b).any(|(a, b)| a.abs_diff(*b) > 24)).take(6).count() > 5
    }

    /// Where this picture is different from one of the same size, as few
    /// places as describe it.
    pub fn changes(&self, was: &Picture) -> Vec<Rect> {
        const TILE: usize = 16;
        let (w, h) = (self.w as usize, self.h as usize);
        if (was.w, was.h) != (self.w, self.h) || w == 0 {
            return vec![Rect::new(0, 0, self.w as i32, self.h as i32)];
        }
        let mut out: Vec<Rect> = Vec::new();
        for top in (0..h).step_by(TILE) {
            let bottom = (top + TILE).min(h);
            let rows = top * w * 3..bottom * w * 3;
            // Most of a screen stays as it is: whole rows are told at once.
            if self.rgb[rows.clone()] == was.rgb[rows] {
                continue;
            }
            for left in (0..w).step_by(TILE) {
                let right = (left + TILE).min(w);
                let other = (top..bottom).any(|y| {
                    let (a, b) = ((y * w + left) * 3, (y * w + right) * 3);
                    self.rgb[a..b] != was.rgb[a..b] && self.rgb[a..b].iter().zip(&was.rgb[a..b]).any(|(a, b)| a.abs_diff(*b) > 12)
                });
                if other {
                    let mut r = Rect::new(left as i32, top as i32, (right - left) as i32, (bottom - top) as i32);
                    // Together with whatever it is next to.
                    let near = |a: &Rect, b: &Rect| !Rect::new(a.x - 17, a.y - 17, a.w + 34, a.h + 34).meet(b).empty();
                    while let Some(i) = out.iter().position(|o| near(o, &r)) {
                        r = r.join(&out.swap_remove(i));
                    }
                    out.push(r);
                }
            }
        }
        out
    }

    /// Nothing but one color: what a protected window or a dark screen gives.
    pub fn plain(&self) -> bool {
        self.rgb.chunks_exact(3).skip(1).step_by(7).all(|p| p == &self.rgb[..3])
    }

    fn dot(&mut self, x: i32, y: i32, c: [u8; 3]) {
        if x >= 0 && y >= 0 && (x as u32) < self.w && (y as u32) < self.h {
            let at = (y as usize * self.w as usize + x as usize) * 3;
            self.rgb[at..at + 3].copy_from_slice(&c);
        }
    }

    fn fill(&mut self, r: Rect, c: [u8; 3]) {
        let r = r.meet(&Rect::new(0, 0, self.w as i32, self.h as i32));
        for y in r.y..r.y + r.h {
            for x in r.x..r.x + r.w {
                self.dot(x, y, c);
            }
        }
    }

    /// A frame around `r`.
    pub fn outline(&mut self, r: Rect) {
        let c = [255, 40, 200];
        self.fill(Rect::new(r.x, r.y, r.w, 1), c);
        self.fill(Rect::new(r.x, r.y + r.h - 1, r.w, 1), c);
        self.fill(Rect::new(r.x, r.y, 1, r.h), c);
        self.fill(Rect::new(r.x + r.w - 1, r.y, 1, r.h), c);
    }

    /// A frame around `r` with a number at its corner.
    pub fn mark(&mut self, r: Rect, number: u32) {
        const COLORS: [[u8; 3]; 6] = [[214, 40, 40], [20, 110, 220], [10, 130, 60], [170, 60, 190], [190, 90, 0], [0, 120, 130]];
        let c = COLORS[number as usize % COLORS.len()];
        self.fill(Rect::new(r.x, r.y, r.w, 1), c);
        self.fill(Rect::new(r.x, r.y + r.h - 1, r.w, 1), c);
        self.fill(Rect::new(r.x, r.y, 1, r.h), c);
        self.fill(Rect::new(r.x + r.w - 1, r.y, 1, r.h), c);
        let text = number.to_string();
        let (tw, th) = (text.len() as i32 * 8 + 3, 13);
        // Above it where there is room, else inside.
        let (x, y) = (r.x.clamp(0, (self.w as i32 - tw).max(0)), if r.y >= th { r.y - th } else { r.y.max(0) });
        self.fill(Rect::new(x, y, tw, th), c);
        for (i, d) in text.bytes().enumerate() {
            let rows = DIGITS[(d - b'0') as usize];
            for (dy, row) in rows.iter().enumerate() {
                for dx in 0..5 {
                    if row >> (4 - dx) & 1 == 1 {
                        // Half as high again, so that it reads at a glance.
                        let (px, py) = (x + 2 + i as i32 * 8 + dx * 3 / 2, y + 1 + dy as i32 * 3 / 2);
                        self.fill(Rect::new(px, py, 2, 2), [255, 255, 255]);
                    }
                }
            }
        }
    }

    /// A ring where the pointer acts.
    pub fn ring(&mut self, x: i32, y: i32) {
        for dy in -11i32..=11 {
            for dx in -11i32..=11 {
                let d = dx * dx + dy * dy;
                if (64..=121).contains(&d) {
                    self.dot(x + dx, y + dy, if d < 81 { [255, 255, 255] } else { [214, 40, 40] });
                }
            }
        }
    }
}

/// How many cells of two coarse pictures differ for the eye.
pub fn differing(a: &[u8], b: &[u8]) -> usize {
    if a.len() != b.len() {
        return a.len().max(b.len());
    }
    a.iter().zip(b).filter(|(a, b)| a.abs_diff(**b) > 1).count()
}

/// The ten digits, five by seven.
const DIGITS: [[u8; 7]; 10] = [
    [0x0e, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0e],
    [0x04, 0x0c, 0x04, 0x04, 0x04, 0x04, 0x0e],
    [0x0e, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1f],
    [0x1f, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0e],
    [0x02, 0x06, 0x0a, 0x12, 0x1f, 0x02, 0x02],
    [0x1f, 0x10, 0x1e, 0x01, 0x01, 0x11, 0x0e],
    [0x06, 0x08, 0x10, 0x1e, 0x11, 0x11, 0x0e],
    [0x1f, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
    [0x0e, 0x11, 0x11, 0x0e, 0x11, 0x11, 0x0e],
    [0x0e, 0x11, 0x11, 0x0f, 0x01, 0x02, 0x0c],
];

#[cfg(test)]
mod tests {
    use super::*;

    fn gradient(w: u32, h: u32) -> Picture {
        let rgb = (0..h).flat_map(|y| (0..w).flat_map(move |x| [(x % 256) as u8, (y % 256) as u8, 90])).collect();
        Picture { w, h, rgb }
    }

    #[test]
    fn only_what_changed_is_told() {
        let was = Picture::new(200, 100);
        assert!(was.changes(&was).is_empty());
        let mut now = was.clone();
        now.fill(Rect::new(20, 20, 30, 5), [255, 0, 0]);
        now.fill(Rect::new(150, 80, 4, 4), [0, 9, 0]);
        assert_eq!(now.changes(&was), [Rect::new(16, 16, 48, 16)], "a shade is no change");
        now.fill(Rect::new(150, 80, 4, 4), [0, 90, 0]);
        assert_eq!(now.changes(&was).len(), 2);
        assert_eq!(now.changes(&Picture::new(9, 9)), [Rect::new(0, 0, 200, 100)]);
    }

    #[test]
    fn a_picture_survives_the_pipe() {
        let p = gradient(40, 30);
        let line = serde_json::to_string(&p).unwrap();
        assert_eq!(serde_json::from_str::<Picture>(&line).unwrap(), p);
        let four: Vec<u8> = p.rgb.chunks(3).flat_map(|c| [c[2], c[1], c[0], 255]).collect();
        assert_eq!(Picture::from_bgra(40, 30, 160, &four), p);
    }

    #[test]
    fn cut_and_made_smaller() {
        let p = gradient(200, 100);
        let c = p.cut(Rect::new(190, 90, 50, 50));
        assert_eq!((c.w, c.h), (10, 10));
        assert_eq!(&c.rgb[..3], &[190, 90, 90]);
        let s = p.clone().within(100);
        assert_eq!((s.w, s.h), (100, 50));
        assert_eq!(p.clone().within(1000), p);
        let l = c.larger(3);
        assert_eq!((l.w, l.h, l.rgb.len()), (30, 30, 2_700));
        assert_eq!(&l.rgb[..12], &[190, 90, 90, 190, 90, 90, 190, 90, 90, 191, 90, 90]);
    }

    #[test]
    fn a_small_change_shows_and_none_does_not() {
        let p = gradient(480, 480);
        let mut q = p.clone();
        assert_eq!(differing(&p.coarse(), &q.coarse()), 0);
        q.fill(Rect::new(100, 100, 30, 12), [255, 255, 255]);
        let n = differing(&p.coarse(), &q.coarse());
        assert!((3..=12).contains(&n), "{n}");
        assert!(!p.plain() && Picture::new(9, 9).plain());
    }

    #[test]
    fn marks_stay_inside() {
        let mut p = gradient(60, 40);
        p.mark(Rect::new(-5, -5, 500, 500), 1234567890);
        p.mark(Rect::new(50, 30, 9, 9), 7);
        p.ring(59, 39);
        assert_eq!(p.rgb.len(), 60 * 40 * 3);
    }
}
