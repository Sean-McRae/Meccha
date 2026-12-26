//! Pictures, pixel by pixel at their true size.

use crate::set::Trait;
use crate::{percent, plural, Options, Report, TOP};
use image::{imageops, Rgba, RgbaImage};
use meccha_pixels::at_once;
use std::borrow::{Borrow, Cow};
use std::collections::HashMap;

type Rect = [u32; 4];
const CLEAR: Rgba<u8> = Rgba([0, 0, 0, 0]);
/// Symbols for the pixel grid; `.` is transparent or background.
const SYMBOLS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+-*/=<>()[]{}!?@#$%&;:,^~_";
/// The most pixels a grid spells out.
const GRID: u32 = 12_000;
/// The most fixes spelled out one by one.
const FIXES: usize = 80;

struct Picture {
    img: RgbaImage,
    /// The file is this many times larger than the picture in it.
    factor: u32,
    /// A flat background that was turned transparent.
    background: Option<[u8; 3]>,
    frames: usize,
}

fn gcd(a: u32, b: u32) -> u32 {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// Pixel art is often saved enlarged: the largest n for which the picture is
/// made of n×n blocks of one color.
fn block(img: &RgbaImage) -> u32 {
    let (w, h) = img.dimensions();
    let mut n = gcd(w, h);
    for y in 0..h {
        for x in 0..w {
            if n == 1 {
                return 1;
            }
            let p = img.get_pixel(x, y);
            if x > 0 && p != img.get_pixel(x - 1, y) {
                n = gcd(n, x);
            }
            if y > 0 && p != img.get_pixel(x, y - 1) {
                n = gcd(n, y);
            }
        }
    }
    // One flat color says nothing about a scale.
    if n == gcd(w, h) && img.pixels().all(|p| p == img.get_pixel(0, 0)) { 1 } else { n }
}

fn open(bytes: &[u8]) -> Result<Picture, String> {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(12_000);
    limits.max_image_height = Some(12_000);
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().map_err(|e| e.to_string())?;
    reader.limits(limits);
    let mut img = reader.decode().map_err(|e| format!("cannot read this picture: {e}"))?.to_rgba8();
    if img.width() == 0 || img.height() == 0 {
        return Err("an empty picture".into());
    }
    // Colors under full transparency are not visible: they are not compared.
    img.pixels_mut().filter(|p| p[3] == 0).for_each(|p| *p = CLEAR);
    let factor = block(&img);
    if factor > 1 {
        img = RgbaImage::from_fn(img.width() / factor, img.height() / factor, |x, y| *img.get_pixel(x * factor, y * factor));
    }
    let frames = if image::guess_format(bytes).ok() == Some(image::ImageFormat::Gif) {
        use image::AnimationDecoder;
        image::codecs::gif::GifDecoder::new(std::io::Cursor::new(bytes)).map(|d| d.into_frames().take(500).filter(|f| f.is_ok()).count()).unwrap_or(1)
    } else {
        1
    };
    Ok(Picture { img, factor, background: None, frames })
}

impl Picture {
    fn has_clear(&self) -> bool {
        self.img.pixels().any(|p| p[3] == 0)
    }

    /// The same color in all four corners is a backdrop, not the subject.
    fn drop_background(&mut self) {
        let (w, h) = self.img.dimensions();
        let corner = *self.img.get_pixel(0, 0);
        if corner[3] == 0 || [(w - 1, 0), (0, h - 1), (w - 1, h - 1)].iter().any(|(x, y)| *self.img.get_pixel(*x, *y) != corner) {
            return;
        }
        // From the edges inwards, so the same color inside the subject stays.
        let mut todo: Vec<(u32, u32)> = (0..w).flat_map(|x| [(x, 0), (x, h - 1)]).chain((0..h).flat_map(|y| [(0, y), (w - 1, y)])).collect();
        while let Some((x, y)) = todo.pop() {
            if *self.img.get_pixel(x, y) != corner {
                continue;
            }
            self.img.put_pixel(x, y, CLEAR);
            for (nx, ny) in [(x.wrapping_sub(1), y), (x + 1, y), (x, y.wrapping_sub(1)), (x, y + 1)] {
                if nx < w && ny < h {
                    todo.push((nx, ny));
                }
            }
        }
        self.background = Some([corner[0], corner[1], corner[2]]);
    }

    fn content(&self) -> Rect {
        let (mut x0, mut y0, mut x1, mut y1) = (u32::MAX, u32::MAX, 0, 0);
        for (x, y, _) in self.img.enumerate_pixels().filter(|(_, _, p)| p[3] > 0) {
            (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x + 1), y1.max(y + 1));
        }
        if x1 == 0 { [0, 0, self.img.width(), self.img.height()] } else { [x0, y0, x1 - x0, y1 - y0] }
    }

    fn colors(&self) -> Vec<(Rgba<u8>, usize)> {
        let mut drawn: Vec<u32> = self.img.pixels().filter(|p| p[3] > 0).map(|p| u32::from_be_bytes(p.0)).collect();
        drawn.sort_unstable();
        let mut all: Vec<_> = drawn.chunk_by(|a, b| a == b).map(|same| (Rgba(same[0].to_be_bytes()), same.len())).collect();
        // Those used equally often stay in the order of the color.
        all.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
        all
    }

    fn facts(&self, colors: usize) -> String {
        let (w, h) = self.img.dimensions();
        let [x, y, cw, ch] = self.content();
        let mut out = format!("{w}×{h}");
        if self.factor > 1 {
            out.push_str(&format!(" (the file is enlarged {}×)", self.factor));
        }
        if [x, y, cw, ch] != [0, 0, w, h] {
            out.push_str(&format!(", drawn area {cw}×{ch} at x {x}, y {y}"));
        }
        out.push_str(&format!(", {}", plural(colors, "color")));
        out.push_str(&match self.background {
            Some([r, g, b]) => format!(", flat background #{r:02x}{g:02x}{b:02x}"),
            None if self.has_clear() => ", transparent background".to_string(),
            None => String::new(),
        });
        let soft = self.img.pixels().filter(|p| p[3] > 0 && p[3] < 255).count();
        if soft > 0 {
            out.push_str(&format!(", {} half transparent", plural(soft, "pixel")));
        }
        if self.frames > 1 {
            out.push_str(&format!(", {} frames (the first is used)", self.frames));
        }
        out
    }
}

fn hex(p: Rgba<u8>) -> String {
    match p[3] {
        0 => "clear".to_string(),
        255 => format!("#{:02x}{:02x}{:02x}", p[0], p[1], p[2]),
        a => format!("#{:02x}{:02x}{:02x}{a:02x}", p[0], p[1], p[2]),
    }
}

