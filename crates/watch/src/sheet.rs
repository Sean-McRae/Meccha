//! The one picture handed back: numbered, timed frames, and sound drawn as a
//! waveform above a spectrum, on the same clock.

use crate::sound::{Heard, BANDS};
use image::{imageops, Rgb, RgbImage};

pub(crate) const WIDE: u32 = 1_500;
const TALL: u32 = 1_500;
/// Only when large frames are asked for.
const HIGHEST: u32 = 2_000;
const GAP: u32 = 6;
const BAR: u32 = 20;
const LEFT: u32 = 52;
const WAVE: u32 = 110;
const SPECTRUM: u32 = 190;
pub(crate) const STRIP: u32 = 26 + WAVE + 8 + SPECTRUM + 24;
/// What a model's reader still takes without complaint.
const MOST_BYTES: usize = 3_500_000;

const BACK: Rgb<u8> = Rgb([24, 26, 32]);
const INK: Rgb<u8> = Rgb([235, 235, 235]);
const DIM: Rgb<u8> = Rgb([150, 154, 165]);
const MARK: Rgb<u8> = Rgb([255, 196, 60]);
const HIT: Rgb<u8> = Rgb([90, 220, 255]);
pub(crate) const RED: Rgb<u8> = Rgb([255, 60, 60]);

/// 3×5 letters, rows from the top, the left pixel the highest bit.
fn glyph(c: char) -> [u8; 5] {
    match c {
        '0' => [7, 5, 5, 5, 7],
        '1' => [2, 6, 2, 2, 7],
        '2' => [7, 1, 7, 4, 7],
        '3' => [7, 1, 7, 1, 7],
        '4' => [5, 5, 7, 1, 1],
        '5' => [7, 4, 7, 1, 7],
        '6' => [7, 4, 7, 5, 7],
        '7' => [7, 1, 1, 1, 1],
        '8' => [7, 5, 7, 5, 7],
        '9' => [7, 5, 7, 1, 7],
        '.' => [0, 0, 0, 0, 2],
        '-' => [0, 0, 7, 0, 0],
        ':' => [0, 2, 0, 2, 0],
        's' => [0, 7, 6, 3, 7],
        'k' => [4, 5, 6, 6, 5],
        'H' => [5, 5, 7, 5, 5],
        'z' => [0, 7, 1, 4, 7],
        'R' => [7, 5, 6, 5, 5],
        'E' => [7, 4, 6, 4, 7],
        'F' => [7, 4, 6, 4, 4],
        'N' => [7, 5, 5, 5, 5],
        'C' => [7, 4, 4, 4, 7],
        'S' => [7, 4, 7, 1, 7],
        'U' => [5, 5, 5, 5, 7],
        'L' => [4, 4, 4, 4, 7],
        'T' => [7, 2, 2, 2, 2],
        _ => [0; 5],
    }
}

/// Writes text `k` times its smallest size; gives back where it ends.
pub(crate) fn write(sheet: &mut RgbImage, text: &str, x: u32, y: u32, k: u32, ink: Rgb<u8>) -> u32 {
    let mut x = x;
    for c in text.chars() {
        for (row, bits) in glyph(c).iter().enumerate() {
            for col in (0..3u32).filter(|c| bits & (4 >> c) != 0) {
                fill(sheet, x + col * k, y + row as u32 * k, k, k, ink);
            }
        }
        x += 4 * k;
    }
    x
}

pub(crate) fn wide(text: &str, k: u32) -> u32 {
    text.chars().count() as u32 * 4 * k
}

pub(crate) fn fill(sheet: &mut RgbImage, x: u32, y: u32, w: u32, h: u32, c: Rgb<u8>) {
    for py in y..(y + h).min(sheet.height()) {
        for px in x..(x + w).min(sheet.width()) {
            sheet.put_pixel(px, py, c);
        }
    }
}

/// How frames of one size are laid out.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Grid {
    pub columns: u32,
    /// The largest a frame may be drawn.
    pub cell: (u32, u32),
    /// How many frames fit on the sheet.
    pub room: usize,
}

