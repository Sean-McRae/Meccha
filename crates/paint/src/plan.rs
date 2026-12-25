//! The picture as a plan: enlarged with rulers, and once more with every
//! form outlined and numbered, so that what is seen can be pointed at.

use image::{imageops, Rgb, RgbImage, RgbaImage};

/// 3×5 digits.
const DIGITS: [[u8; 5]; 10] = [[7, 5, 5, 5, 7], [2, 6, 2, 2, 7], [7, 1, 7, 4, 7], [7, 1, 7, 1, 7], [5, 5, 7, 1, 1], [7, 4, 7, 1, 7], [7, 4, 7, 5, 7], [7, 1, 1, 1, 1], [7, 5, 7, 5, 7], [7, 5, 7, 1, 7]];

/// A number on a dark label, its corner at `x`, `y`.
pub fn number(sheet: &mut RgbImage, n: usize, x: u32, y: u32) {
    let text = n.to_string();
    let (w, h) = (text.len() as u32 * 8 + 4, 14);
    let mut dot = |x: u32, y: u32, c: u8| if x < sheet.width() && y < sheet.height() { sheet.put_pixel(x, y, Rgb([c, c, c])) };
    for (px, py) in (0..h).flat_map(|py| (0..w).map(move |px| (px, py))) {
        dot(x + px, y + py, 20);
    }
    for (i, d) in text.bytes().map(|b| (b - b'0') as usize).enumerate() {
        for (row, bits) in DIGITS[d].iter().enumerate() {
            for col in (0..3u32).filter(|c| bits & (4 >> c) != 0) {
                for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                    dot(x + 3 + i as u32 * 8 + col * 2 + dx, y + 2 + row as u32 * 2 + dy, 255);
                }
            }
        }
    }
}

const RULER: u32 = 24;
const BACK: Rgb<u8> = Rgb([222, 222, 222]);

/// `owner` says which form each pixel shows; forms are numbered from 1.
pub(crate) fn plan(img: &RgbaImage, owner: &[Option<usize>]) -> RgbImage {
    let (w, h) = img.dimensions();
    let k = (720 / w.max(h)).clamp(2, 12);
    let (one, high) = (RULER + w * k + 10, RULER + h * k + 4);
    let mut out = RgbImage::from_pixel(one * 2, high, BACK);
    let big = imageops::resize(img, w * k, h * k, imageops::FilterType::Nearest);
    for side in 0..2 {
        let left = side * one + RULER;
        for (x, y, p) in big.enumerate_pixels().filter(|(_, _, p)| p[3] > 127) {
            // Paler under the outlines, so they and the numbers read.
            let c = [p[0], p[1], p[2]].map(|v| if side == 1 { (v as u32 / 2 + 110) as u8 } else { v });
            out.put_pixel(left + x, RULER + y, Rgb(c));
        }
        for at in (0..w.max(h)).step_by(10) {
            if at < w {
                (RULER - 6..RULER).for_each(|y| out.put_pixel(left + at * k, y, Rgb([60; 3])));
                if at % 20 == 0 || k >= 4 { number(&mut out, at as usize, left + at * k, 2); }
            }
            if at < h {
                (left - 6..left).for_each(|x| out.put_pixel(x, RULER + at * k, Rgb([60; 3])));
                number(&mut out, at as usize, left - RULER, RULER + at * k);
            }
        }
    }
    let left = one + RULER;
    let of = |x: i64, y: i64| if x >= 0 && y >= 0 && x < w as i64 && y < h as i64 { owner[(y * w as i64 + x) as usize] } else { None };
    for (x, y) in (0..h).flat_map(|y| (0..w).map(move |x| (x, y))) {
        let me = of(x as i64, y as i64);
        for i in 0..k {
            if of(x as i64 - 1, y as i64) != me { out.put_pixel(left + x * k, RULER + y * k + i, Rgb([200, 0, 120])); }
            if of(x as i64, y as i64 - 1) != me { out.put_pixel(left + x * k + i, RULER + y * k, Rgb([200, 0, 120])); }
        }
    }
    // Each number well inside its form.
    let deep = |x: i64, y: i64, o: usize| (1..12i64).take_while(|r| [(x - r, y), (x + r, y), (x, y - r), (x, y + r)].iter().all(|(x, y)| of(*x, *y) == Some(o))).count();
    let mut best: std::collections::BTreeMap<usize, (usize, u32, u32)> = Default::default();
    for (i, o) in owner.iter().enumerate().filter_map(|(i, o)| Some((i as u32, (*o)?))) {
        let (x, y) = (i % w, i / w);
        let d = deep(x as i64, y as i64, o) + 1;
        if best.get(&o).is_none_or(|b| d > b.0) {
            best.insert(o, (d, x, y));
        }
    }
    for (o, (_, x, y)) in best {
        let wide = if o + 1 > 9 { 10 } else { 6 };
        number(&mut out, o + 1, (left + x * k + k / 2).saturating_sub(wide), (RULER + y * k + k / 2).saturating_sub(7));
    }
    out
}