/// 0 (the same) to 1 (nothing alike).
fn gap(a: Rgba<u8>, b: Rgba<u8>) -> f32 {
    if a[3] == 0 || b[3] == 0 {
        return if a[3] == b[3] { 0.0 } else { 1.0 };
    }
    let sum: f32 = (0..4).map(|i| (a[i] as f32 - b[i] as f32).powi(2)).sum();
    (sum.sqrt() / 441.7 * 3.0).min(1.0)
}

/// Colors by where they lie, so that a close one is found without a look at all.
struct Palette(Vec<Vec<Rgba<u8>>>);

impl Palette {
    /// The furthest apart that counts as close.
    const CLOSE: f32 = 0.12;

    fn cell(r: i32, g: i32, b: i32) -> Option<usize> {
        [r, g, b].iter().all(|i| (0..16).contains(i)).then_some((r * 256 + g * 16 + b) as usize)
    }

    fn of(colors: &[(Rgba<u8>, usize)]) -> Self {
        let mut cells = vec![Vec::new(); 16 * 16 * 16];
        for (c, _) in colors {
            cells[(c[0] as usize >> 4) * 256 + (c[1] as usize >> 4) * 16 + (c[2] as usize >> 4)].push(*c);
        }
        Self(cells)
    }

    /// Close is at most 17 of 255 apart in each part of the color, so never
    /// more than two cells of 16 away. The nearest cells first.
    fn has_close(&self, color: Rgba<u8>) -> bool {
        const AWAY: [i32; 5] = [0, -1, 1, -2, 2];
        let [r, g, b] = [0, 1, 2].map(|i| color[i] as i32 >> 4);
        AWAY.iter().any(|x| AWAY.iter().any(|y| AWAY.iter().any(|z| Self::cell(r + x, g + y, b + z).is_some_and(|cell| self.0[cell].iter().any(|c| gap(color, *c) <= Self::CLOSE)))))
    }
}

fn at(img: &RgbaImage, x: i64, y: i64) -> Rgba<u8> {
    if x < 0 || y < 0 || x >= img.width() as i64 || y >= img.height() as i64 { CLEAR } else { *img.get_pixel(x as u32, y as u32) }
}

fn clamp(region: Rect, (w, h): (u32, u32)) -> Result<Rect, String> {
    let [x, y, rw, rh] = region;
    if x >= w || y >= h || rw == 0 || rh == 0 {
        return Err(format!("region [{x}, {y}, {rw}, {rh}] is outside the picture, which is {w}×{h} at its true size"));
    }
    Ok([x, y, rw.min(w - x), rh.min(h - y)])
}

/// The pixels as text: one symbol per color, one row per line. With more
/// colors than symbols, colors are rounded, and it says so.
fn grid(imgs: &[(&str, &RgbaImage)], [x, y, w, h]: Rect) -> String {
    let mut shift = 0;
    let round = |p: Rgba<u8>, shift: u32| {
        let r = |v: u8| if shift == 0 { v } else { ((v >> shift) << shift) | (1 << (shift - 1)) };
        if p[3] == 0 { CLEAR } else { Rgba([r(p[0]), r(p[1]), r(p[2]), p[3]]) }
    };
    let (legend, index) = loop {
        let mut counts: HashMap<Rgba<u8>, usize> = HashMap::new();
        for (_, img) in imgs {
            for (px, py) in (y..y + h).flat_map(|py| (x..x + w).map(move |px| (px, py))) {
                let p = round(at(img, px as i64, py as i64), shift);
                if p[3] > 0 {
                    *counts.entry(p).or_default() += 1;
                }
            }
        }
        if counts.len() <= SYMBOLS.len() || shift == 6 {
            let mut all: Vec<_> = counts.into_iter().collect();
            all.sort_by_key(|(c, n)| (std::cmp::Reverse(*n), c.0));
            let index: HashMap<Rgba<u8>, char> = all.iter().enumerate().map(|(i, (c, _))| (*c, SYMBOLS[i.min(SYMBOLS.len() - 1)] as char)).collect();
            break (all, index);
        }
        shift += 1;
    };
    let mut out = String::from("Colors (. is empty):");
    for (i, (c, n)) in legend.iter().enumerate() {
        out.push_str(&format!("{}{} {} ×{n}", if i % 8 == 0 { "\n  " } else { "  " }, index[c], hex(*c)));
    }
    if shift > 0 {
        out.push_str("\n(too many colors for exact values: these are rounded; a smaller region is exact)");
    }
    for (name, img) in imgs {
        out.push_str(&format!("\n{name}, one symbol per pixel, x from {x}, row number first:"));
        for py in y..y + h {
            let row: String = (x..x + w).map(|px| index.get(&round(at(img, px as i64, py as i64), shift)).copied().unwrap_or('.')).collect();
            out.push_str(&format!("\n{py:>3} {row}"));
        }
    }
    out
}

fn png(img: RgbaImage) -> Option<Vec<u8>> {
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(img).to_rgb8().write_to(&mut out, image::ImageFormat::Png).ok()?;
    Some(out.into_inner())
}

/// Panels in one row, the same size, enlarged without blurring.
fn panels<P: Borrow<RgbaImage> + Sync>(imgs: &[P]) -> Option<Vec<u8>> {
    png(panels_in(imgs, 1_500.0, 900.0)?)
}

fn panels_in<P: Borrow<RgbaImage> + Sync>(imgs: &[P], width: f64, height: f64) -> Option<RgbaImage> {
    let first: &RgbaImage = imgs.first()?.borrow();
    let (w, h) = first.dimensions();
    let room = width / imgs.len() as f64;
    let scale = (room / w as f64).min(height / h as f64);
    let (pw, ph) = if scale >= 1.0 { (w * scale as u32, h * scale as u32) } else { (((w as f64 * scale) as u32).max(1), ((h as f64 * scale) as u32).max(1)) };
    let filter = if scale >= 1.0 { imageops::FilterType::Nearest } else { imageops::FilterType::Triangle };
    let mut sheet = RgbaImage::from_pixel((pw + 12) * imgs.len() as u32 - 12, ph, Rgba([255, 255, 255, 255]));
    let drawn = at_once(imgs.len(), |i| {
        let img: &RgbaImage = imgs[i].borrow();
        let mut panel = RgbaImage::from_fn(pw, ph, |px, py| if (px / 12 + py / 12) % 2 == 0 { Rgba([188, 188, 188, 255]) } else { Rgba([170, 170, 170, 255]) });
        imageops::overlay(&mut panel, &imageops::resize(img, pw, ph, filter), 0, 0);
        panel
    });
    for (i, panel) in drawn.iter().enumerate() {
        imageops::replace(&mut sheet, panel, (i as u32 * (pw + 12)) as i64, 0);
    }
    Some(sheet)
}

fn crop(img: &RgbaImage, [x, y, w, h]: Rect) -> RgbaImage {
    RgbaImage::from_fn(w, h, |px, py| at(img, (x + px) as i64, (y + py) as i64))
}