/// `each`: rows one frame takes (two when a second file is shown below it).
pub(crate) fn grid(frames: usize, frame: (u32, u32), size: Option<u32>, strips: u32, each: u32) -> Grid {
    let high = TALL.saturating_sub(strips * STRIP).max(500);
    let shape = frame.1 as f64 / frame.0.max(1) as f64;
    let rows_in = |ch: u32| (high / ((ch + BAR + GAP) * each)).max(1);
    if let Some(size) = size {
        let mut cw = size.clamp(48, WIDE + 300);
        // Never taller than a sheet can be shown.
        let most = (HIGHEST - strips * STRIP) / each - BAR - 2 * GAP;
        if cw as f64 * shape > most as f64 { cw = ((most as f64 / shape) as u32).max(1); }
        let ch = ((cw as f64 * shape).round() as u32).max(1);
        let columns = ((WIDE - GAP) / (cw + GAP)).max(1);
        return Grid { columns, cell: (cw, ch), room: (columns * rows_in(ch)) as usize };
    }
    let mut best = Grid { columns: 1, cell: (0, 0), room: 1 };
    for columns in 1..=12u32 {
        let rows = (frames as u32).div_ceil(columns).max(1);
        let cw = ((WIDE - GAP) / columns - GAP).min(720);
        let most = (high / (rows * each)).saturating_sub(BAR + GAP).max(1);
        let cw = cw.min((most as f64 / shape) as u32).max(1);
        if cw > best.cell.0 {
            let ch = ((cw as f64 * shape).round() as u32).max(1);
            best = Grid { columns, cell: (cw, ch), room: (columns * rows_in(ch).max(rows)) as usize };
        }
    }
    best
}

pub(crate) struct Cell {
    pub number: usize,
    pub at: f64,
    pub image: Option<RgbImage>,
    /// A box to draw, as shares of the picture: x, y, width, height.
    pub boxed: Option<[f32; 4]>,
}

pub(crate) struct Strip<'a> {
    pub heard: &'a Heard,
    pub name: &'a str,
    /// The time its left edge stands for, and the length drawn.
    pub from: f64,
    pub span: f64,
    /// Numbered frames, by time on this file's clock.
    pub marks: Vec<f64>,
    /// Shared by two files, so that louder looks louder.
    pub top: f32,
    pub peak: f32,
}

fn enlarge(image: RgbImage, cell: (u32, u32)) -> RgbImage {
    let k = (cell.0 / image.width()).min(cell.1 / image.height()).max(1);
    if k == 1 { image } else { imageops::resize(&image, image.width() * k, image.height() * k, imageops::FilterType::Nearest) }
}

/// `files`: the cells of each file; with two, they stand one above the other.
pub(crate) fn draw(files: Vec<Vec<Cell>>, grid: Grid, strips: &[Strip]) -> Result<Vec<u8>, String> {
    let named = files.len() > 1;
    let count = files.iter().map(Vec::len).max().unwrap_or(0) as u32;
    let mut rows: Vec<Vec<Option<(Cell, usize)>>> = Vec::new();
    let mut files: Vec<_> = files.into_iter().map(|f| f.into_iter()).collect();
    for _ in 0..count.div_ceil(grid.columns) {
        for (which, file) in files.iter_mut().enumerate() {
            rows.push(file.by_ref().take(grid.columns as usize).map(|mut c| {
                c.image = c.image.map(|i| enlarge(i, grid.cell));
                Some((c, which))
            }).collect());
        }
    }
    let size = |f: fn(&RgbImage) -> u32| rows.iter().flatten().flatten().filter_map(|(c, _)| c.image.as_ref().map(f)).max().unwrap_or(0);
    let (cw, ch) = (size(RgbImage::width).max(if named { 230 } else { 104 }).min(grid.cell.0.max(104)), size(RgbImage::height));
    let used = count.min(grid.columns);
    let across = if rows.is_empty() { 0 } else { used * (cw + GAP) + GAP };
    let w = if strips.is_empty() { across.max(120) } else { across.max(WIDE) };
    let frames_high = rows.len() as u32 * (ch + BAR + GAP) + if rows.is_empty() { 0 } else { GAP };
    let mut sheet = RgbImage::from_pixel(w, (frames_high + strips.len() as u32 * STRIP).max(1), BACK);
    for (r, row) in rows.into_iter().enumerate() {
        for (c, (cell, which)) in row.into_iter().enumerate().filter_map(|(c, x)| Some((c, x?))) {
            let (x, y) = (GAP + c as u32 * (cw + GAP), GAP + r as u32 * (ch + BAR + GAP));
            if named {
                fill(&mut sheet, x, y, cw, BAR, if which == 0 { Rgb([36, 70, 52]) } else { Rgb([84, 52, 24]) });
            }
            let end = write(&mut sheet, &cell.number.to_string(), x + 2, y + 2, 3, MARK);
            let end = write(&mut sheet, &format!("{:.2}s", cell.at), end + 6, y + 5, 2, INK);
            if named && cw > 200 {
                write(&mut sheet, if which == 0 { "REFERENCE" } else { "RESULT" }, end + 8, y + 5, 2, DIM);
            }
            let Some(image) = cell.image else {
                fill(&mut sheet, x, y + BAR, cw, ch, Rgb([50, 52, 58]));
                continue;
            };
            imageops::replace(&mut sheet, &image, x as i64, (y + BAR) as i64);
            if let Some(b) = cell.boxed {
                let (iw, ih) = (image.width() as f32, image.height() as f32);
                let (bx, by) = (x + (b[0] * iw) as u32, y + BAR + (b[1] * ih) as u32);
                let (bw, bh) = (((b[2] * iw) as u32).max(6), ((b[3] * ih) as u32).max(6));
                for (x, y, w, h) in [(bx, by, bw, 2), (bx, by + bh - 2, bw, 2), (bx, by, 2, bh), (bx + bw - 2, by, 2, bh)] {
                    fill(&mut sheet, x, y, w, h, RED);
                }
            }
        }
    }
    for (i, strip) in strips.iter().enumerate() {
        sound(&mut sheet, strip, frames_high + i as u32 * STRIP);
    }
    png(sheet)
}