/// That part of it; all of it is not copied.
fn cut(img: &RgbaImage, area: Rect) -> Cow<'_, RgbaImage> {
    if area == [0, 0, img.width(), img.height()] { Cow::Borrowed(img) } else { Cow::Owned(crop(img, area)) }
}

pub fn measure(bytes: &[u8], options: &Options) -> Result<Report, String> {
    let mut pic = open(bytes)?;
    if !pic.has_clear() {
        pic.drop_background();
    }
    let colors = pic.colors();
    let mut out = format!("Picture: {}.", pic.facts(colors.len()));
    let area = match options.region {
        Some(r) => clamp(r, pic.img.dimensions())?,
        None => pic.content(),
    };
    if area[2] * area[3] <= GRID {
        out.push('\n');
        out.push_str(&grid(&[("Pixels", &pic.img)], area));
    } else {
        out.push_str(&format!("\nMost used: {}.", colors.iter().take(16).map(|(c, n)| format!("{} ×{n}", hex(*c))).collect::<Vec<_>>().join("  ")));
        out.push_str(&format!("\nGive region [x, y, width, height] of up to {GRID} pixels for the exact ones."));
    }
    let mut report = Report::new(out, 1.0, true);
    report.picture = panels(&[cut(&pic.img, area)]);
    Ok(report)
}

struct Spot {
    area: Rect,
    weight: f32,
}

fn spots(a: &RgbaImage, b: &RgbaImage) -> Vec<Spot> {
    let (w, h) = a.dimensions();
    let side = (w.max(h) / 10).max(6);
    let mut found = Vec::new();
    for (y, x) in (0..h).step_by(side as usize).flat_map(|y| (0..w).step_by(side as usize).map(move |x| (y, x))) {
        let area = [x, y, side.min(w - x), side.min(h - y)];
        let weight: f32 = cells(area).map(|(px, py)| gap(*a.get_pixel(px, py), *b.get_pixel(px, py))).sum();
        if weight > 0.0 {
            found.push(Spot { area, weight });
        }
    }
    found.sort_by(|p, q| q.weight.total_cmp(&p.weight));
    found
}

fn cells([x, y, w, h]: Rect) -> impl Iterator<Item = (u32, u32)> {
    (y..y + h).flat_map(move |py| (x..x + w).map(move |px| (px, py)))
}

fn mean(img: &RgbaImage, area: Rect) -> Option<Rgba<u8>> {
    let (mut sum, mut n) = ([0u64; 3], 0u64);
    for (x, y) in cells(area) {
        let p = img.get_pixel(x, y);
        if p[3] > 0 {
            (0..3).for_each(|i| sum[i] += p[i] as u64);
            n += 1;
        }
    }
    (n > 0).then(|| Rgba([(sum[0] / n) as u8, (sum[1] / n) as u8, (sum[2] / n) as u8, 255]))
}

/// Every wrong pixel, as runs that share the same fix. None where that takes
/// more than `most`: two photos differ in millions.
fn fixes(a: &RgbaImage, b: &RgbaImage, area: Rect, most: usize) -> Option<Vec<String>> {
    let mut out = Vec::new();
    for y in area[1]..area[1] + area[3] {
        let mut x = area[0];
        while x < area[0] + area[2] {
            let (want, is) = (*a.get_pixel(x, y), *b.get_pixel(x, y));
            let start = x;
            while x < area[0] + area[2] && *a.get_pixel(x, y) == want && *b.get_pixel(x, y) == is {
                x += 1;
            }
            if want != is {
                if out.len() == most {
                    return None;
                }
                let span = if x - start == 1 { format!("x {start}") } else { format!("x {start}–{}", x - 1) };
                out.push(format!("y {y} {span}: {} not {}", hex(want), hex(is)));
            }
        }
    }
    Some(out)
}

pub fn compare(a: &[u8], b: &[u8], options: &Options) -> Result<Report, String> {
    let mut opened = at_once(2, |i| open([a, b][i])).into_iter();
    let (Some(pa), Some(pb)) = (opened.next(), opened.next()) else { return Err("nothing to compare".into()) };
    let (mut pa, mut pb) = (pa?, pb?);
    // On a flat backdrop in one and cut out in the other: compare the subject.
    if pa.has_clear() != pb.has_clear() {
        for p in [&mut pa, &mut pb] {
            if !p.has_clear() {
                p.drop_background();
            }
        }
    }
    let colors = at_once(2, |i| [&pa, &pb][i].colors());
    let (ca, cb) = (&colors[0], &colors[1]);
    let mut notes = Vec::new();
    let (sa, sb) = (pa.img.dimensions(), pb.img.dimensions());
    let (ra, rb) = (pa.content(), pb.content());
    let (left, right, origin) = if sa == sb {
        (Cow::Borrowed(&pa.img), Cow::Borrowed(&pb.img), (0, 0))
    } else {
        notes.push(format!("Size: the reference is {}×{} at its true size, the result {}×{}.", sa.0, sa.1, sb.0, sb.1));
        let drawn = cut(&pb.img, rb);
        let fitted = if (rb[2], rb[3]) == (ra[2], ra[3]) {
            drawn
        } else {
            notes.push(format!("Drawn area: reference {}×{}, result {}×{}; the result was stretched to fit for the rest of this comparison.", ra[2], ra[3], rb[2], rb[3]));
            let (cw, ch) = drawn.dimensions();
            Cow::Owned(RgbaImage::from_fn(ra[2], ra[3], |x, y| *drawn.get_pixel((x * cw / ra[2]).min(cw - 1), (y * ch / ra[3]).min(ch - 1))))
        };
        (cut(&pa.img, ra), fitted, (ra[0], ra[1]))
    };
    let (w, h) = left.dimensions();
    let all = [0, 0, w, h];
    let (mut exact, mut filled, mut apart, mut missing, mut extra) = (0usize, 0usize, 0.0f64, 0usize, 0usize);
    for (x, y) in cells(all) {
        let (p, q) = (*left.get_pixel(x, y), *right.get_pixel(x, y));
        if p[3] == 0 && q[3] == 0 {
            continue;
        }
        filled += 1;
        exact += usize::from(p == q);
        missing += usize::from(q[3] == 0);
        extra += usize::from(p[3] == 0);
        apart += f64::from(gap(p, q));
    }
    let same = exact == filled && sa == sb;
    let likeness = if filled == 0 { 1.0 } else { 1.0 - apart / filled as f64 };
    if same {
        let scale = if pa.factor != pb.factor { format!(" (the reference file is enlarged {}×, the result {}×)", pa.factor, pb.factor) } else { String::new() };
        return Ok(Report::new(format!("Identical picture: all {filled} pixels are the same{scale}."), 1.0, true));
    }
    let mut out = format!("Picture: {} alike; {exact} of {filled} pixels exactly right.\nreference: {}\nresult:    {}", percent(likeness, false), pa.facts(ca.len()), pb.facts(cb.len()));
    for note in notes {
        out.push_str(&format!("\n{note}"));
    }
    if missing + extra > 0 {
        out.push_str(&format!("\nOutline: {} missing, {} too many.", plural(missing, "pixel"), extra));
    }
    // A shift or a mirror image makes every pixel wrong for one reason.
    let score = |f: &dyn Fn(i64, i64) -> Rgba<u8>| cells(all).filter(|(x, y)| left.get_pixel(*x, *y)[3] > 0 && *left.get_pixel(*x, *y) == f(*x as i64, *y as i64)).count();
    if filled <= 40_000 && exact * 2 < filled {
        let mut best = (exact, String::new());
        for (dx, dy) in (-6i64..=6).flat_map(|dy| (-6i64..=6).map(move |dx| (dx, dy))) {
            let n = score(&|x, y| at(&right, x + dx, y + dy));
            if n > best.0 {
                best = (n, format!("moved {dx} right and {dy} down from where it belongs").replace("moved -", "moved by -"));
            }
        }
        let n = score(&|x, y| at(&right, w as i64 - 1 - x, y));
        if n > best.0 {
            best = (n, "mirrored left to right".into());
        }
        if best.0 > exact * 2 && best.0 * 4 > filled {
            out.push_str(&format!("\nThe result is {}: undoing that makes {} pixels exact.", best.1, best.0));
        }
    }
    let there = Palette::of(cb);
    let absent: Vec<String> = ca.iter().filter(|(c, _)| !there.has_close(*c)).take(10).map(|(c, n)| format!("{} ×{n}", hex(*c))).collect();
    if !absent.is_empty() {
        out.push_str(&format!("\nColors with nothing close in the result: {}.", absent.join("  ")));
    }
    let shown = match options.region {
        Some([x, y, rw, rh]) => clamp([x.saturating_sub(origin.0), y.saturating_sub(origin.1), rw, rh], (w, h))?,
        None => all,
    };
    let place = |[x, y, w, h]: Rect| format!("x {}–{}, y {}–{}", x + origin.0, x + w - 1 + origin.0, y + origin.1, y + h - 1 + origin.1);
    let (one, other) = (cut(&left, shown), cut(&right, shown));
    let found = spots(&one, &other);
    let total: f32 = found.iter().map(|s| s.weight).sum::<f32>().max(f32::MIN_POSITIVE);
    out.push_str("\nBiggest differences:");
    for (n, spot) in found.iter().take(TOP).enumerate() {
        let area = [spot.area[0] + shown[0], spot.area[1] + shown[1], spot.area[2], spot.area[3]];
        let wrong = cells(area).filter(|(x, y)| left.get_pixel(*x, *y) != right.get_pixel(*x, *y)).count();
        let what = match (mean(&left, area), mean(&right, area)) {
            (Some(p), Some(q)) => format!("on average {} there, {} in the result", hex(p), hex(q)),
            (Some(p), None) => format!("{} there, empty in the result", hex(p)),
            _ => "empty there, drawn in the result".to_string(),
        };
        out.push_str(&format!("\n{}. {}: {wrong} of {} pixels wrong, {:.0}% of all that differs; {what}", n + 1, place(area), area[2] * area[3], spot.weight / total * 100.0));
    }
    if let Some(list) = (origin == (0, 0)).then(|| fixes(&left, &right, shown, FIXES)).flatten() {
        out.push_str(&format!("\nEvery fix{}:\n{}", if options.region.is_some() { " in this region" } else { "" }, list.join("\n")));
    } else if options.region.is_some() && shown[2] * shown[3] <= GRID / 2 {
        out.push('\n');
        out.push_str(&grid(&[("Reference", &*left), ("Result", &*right)], shown));
    } else {
        out.push_str("\nCompare again with region [x, y, width, height] to see the exact pixels of one part.");
    }
    let marked = RgbaImage::from_fn(shown[2], shown[3], |x, y| {
        let (p, q) = (*one.get_pixel(x, y), *other.get_pixel(x, y));
        let light = |p: Rgba<u8>| if p[3] == 0 { 235 } else { 120 + ((p[0] as u32 + p[1] as u32 + p[2] as u32) / 8) as u8 };
        match gap(p, q) {
            0.0 => Rgba([light(p), light(p), light(p), 255]),
            g => Rgba([255, (190.0 * (1.0 - g)) as u8, (170.0 * (1.0 - g)) as u8, 255]),
        }
    });
    let mut report = Report::new(out, likeness, false);
    report.picture = panels(&[one, other, Cow::Owned(marked)]);
    Ok(report)
}

fn light(p: Rgba<u8>) -> f64 {
    (0.299 * p[0] as f64 + 0.587 * p[1] as f64 + 0.114 * p[2] as f64) / 2.55
}

/// How a picture of any size reads at a glance, in percent of it: almost
/// black, clearly coloured, and without anything to see (one even tone).
pub fn glance(bytes: &[u8]) -> Option<[f64; 3]> {
    let img = image::load_from_memory(bytes).ok()?;
    let img = if img.width().max(img.height()) > 640 { img.thumbnail(640, 640) } else { img }.into_rgba8();
    let (mut seen, mut black, mut coloured, mut tiles, mut even) = (0usize, 0usize, 0usize, 0usize, 0usize);
    for y in (0..img.height()).step_by(16) {
        for x in (0..img.width()).step_by(16) {
            let (mut least, mut most, mut drawn) = (f64::MAX, f64::MIN, 0);
            for (tx, ty) in (0..256).map(|i| (x + i % 16, y + i / 16)).filter(|(tx, ty)| *tx < img.width() && *ty < img.height()) {
                let p = *img.get_pixel(tx, ty);
                if p[3] < 128 {
                    continue;
                }
                drawn += 1;
                let l = light(p);
                (least, most) = (least.min(l), most.max(l));
                black += usize::from(l < 6.0);
                let (top, low) = (p.0[..3].iter().max().copied()?, p.0[..3].iter().min().copied()?);
                coloured += usize::from(top - low > 30);
            }
            seen += drawn;
            if drawn > 128 {
                tiles += 1;
                even += usize::from(most - least < 3.0);
            }
        }
    }
    let share = |n: usize, of: usize| n as f64 * 100.0 / of.max(1) as f64;
    (tiles > 0).then(|| [share(black, seen), share(coloured, seen), share(even, tiles)])
}