/// Dark to light, evenly for the eye.
fn heat(v: f32) -> Rgb<u8> {
    const STOPS: [[f32; 3]; 6] = [[8.0, 8.0, 20.0], [60.0, 15.0, 100.0], [140.0, 35.0, 110.0], [220.0, 75.0, 65.0], [250.0, 165.0, 50.0], [252.0, 250.0, 190.0]];
    let v = v.clamp(0.0, 1.0) * 5.0;
    let i = (v as usize).min(4);
    Rgb([0, 1, 2].map(|c| (STOPS[i][c] + (STOPS[i + 1][c] - STOPS[i][c]) * (v - i as f32)) as u8))
}

fn sound(sheet: &mut RgbImage, strip: &Strip, top: u32) {
    let heard = strip.heard;
    let w = sheet.width() - LEFT - 12;
    let x_of = |t: f64| -> Option<u32> { (t >= strip.from - 1e-6 && t <= strip.from + strip.span + 1e-6).then(|| LEFT + ((t - strip.from) / strip.span.max(1e-9) * (w - 1) as f64).round().max(0.0) as u32) };
    let (wave, spec) = (top + 26, top + 26 + WAVE + 8);
    if !strip.name.is_empty() {
        write(sheet, strip.name, LEFT, top + 8, 2, INK);
    }
    fill(sheet, LEFT, wave, w, WAVE, Rgb([14, 15, 20]));
    fill(sheet, LEFT, spec, w, SPECTRUM, heat(0.0));
    let n = heard.level.len();
    let middle = wave + WAVE / 2;
    let gain = (WAVE / 2 - 2) as f32 / strip.peak.max(0.001);
    for px in 0..w {
        let at = |p: u32| (p as f64 / w as f64 * strip.span / heard.step) as usize;
        let (a, b) = (at(px), at(px + 1).max(at(px) + 1));
        if a >= n {
            break;
        }
        let part = &heard.wave[a..b.min(n)];
        let (lo, hi) = part.iter().fold((1.0f32, -1.0f32), |(l, h), s| (l.min(s.0), h.max(s.1)));
        let mean = (part.len() as f32).recip() * heard.level[a..b.min(n)].iter().map(|l| 10f32.powf(l / 10.0)).sum::<f32>();
        let y = |v: f32| (middle as f32 - v * gain).clamp(wave as f32, (wave + WAVE - 1) as f32) as u32;
        fill(sheet, LEFT + px, y(hi), 1, y(lo) - y(hi) + 1, Rgb([70, 130, 180]));
        let r = mean.sqrt();
        fill(sheet, LEFT + px, y(r.min(hi.max(0.0))), 1, y((-r).max(lo.min(0.0))).saturating_sub(y(r.min(hi.max(0.0)))) + 1, Rgb([150, 205, 240]));
        for py in 0..SPECTRUM {
            let band = (SPECTRUM - 1 - py) as f32 / (SPECTRUM - 1) as f32 * (BANDS - 1) as f32;
            let (k, f) = (band as usize, band.fract());
            let level = heard.bands[a..b.min(n)].iter().map(|r| r[k] * (1.0 - f) + r[(k + 1).min(BANDS - 1)] * f).fold(f32::MIN, f32::max);
            sheet.put_pixel(LEFT + px, spec + py, heat((level - strip.top + 65.0) / 65.0));
        }
    }
    for hz in [50.0f32, 100.0, 200.0, 500.0, 1_000.0, 2_000.0, 5_000.0, 10_000.0] {
        let share = (hz / crate::sound::LOWEST).ln() / (heard.high / crate::sound::LOWEST).ln();
        if share > 1.0 {
            continue;
        }
        let y = spec + ((1.0 - share) * (SPECTRUM - 1) as f32) as u32;
        fill(sheet, LEFT - 5, y, 5, 1, DIM);
        let text = if hz >= 1_000.0 { format!("{:.0}k", hz / 1_000.0) } else { format!("{hz:.0}") };
        write(sheet, &text, LEFT - 8 - wide(&text, 2), y.saturating_sub(5), 2, DIM);
    }
    write(sheet, "Hz", 4, spec + SPECTRUM + 8, 2, DIM);
    for hit in &heard.hits {
        if let Some(x) = x_of(hit.at + strip.from) {
            fill(sheet, x, wave + WAVE, 2, 8, HIT);
        }
    }
    // Round steps, as many as can be read.
    let step = [0.01, 0.02, 0.05, 0.1, 0.2, 0.5, 1.0, 2.0, 5.0, 10.0, 20.0, 30.0, 60.0, 120.0, 300.0, 600.0, 1_200.0, 1_800.0, 3_600.0, 7_200.0].into_iter().find(|s| strip.span / s <= 15.0).unwrap_or(strip.span / 10.0);
    let mut k = (strip.from / step - 1e-6).ceil().max(0.0);
    while let Some(x) = x_of(k * step) {
        fill(sheet, x, spec + SPECTRUM, 1, 5, DIM);
        let text = format!("{:.*}s", if step < 0.1 { 2 } else { usize::from(step < 1.0) }, k * step);
        write(sheet, &text, x.saturating_sub(wide(&text, 2) / 2).min(sheet.width() - wide(&text, 2) - 4), spec + SPECTRUM + 8, 2, DIM);
        k += 1.0;
    }
    let mut free = 0;
    for (i, at) in strip.marks.iter().enumerate() {
        let Some(x) = x_of(*at) else { continue };
        fill(sheet, x, wave - 5, 1, WAVE + 5, Rgb([110, 90, 40]));
        fill(sheet, x, wave - 5, 1, 5, MARK);
        let text = (i + 1).to_string();
        let left = x.saturating_sub(wide(&text, 2) / 2);
        if left >= free && (strip.name.is_empty() || left > LEFT + wide(strip.name, 2)) {
            free = write(sheet, &text, left, wave - 17, 2, MARK) + 4;
        }
    }
}

fn png(mut sheet: RgbImage) -> Result<Vec<u8>, String> {
    for round in 0..8 {
        let mut out = std::io::Cursor::new(Vec::new());
        sheet.write_to(&mut out, image::ImageFormat::Png).map_err(|e| format!("The sheet could not be written: {e}."))?;
        let out = out.into_inner();
        if out.len() <= MOST_BYTES || round == 7 {
            return Ok(out);
        }
        if round == 0 {
            // Noise nobody sees is most of a photograph's size.
            sheet.iter_mut().for_each(|v| *v = (*v & 0xF8) | 4);
        } else {
            let (w, h) = sheet.dimensions();
            sheet = imageops::resize(&sheet, w * 9 / 10, h * 9 / 10, imageops::FilterType::Triangle);
        }
    }
    unreachable!()
}