/// What makes pictures of one kind belong together, measured on what is
/// drawn (not its backdrop) at true size.
pub fn traits(bytes: &[u8]) -> Result<Vec<Trait>, String> {
    let mut pic = open(bytes)?;
    if !pic.has_clear() {
        pic.drop_background();
    }
    let img = cut(&pic.img, pic.content());
    let (w, h) = img.dimensions();
    let share = |n: usize, of: usize| n as f64 * 100.0 / of.max(1) as f64;
    let (mut drawn, mut half, mut edge, mut black, mut alone, mut mirrored) = (0usize, 0usize, Vec::new(), 0usize, 0usize, 0usize);
    // How many pixels have each brightness there is, in 1/2550 of a percent.
    let (mut lights, mut strength) = (vec![0usize; 255_001], 0.0);
    // Between touching pixels: how many pairs, the same color, a hard step, the mean step; whole, then by thirds.
    let mut pairs = [(0usize, 0usize, 0usize, 0.0f64); 4];
    let mut widths = [(0usize, 0usize); 5];
    for (x, y, p) in img.enumerate_pixels() {
        if p[3] == 0 {
            continue;
        }
        drawn += 1;
        half += usize::from(p[3] < 250);
        widths[(y * 5 / h) as usize].0 += 1;
        lights[p[0] as usize * 299 + p[1] as usize * 587 + p[2] as usize * 114] += 1;
        let (top, low) = (p.0[..3].iter().max().copied().unwrap_or(0) as f64, p.0[..3].iter().min().copied().unwrap_or(0) as f64);
        strength += if top > 0.0 { (top - low) * 100.0 / top } else { 0.0 };
        let around = [(-1, 0), (1, 0), (0, -1), (0, 1)].map(|(dx, dy)| at(&img, x as i64 + dx, y as i64 + dy));
        if around.iter().any(|n| n[3] == 0) {
            edge.push(light(*p));
            black += usize::from(light(*p) < 10.0);
        }
        alone += usize::from(around.iter().all(|n| n[3] == 0 || gap(*n, *p) > 0.35));
        mirrored += usize::from(gap(*img.get_pixel(w - 1 - x, y), *p) < 0.15);
        for n in [around[1], around[3]].into_iter().filter(|n| n[3] > 0) {
            let step = gap(n, *p) as f64 * 100.0;
            for i in [0, 1 + (y * 3 / h) as usize] {
                pairs[i].0 += 1;
                pairs[i].1 += usize::from(n == *p);
                pairs[i].2 += usize::from(step > 35.0);
                pairs[i].3 += step;
            }
        }
    }
    for (i, room) in widths.iter_mut().enumerate() {
        room.1 = (0..h).filter(|y| (y * 5 / h) as usize == i).count() * w as usize;
    }
    if drawn == 0 {
        return Err("a picture with nothing in it".into());
    }
    let place = |q: f64| {
        let (at, mut darker) = (((drawn - 1) as f64 * q) as usize, 0);
        let light = lights.iter().position(|n| { darker += n; darker > at });
        light.unwrap_or(0) as f64 / 2_550.0
    };
    let bright = lights.iter().enumerate().map(|(light, n)| light * n).sum::<usize>() as f64 / 2_550.0 / drawn as f64;
    let mean = |v: &[f64]| if v.is_empty() { f64::NAN } else { v.iter().sum::<f64>() / v.len() as f64 };
    let step = |i: usize| pairs[i].3 / pairs[i].0.max(1) as f64;
    let size = ["Draw it smaller, at this true size, before any enlarging.", "Draw it larger, at this true size, before any enlarging."];
    let detail = ["Calmer here: fewer strong changes between neighbouring pixels.", "More to see here: the real ones have more and finer changes between neighbouring pixels."];
    let shape = ["Narrower at this height.", "Wider at this height."];
    Ok(vec![
        Trait::new("width drawn", w as f64, 2f64.max(w as f64 * 0.05), " px", size),
        Trait::new("height drawn", h as f64, 2f64.max(h as f64 * 0.05), " px", size),
        Trait::new("separate pieces", loose(&img) as f64, 0.5, "", ["Close the gaps: parts that belong together have to touch.", "More apart."]),
        Trait::new("width to height", w as f64 / h as f64, 0.05, "", ["Slimmer.", "Broader."]),
        Trait::new("colors", pic.colors().len() as f64, 6.0, "", ["Fewer colors: reuse the same tones.", "More tones: each material in several steps from shadow to light, with shades between them."]),
        Trait::new("outline brightness", mean(&edge), 5.0, " of 100", ["A darker outline.", "A lighter outline, in a dark tone of what it encloses."]),
        Trait::new("black in the outline", share(black, edge.len()), 5.0, "%", ["Color the outline: a dark tone of what it encloses instead of black.", "Darker lines at the silhouette."]),
        Trait::new("average brightness", bright, 5.0, " of 100", ["Darker overall.", "Lighter overall."]),
        Trait::new("darkest to lightest", place(0.95) - place(0.05), 6.0, " of 100", ["Less contrast.", "More contrast: deeper shadows, brighter lights."]),
        Trait::new("color strength", strength / drawn as f64, 6.0, "%", ["Quieter colors.", "Stronger colors."]),
        Trait::new("neighbours of exactly one color", share(pairs[0].1, pairs[0].0), 4.0, "%", ["Less flat: areas of one color need shading in small steps.", "Calmer: more neighbouring pixels share one color; no noise."]),
        Trait::new("hard steps between neighbours", share(pairs[0].2, pairs[0].0), 2.5, "%", ["Softer: put tones between the ones that meet.", "Crisper: let distinct tones meet directly."]),
        Trait::new("average step between neighbours", step(0), 2.0, "", detail),
        Trait::new("detail in the top third", step(1), 3.0, "", detail),
        Trait::new("detail in the middle third", step(2), 3.0, "", detail),
        Trait::new("detail in the bottom third", step(3), 3.0, "", detail),
        Trait::new("pixels unlike all their neighbours", share(alone, drawn), 1.0, "%", ["Remove stray pixels.", "Add single-pixel accents."]),
        Trait::new("half-transparent pixels", share(half, drawn), 1.0, "%", ["Hard edges: every pixel fully there or not.", "Soften the edge with partly transparent pixels."]),
        Trait::new("the same when mirrored", share(mirrored, drawn), 8.0, "%", ["Less symmetric: turn it as the real ones are turned.", "More symmetric."]),
        Trait::new("filled, top fifth", share(widths[0].0, widths[0].1), 8.0, "% of its width", shape),
        Trait::new("filled, second fifth", share(widths[1].0, widths[1].1), 8.0, "% of its width", shape),
        Trait::new("filled, middle fifth", share(widths[2].0, widths[2].1), 8.0, "% of its width", shape),
        Trait::new("filled, fourth fifth", share(widths[3].0, widths[3].1), 8.0, "% of its width", shape),
        Trait::new("filled, bottom fifth", share(widths[4].0, widths[4].1), 8.0, "% of its width", shape),
    ])
}

/// Several large pictures as equal tiles, three to a row, so each is big
/// enough to judge how it was made.
pub fn tiles(files: &[&[u8]]) -> Option<Vec<u8>> {
    const TILE: (u32, u32) = (620, 460);
    let drawn: Vec<RgbaImage> = files.iter().filter_map(|b| Some(open(b).ok()?.img)).collect();
    let across = drawn.len().clamp(1, 3) as u32;
    let mut out = RgbaImage::from_pixel(across * TILE.0, (drawn.len() as u32).div_ceil(across) * TILE.1, Rgba([120, 120, 128, 255]));
    for (i, img) in drawn.iter().enumerate() {
        let scale = ((TILE.0 - 12) as f64 / img.width() as f64).min((TILE.1 - 12) as f64 / img.height() as f64);
        let (w, h) = (((img.width() as f64 * scale) as u32).max(1), ((img.height() as f64 * scale) as u32).max(1));
        let small = imageops::resize(img, w, h, imageops::FilterType::Triangle);
        let (x, y) = (i as u32 % across * TILE.0 + (TILE.0 - w) / 2, i as u32 / across * TILE.1 + (TILE.1 - h) / 2);
        imageops::overlay(&mut out, &small, x as i64, y as i64);
    }
    png(out)
}

/// Larger than what is drawn pixel by pixel.
pub fn is_large(bytes: &[u8]) -> bool {
    open(bytes).is_ok_and(|p| p.img.width().max(p.img.height()) > 320)
}

/// Several pictures in a row at one scale, standing on one line.
pub fn line_up(files: &[&[u8]]) -> Option<Vec<u8>> {
    panels(&stood(at_once(files.len(), |i| open(files[i]).ok()).into_iter().flatten().collect())?)
}

/// What is drawn in each, in cells of one size.
fn stood(pictures: Vec<Picture>) -> Option<Vec<RgbaImage>> {
    let drawn: Vec<RgbaImage> = pictures
        .into_iter()
        .map(|mut pic| {
            if !pic.has_clear() {
                pic.drop_background();
            }
            crop(&pic.img, pic.content())
        })
        .collect();
    let (w, h) = (drawn.iter().map(|i| i.width()).max()?, drawn.iter().map(|i| i.height()).max()?);
    Some(drawn
        .into_iter()
        .map(|img| {
            let mut cell = RgbaImage::from_pixel(w + 4, h + 4, CLEAR);
            imageops::replace(&mut cell, &img, ((w - img.width()) / 2 + 2) as i64, (h - img.height() + 2) as i64);
            cell
        })
        .collect())
}

/// The most pixels of a [`glimpse`]: about 530 tokens.
const GLIMPSE: f64 = 400_000.0;

/// Pictures beside each other as small as they can be and still tell: the
/// file, its type and size. The shape of the last one decides the cells, so
/// wide ones stand two by two and tall ones in a row.
pub fn glimpse(files: &[&[u8]]) -> Option<(Vec<u8>, &'static str, u32, u32)> {
    let pictures: Vec<Picture> = files.iter().filter_map(|b| open(b).ok()).collect();
    let small = |p: &Picture| p.img.width().max(p.img.height()) <= 320;
    if pictures.len() != files.len() {
        return None;
    }
    if pictures.iter().all(small) {
        let sheet = panels_in(&stood(pictures)?, 1_000.0, 400.0)?;
        let (w, h) = sheet.dimensions();
        return Some((png(sheet)?, "image/png", w, h));
    }
    let n = pictures.len() as u32;
    let mine = &pictures.last()?.img;
    let shape = (mine.width() as f64 / mine.height() as f64).clamp(0.4, 2.5);
    let side = (GLIMPSE / n as f64 / shape).sqrt();
    let cell = ((side * shape) as u32, side as u32);
    let across = (1..=n).filter(|c| n % c == 0).find(|c| c * cell.0 >= n / c * cell.1).unwrap_or(n);
    let mut out = image::RgbImage::from_pixel(across * cell.0, n / across * cell.1, image::Rgb([120, 120, 128]));
    for (i, pic) in pictures.iter().enumerate() {
        let img = &pic.img;
        let scale = ((cell.0 - 8) as f64 / img.width() as f64).min((cell.1 - 8) as f64 / img.height() as f64);
        let (w, h) = (((img.width() as f64 * scale) as u32).max(1), ((img.height() as f64 * scale) as u32).max(1));
        let fitted = if scale > 1.0 { imageops::resize(img, w, h, imageops::FilterType::Nearest) } else { imageops::thumbnail(img, w, h) };
        let (x, y) = (i as u32 % across * cell.0 + (cell.0 - w) / 2, i as u32 / across * cell.1 + (cell.1 - h) / 2);
        for (px, py, p) in fitted.enumerate_pixels() {
            let under = out.get_pixel_mut(x + px, y + py);
            (0..3).for_each(|c| under[c] = ((p[c] as u32 * p[3] as u32 + under[c] as u32 * (255 - p[3] as u32)) / 255) as u8);
        }
    }
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 82).encode_image(&out).ok()?;
    Some((jpeg, "image/jpeg", out.width(), out.height()))
}

/// What a person can see differ between two looks at one thing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Change {
    /// How much of the picture looks different, 0 to 1; 0 is none of it.
    pub share: f64,
    /// Where: x, y, width, height.
    pub area: [u32; 4],
    /// The lines in it are where they were: only colour and light differ.
    pub tones: bool,
    /// The size it had, where that changed; nothing else is measured then.
    pub was: Option<(u32, u32)>,
}

pub fn change(before: &[u8], now: &[u8]) -> Option<Change> {
    let pixels = |bytes: &[u8]| {
        let mut img = image::load_from_memory(bytes).ok()?.into_rgba8();
        // As seen: what is see-through counts for as little as it shows.
        img.pixels_mut().filter(|p| p[3] < 255).for_each(|p| (0..3).for_each(|c| p[c] = (p[c] as u32 * p[3] as u32 / 255) as u8));
        Some(img)
    };
    let (a, b) = (pixels(before)?, pixels(now)?);
    let (w, h) = b.dimensions();
    if a.dimensions() != (w, h) {
        return Some(Change { share: 1.0, area: [0, 0, w, h], tones: false, was: Some(a.dimensions()) });
    }
    // Small tiles: grain and rounding even out in one, a moved line does not.
    let tile = (w.max(h) as f64 / 160.0).round().max(1.0) as u32;
    let (across, down) = (w.div_ceil(tile), h.div_ceil(tile));
    let mut sums = vec![([0i32; 4], [0i32; 4]); (across * down) as usize];
    for ((x, y, p), q) in a.enumerate_pixels().zip(b.pixels()) {
        let sum = &mut sums[(y / tile * across + x / tile) as usize];
        for c in 0..4 {
            let d = q[c] as i32 - p[c] as i32;
            sum.0[c] += d;
            sum.1[c] += d.abs();
        }
    }
    let differs = |i: u32| {
        let (x, y) = (i % across, i / across);
        let n = ((w - x * tile).min(tile) * (h - y * tile).min(tile)) as i32;
        let (even, all) = &sums[i as usize];
        even.iter().any(|d| d.abs() > 3 * n) || all.iter().any(|d| *d > 10 * n)
    };
    let changed: Vec<bool> = (0..across * down).map(differs).collect();
    let (mut n, mut x0, mut y0, mut x1, mut y1) = (0usize, u32::MAX, u32::MAX, 0, 0);
    for i in (0..across * down).filter(|i| changed[*i as usize]) {
        let (x, y) = (i % across * tile, i / across * tile);
        n += 1;
        (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max((x + tile).min(w)), y1.max((y + tile).min(h)));
    }
    if n == 0 {
        return Some(Change { share: 0.0, area: [0; 4], tones: false, was: None });
    }
    // Lines: where a pixel and the next differ clearly, in any colour.
    let line = |img: &RgbaImage, x: u32, y: u32| {
        let p = img.get_pixel(x, y);
        [(x + 1, y), (x, y + 1)].iter().any(|(nx, ny)| *nx < w && *ny < h && { let q = img.get_pixel(*nx, *ny); (0..4).any(|c| p[c].abs_diff(q[c]) > 20) })
    };
    let near = |img: &RgbaImage, x: u32, y: u32| (y.saturating_sub(1)..=(y + 1).min(h - 1)).any(|ny| (x.saturating_sub(1)..=(x + 1).min(w - 1)).any(|nx| line(img, nx, ny)));
    let (mut lines, mut kept) = (0usize, 0usize);
    for (x, y) in cells([x0, y0, x1 - x0, y1 - y0]).filter(|(x, y)| changed[(y / tile * across + x / tile) as usize]) {
        for (one, other) in [(&a, &b), (&b, &a)] {
            if line(one, x, y) {
                lines += 1;
                kept += usize::from(near(other, x, y));
            }
        }
    }
    Some(Change { share: n as f64 / changed.len() as f64, area: [x0, y0, x1 - x0, y1 - y0], tones: lines >= 60 && kept * 100 >= lines * 94, was: None })
}

/// The part of a picture that changed, as it was and as it is, beside each
/// other and enlarged.
pub struct Part {
    pub data: Vec<u8>,
    pub media_type: &'static str,
    pub size: (u32, u32),
    /// Of the picture: x, y, width, height.
    pub area: Rect,
    pub enlarged: u32,
    /// Before above now, not left of it.
    pub stacked: bool,
}

/// `area` of `before` and `now` with a little around it, in no more pixels
/// and no more than `most` bytes, so that both together cost no more than
/// the one picture. With `whole` a change in much of the picture brings all
/// of both, made smaller; without it, nothing.
pub fn part(before: &[u8], now: &[u8], area: Rect, most: usize, whole: bool) -> Option<Part> {
    let (a, b) = (image::load_from_memory(before).ok()?.into_rgb8(), image::load_from_memory(now).ok()?.into_rgb8());
    let (w, h) = b.dimensions();
    if a.dimensions() != (w, h) {
        return None;
    }
    const GAP: u32 = 8;
    let around = |at: u32, long: u32, of: u32| {
        let more = (long / 2).max(of / 40).max(8);
        let from = at.saturating_sub(more);
        (from, (at + long + more).min(of) - from)
    };
    let ((x, pw), (y, ph)) = (around(area[0], area[2], w), around(area[1], area[3], h));
    let all = pw as u64 * ph as u64 * 5 > w as u64 * h as u64 * 2;
    if all && !whole {
        return None;
    }
    let [x, y, pw, ph] = if all { [0, 0, w, h] } else { [x, y, pw, ph] };
    let stacked = pw > ph * 2;
    let room = (w as f64 * h as f64).min(2.0 * GLIMPSE);
    let mut scale = (room / (2.0 * pw as f64 * ph as f64)).sqrt().min(8.0);
    if scale >= 1.0 {
        scale = scale.floor();
    }
    for quality in [90, 80, 70, 60, 60, 60] {
        let (cw, ch) = (((pw as f64 * scale) as u32).max(1), ((ph as f64 * scale) as u32).max(1));
        let size = if stacked { (cw, 2 * ch + GAP) } else { (2 * cw + GAP, ch) };
        let mut out = image::RgbImage::from_pixel(size.0, size.1, image::Rgb([120, 120, 128]));
        for (i, img) in [&a, &b].into_iter().enumerate() {
            let cut = imageops::crop_imm(img, x, y, pw, ph).to_image();
            let cell = if scale >= 1.0 { imageops::resize(&cut, cw, ch, imageops::FilterType::Nearest) } else { imageops::thumbnail(&cut, cw, ch) };
            let at = i as i64 * if stacked { ch + GAP } else { cw + GAP } as i64;
            imageops::replace(&mut out, &cell, if stacked { 0 } else { at }, if stacked { at } else { 0 });
        }
        let mut data = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut data, quality).encode_image(&out).ok()?;
        let mut media_type = "image/jpeg";
        let drawn = png(image::DynamicImage::ImageRgb8(out).into_rgba8())?;
        if drawn.len() <= data.len() {
            (data, media_type) = (drawn, "image/png");
        }
        if data.len() <= most {
            return Some(Part { data, media_type, size, area: [x, y, pw, ph], enlarged: scale as u32, stacked });
        }
        if quality <= 70 {
            scale = if scale > 2.0 { (scale * 0.7).floor() } else { scale * 0.7 };
        }
    }
    None
}

/// How many pieces a picture falls into: drawn areas that do not touch.
fn loose(img: &RgbaImage) -> usize {
    let (w, h) = (img.width() as i64, img.height() as i64);
    let mut seen: Vec<bool> = img.pixels().map(|p| p[3] < 128).collect();
    let mut pieces = 0;
    for start in 0..seen.len() {
        let (mut open, mut size) = (Vec::new(), 0);
        if !std::mem::replace(&mut seen[start], true) {
            open.push(start as u32);
        }
        while let Some(i) = open.pop() {
            let i = i as i64;
            size += 1;
            for (dx, dy) in (-1..=1).flat_map(|x| (-1..=1).map(move |y| (x, y))) {
                let (x, y) = (i % w + dx, i / w + dy);
                if x >= 0 && y >= 0 && x < w && y < h && !std::mem::replace(&mut seen[(y * w + x) as usize], true) {
                    open.push((y * w + x) as u32);
                }
            }
        }
        // A stray pixel is no piece.
        pieces += usize::from(size >= 4);
    }
    pieces
}

/// What is drawn in a picture made pixel by pixel; none for a larger one.
pub fn small(bytes: &[u8]) -> Option<RgbaImage> {
    let mut pic = open(bytes).ok()?;
    if !pic.has_clear() {
        pic.drop_background();
    }
    let [x, y, w, h] = pic.content();
    (w * h <= 40_000).then(|| crop(&pic.img, [x, y, w, h]))
}

/// How much of `a` follows `other` step for step, 0 to 1, whatever the
/// colors: where brightness rises, falls or stays between neighbours.
pub fn follows(a: &RgbaImage, other: &[u8]) -> Option<f64> {
    let b = small(other)?;
    let step = |img: &RgbaImage, x: i64, y: i64, dx: i64, dy: i64| {
        let (p, q) = (at(img, x, y), at(img, x + dx, y + dy));
        (p[3] > 127 && q[3] > 127).then(|| light(q) - light(p))
    };
    let (w, h) = (a.width() as i64, a.height() as i64);
    let mut best = 0.0f64;
    for (ox, oy) in (-3..=3).flat_map(|x| (-3..=3).map(move |y| (x, y))) {
        let (mut same, mut all) = (0.0, 0.0);
        for (x, y) in (0..h).flat_map(|y| (0..w).map(move |x| (x, y))) {
            for (dx, dy) in [(1, 0), (0, 1)] {
                // Only real steps say something; flat areas agree by chance.
                let Some(s) = step(a, x, y, dx, dy).filter(|s| s.abs() >= 6.0) else { continue };
                all += 1.0;
                same += f64::from(u8::from(step(&b, x + ox, y + oy, dx, dy).is_some_and(|t| t.abs() >= 3.0 && t * s > 0.0)));
            }
        }
        if all >= 40.0 {
            best = best.max(same / all);
        }
    }
    Some(best)
}

/// Parts two pictures have in common exactly, wherever they sit and also
/// mirrored: how their makers build one from another.
pub fn shared_parts(files: &[(String, &[u8])]) -> Vec<String> {
    let drawn: Vec<(&str, RgbaImage)> = files.iter().filter_map(|(name, bytes)| Some((name.as_str(), small(bytes)?))).collect();
    let mut found: Vec<(usize, String)> = Vec::new();
    for (i, (a_name, a)) in drawn.iter().enumerate() {
        for (b_name, b) in &drawn[i + 1..] {
            let mut best: (usize, Rect, bool) = (0, [0; 4], false);
            for mirrored in [false, true] {
                let b = if mirrored { imageops::flip_horizontal(b) } else { b.clone() };
                for (dx, dy) in (-8i64..=8).flat_map(|dx| (-8i64..=8).map(move |dy| (dx, dy))) {
                    // The same color in a flat area is no evidence: a pixel
                    // counts when the one beside it differs and agrees too.
                    let same = |x: i64, y: i64| {
                        let p = at(a, x, y);
                        p[3] > 0 && p == at(&b, x + dx, y + dy)
                    };
                    let (mut n, mut x0, mut y0, mut x1, mut y1) = (0, u32::MAX, u32::MAX, 0, 0);
                    for (x, y, p) in a.enumerate_pixels() {
                        let (ix, iy) = (x as i64, y as i64);
                        if p[3] > 0 && *p != at(a, ix + 1, iy) && same(ix, iy) && same(ix + 1, iy) && same(ix, iy + 1) {
                            n += 1;
                            (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x + 2), y1.max(y + 2));
                        }
                    }
                    if n > best.0 {
                        best = (n, [x0, y0, x1 - x0, y1 - y0], mirrored);
                    }
                }
            }
            let (n, [x, y, w, h], mirrored) = best;
            if n >= 40 {
                found.push((n, format!("{a_name} and {b_name}{}: x {x} to {}, y {y} to {}", if mirrored { " (mirrored)" } else { "" }, x + w - 1, y + h - 1)));
            }
        }
    }
    found.sort_by_key(|(n, _)| std::cmp::Reverse(*n));
    found.into_iter().take(6).map(|(_, line)| line).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_close_color_is_found_as_by_looking_at_all() {
        let mut n = 7u32;
        let mut next = || { n = n.wrapping_mul(1_664_525).wrapping_add(1_013_904_223); (n >> 24) as u8 };
        let mut some = |many: usize| (0..many).map(|_| (Rgba([next(), next(), next(), if next() < 200 { 255 } else { next().max(1) }]), 1)).collect::<Vec<_>>();
        for many in [0, 1, 40, 900] {
            let (there, asked) = (some(many), some(3_000));
            let palette = Palette::of(&there);
            let close = asked.iter().filter(|(c, _)| palette.has_close(*c)).count();
            for (c, _) in &asked {
                assert_eq!(palette.has_close(*c), there.iter().any(|(d, _)| gap(*c, *d) <= 0.12), "{c:?} of {many}");
            }
            assert!(many < 900 || (100..2_900).contains(&close), "{close}");
        }
        // The furthest that is still close, over the edge of a cell on each side.
        let palette = Palette::of(&[(Rgba([31, 48, 100, 255]), 1)]);
        assert!(palette.has_close(Rgba([48, 48, 100, 255])) && palette.has_close(Rgba([31, 31, 100, 255])) && !palette.has_close(Rgba([49, 48, 100, 255])));
    }

    #[test]
    fn colors_are_counted_most_used_first() {
        let img = RgbaImage::from_fn(9, 7, |x, y| match (x * y) % 5 { 0 => Rgba([9, 1, 1, 255]), 1 => Rgba([200, 0, 7, 80]), 2 => CLEAR, 3 => Rgba([3, 1, 1, 255]), _ => Rgba([200, 0, 7, 255]) });
        let mut counts: HashMap<Rgba<u8>, usize> = HashMap::new();
        img.pixels().filter(|p| p[3] > 0).for_each(|p| *counts.entry(*p).or_default() += 1);
        let mut all: Vec<_> = counts.into_iter().collect();
        all.sort_by_key(|(c, n)| (std::cmp::Reverse(*n), c.0));
        assert_eq!(Picture { img, factor: 1, background: None, frames: 1 }.colors(), all);
    }

    #[test]
    fn fixes_are_told_all_or_not_at_all() {
        let (a, mut b) = (RgbaImage::from_pixel(12, 4, Rgba([1, 2, 3, 255])), RgbaImage::from_pixel(12, 4, Rgba([1, 2, 3, 255])));
        [(0, 0), (3, 1), (4, 1), (9, 3)].iter().for_each(|(x, y)| b.put_pixel(*x, *y, Rgba([9, 9, 9, 255])));
        let all = [0, 0, 12, 4];
        assert_eq!(fixes(&a, &b, all, 3).map(|l| l.len()), Some(3), "two side by side are one");
        assert_eq!(fixes(&a, &b, all, 2), None);
    }
}
