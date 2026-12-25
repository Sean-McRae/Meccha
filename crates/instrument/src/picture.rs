//! The exact steps around a picture model: a small picture placed so that a
//! model can start from it, and what it drew cut out, brought to its true
//! size and limited in colors. The same way every time, so nobody has to
//! write it again for each piece of work.

use image::{imageops, DynamicImage, ImageFormat, Rgb32FImage, Rgba, RgbaImage};

/// The empty backdrop, the first unless the subject has that color: what
/// looks like the backdrop is taken for it when the piece is cut out.
const BACKDROPS: [[u8; 4]; 3] = [[204, 205, 208, 255], [104, 150, 206, 255], [122, 184, 118, 255]];

fn backdrop(image: &RgbaImage) -> Rgba<u8> {
    let solid: Vec<&Rgba<u8>> = image.pixels().filter(|p| p[3] > 127).collect();
    let alike = |b: &[u8; 4]| solid.iter().filter(|p| apart([b[0] as f32, b[1] as f32, b[2] as f32], p) < 60.0).count();
    let first = &BACKDROPS[0];
    Rgba(if alike(first) * 50 <= solid.len() { *first } else { *BACKDROPS.iter().min_by_key(|b| alike(b)).unwrap_or(first) })
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Finish {
    /// Take away the plain backdrop.
    pub cut: bool,
    /// The true size: within this width and height, shape kept.
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// At most this many colors.
    pub colors: Option<usize>,
}

impl Finish {
    pub fn is_none(&self) -> bool {
        *self == Finish::default()
    }
}

fn png(image: RgbaImage) -> Option<Vec<u8>> {
    let mut out = std::io::Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(image).write_to(&mut out, ImageFormat::Png).ok()?;
    Some(out.into_inner())
}

/// The picture whole in the middle of a canvas of this size, enlarged
/// smoothly, on a plain backdrop where it is clear or does not reach.
pub fn place(bytes: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
    let image = image::load_from_memory(bytes).ok()?.to_rgba8();
    let (w, h) = image.dimensions();
    let solid = image.pixels().all(|p| p[3] == 255);
    let fills = (w as f32 / h as f32 / (width as f32 / height as f32) - 1.0).abs() < 0.03;
    let room = if solid && fills { 1.0 } else { 0.9 };
    let scale = (width as f32 * room / w as f32).min(height as f32 * room / h as f32);
    let (tw, th) = (((w as f32 * scale) as u32).clamp(1, width), ((h as f32 * scale) as u32).clamp(1, height));
    // Clear pixels hold any color: laid on the backdrop before enlarging.
    let back = if solid { Rgba(BACKDROPS[0]) } else { backdrop(&image) };
    let mut flat = RgbaImage::from_pixel(w, h, back);
    imageops::overlay(&mut flat, &image, 0, 0);
    let mut out = RgbaImage::from_pixel(width, height, back);
    imageops::overlay(&mut out, &imageops::resize(&flat, tw, th, imageops::CatmullRom), ((width - tw) / 2) as i64, ((height - th) / 2) as i64);
    png(out)
}

pub fn finish(bytes: &[u8], how: &Finish) -> Result<Vec<u8>, String> {
    let mut image = image::load_from_memory(bytes).map_err(|e| format!("it is no picture that can be finished: {e}"))?.to_rgba8();
    if how.cut {
        image = cut(image)?;
    }
    let (w, h) = image.dimensions();
    let scale = [how.width.map(|m| m as f32 / w as f32), how.height.map(|m| m as f32 / h as f32)].into_iter().flatten().reduce(f32::min);
    if let Some(scale) = scale.filter(|s| *s < 1.0) {
        image = shrink(&image, ((w as f32 * scale).round() as u32).max(1), ((h as f32 * scale).round() as u32).max(1));
    }
    if let Some(colors) = how.colors {
        limit(&mut image, colors.clamp(2, 256));
    }
    png(image).ok_or_else(|| "it could not be written as PNG".into())
}

fn apart(a: [f32; 3], p: &Rgba<u8>) -> f32 {
    (0..3).map(|i| (a[i] - p[i] as f32).abs()).sum()
}

/// Everything that is the plain backdrop made clear, also where the subject
/// encloses it, and the rest trimmed to what is left.
fn cut(mut image: RgbaImage) -> Result<RgbaImage, String> {
    let (w, h) = image.dimensions();
    let edge: Vec<(u32, u32)> = (0..w).flat_map(|x| [(x, 0), (x, h - 1)]).chain((0..h).flat_map(|y| [(0, y), (w - 1, y)])).collect();
    let mut back = [0f32; 3];
    for (i, b) in back.iter_mut().enumerate() {
        let mut all: Vec<u8> = edge.iter().map(|(x, y)| image.get_pixel(*x, *y)[i]).collect();
        all.sort_unstable();
        *b = all[all.len() / 2] as f32;
    }
    let plain = edge.iter().filter(|(x, y)| apart(back, image.get_pixel(*x, *y)) < 42.0).count();
    if plain * 10 < edge.len() * 6 {
        return Err("its backdrop is not plain, so it cannot be told from the subject. Ask for 'plain flat light grey background, nothing else in the picture'".into());
    }
    // As wide as this backdrop is uneven and no wider: pale clothes on a pale
    // backdrop are only a little apart from it.
    let mut off: Vec<f32> = edge.iter().map(|(x, y)| apart(back, image.get_pixel(*x, *y))).filter(|d| *d < 42.0).collect();
    off.sort_by(f32::total_cmp);
    let near = (off[off.len() * 95 / 100] * 1.5 + 8.0).clamp(14.0, 42.0);
    let at = |x: u32, y: u32| (y * w + x) as usize;
    let mut out = vec![false; (w * h) as usize];
    let mut next: Vec<(u32, u32)> = edge.into_iter().filter(|(x, y)| apart(back, image.get_pixel(*x, *y)) < near).collect();
    next.iter().for_each(|(x, y)| out[at(*x, *y)] = true);
    while let Some((x, y)) = next.pop() {
        for (u, v) in [(x.wrapping_sub(1), y), (x + 1, y), (x, y.wrapping_sub(1)), (x, y + 1)] {
            if u < w && v < h && !out[at(u, v)] && apart(back, image.get_pixel(u, v)) < near {
                out[at(u, v)] = true;
                next.push((u, v));
            }
        }
    }
    // Between an arm and a body the backdrop shows too. Only a patch of some
    // size, and only of the very same color: a pale highlight is no hole.
    let least = (w * h / 4_000).max(4) as usize;
    let mut seen = out.clone();
    for (x, y) in (0..h).flat_map(|y| (0..w).map(move |x| (x, y))) {
        if seen[at(x, y)] || apart(back, image.get_pixel(x, y)) >= near.min(14.0) {
            continue;
        }
        seen[at(x, y)] = true;
        let mut patch = vec![(x, y)];
        let mut i = 0;
        while let Some(&(x, y)) = patch.get(i) {
            i += 1;
            for (u, v) in [(x.wrapping_sub(1), y), (x + 1, y), (x, y.wrapping_sub(1)), (x, y + 1)] {
                if u < w && v < h && !seen[at(u, v)] && apart(back, image.get_pixel(u, v)) < 14.0 {
                    seen[at(u, v)] = true;
                    patch.push((u, v));
                }
            }
        }
        if patch.len() >= least {
            patch.iter().for_each(|(x, y)| out[at(*x, *y)] = true);
        }
    }
    let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0, 0);
    for (x, y, p) in image.enumerate_pixels_mut() {
        if out[(y * w + x) as usize] {
            *p = Rgba([0; 4]);
        } else {
            (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
        }
    }
    if x0 > x1 {
        return Err("nothing is left once the backdrop is gone".into());
    }
    Ok(imageops::crop_imm(&image, x0, y0, x1 - x0 + 1, y1 - y0 + 1).to_image())
}

/// Each pixel the average of the block it stands for, then sharpened a
/// little, since averaging takes the snap out of eyes and edges. A pixel is
/// solid or clear, never between, when the picture has clear parts.
fn shrink(image: &RgbaImage, w: u32, h: u32) -> RgbaImage {
    let (fw, fh) = image.dimensions();
    let mut color = Rgb32FImage::new(w, h);
    let mut solid = vec![0f32; (w * h) as usize];
    for y in 0..h {
        for x in 0..w {
            let (l, r) = (x as f32 * fw as f32 / w as f32, (x + 1) as f32 * fw as f32 / w as f32);
            let (t, b) = (y as f32 * fh as f32 / h as f32, (y + 1) as f32 * fh as f32 / h as f32);
            let (mut sum, mut full, mut all) = ([0f32; 3], 0f32, 0f32);
            for v in t as u32..(b.ceil() as u32).min(fh) {
                let tall = (b.min(v as f32 + 1.0) - t.max(v as f32)).max(0.0);
                for u in l as u32..(r.ceil() as u32).min(fw) {
                    let p = image.get_pixel(u, v);
                    let part = tall * (r.min(u as f32 + 1.0) - l.max(u as f32)).max(0.0);
                    let weight = part * p[3] as f32 / 255.0;
                    (0..3).for_each(|i| sum[i] += p[i] as f32 * weight);
                    full += weight;
                    all += part;
                }
            }
            color.put_pixel(x, y, image::Rgb(sum.map(|s| s / full.max(1e-6))));
            solid[(y * w + x) as usize] = full / all.max(1e-6);
        }
    }
    let soft = |x: u32, y: u32| {
        let (mut sum, mut n) = ([0f32; 3], 0f32);
        for (v, a) in [(y.wrapping_sub(1), 1.0), (y, 2.0), (y + 1, 1.0)] {
            for (u, b) in [(x.wrapping_sub(1), 1.0), (x, 2.0), (x + 1, 1.0)] {
                if u < w && v < h && solid[(v * w + u) as usize] > 0.5 {
                    (0..3).for_each(|i| sum[i] += color.get_pixel(u, v)[i] * a * b);
                    n += a * b;
                }
            }
        }
        sum.map(|s| s / f32::max(n, 1.0))
    };
    let clear = image.pixels().any(|p| p[3] < 255);
    RgbaImage::from_fn(w, h, |x, y| {
        if clear && solid[(y * w + x) as usize] <= 0.5 {
            return Rgba([0; 4]);
        }
        let (own, around) = (color.get_pixel(x, y), soft(x, y));
        let c = |i: usize| (own[i] + 0.6 * (own[i] - around[i])).round().clamp(0.0, 255.0) as u8;
        Rgba([c(0), c(1), c(2), 255])
    })
}

/// The colors that stand best for all of them (split where they differ most,
/// then settled), no dithering.
fn limit(image: &mut RgbaImage, most: usize) {
    let mut all: Vec<[f32; 3]> = image.pixels().filter(|p| p[3] > 0).map(|p| [p[0] as f32, p[1] as f32, p[2] as f32]).collect();
    let mut known = all.clone();
    known.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    known.dedup();
    if known.len() <= most {
        return;
    }
    // A sample is enough to choose from.
    let step = (all.len() / 60_000).max(1);
    all = all.into_iter().step_by(step).collect();
    let spread = |b: &[[f32; 3]]| (0..3).map(|i| {
        let mean = b.iter().map(|c| c[i]).sum::<f32>() / b.len().max(1) as f32;
        (b.iter().map(|c| (c[i] - mean).powi(2)).sum::<f32>(), i)
    }).max_by(|a, b| a.0.total_cmp(&b.0)).unwrap_or((0.0, 0));
    let mut boxes = vec![(spread(&all), all.clone())];
    while boxes.len() < most {
        let Some(i) = (0..boxes.len()).filter(|i| boxes[*i].1.len() > 1 && boxes[*i].0 .0 > 0.0).max_by(|a, b| boxes[*a].0 .0.total_cmp(&boxes[*b].0 .0)) else { break };
        let ((_, axis), mut one) = boxes.swap_remove(i);
        one.sort_by(|a, b| a[axis].total_cmp(&b[axis]));
        let mean = one.iter().map(|c| c[axis]).sum::<f32>() / one.len() as f32;
        let at = one.partition_point(|c| c[axis] <= mean).clamp(1, one.len() - 1);
        let other = one.split_off(at);
        boxes.push((spread(&one), one));
        boxes.push((spread(&other), other));
    }
    let mean = |b: &[[f32; 3]]| [0, 1, 2].map(|i| b.iter().map(|c| c[i]).sum::<f32>() / b.len().max(1) as f32);
    let mut chosen: Vec<[f32; 3]> = boxes.iter().map(|(_, b)| mean(b)).collect();
    let near = |chosen: &[[f32; 3]], c: [f32; 3]| (0..chosen.len()).min_by(|a, b| {
        let d = |k: usize| (0..3).map(|i| (chosen[k][i] - c[i]).powi(2)).sum::<f32>();
        d(*a).total_cmp(&d(*b))
    }).unwrap_or(0);
    for _ in 0..4 {
        let mut groups = vec![Vec::new(); chosen.len()];
        all.iter().for_each(|c| groups[near(&chosen, *c)].push(*c));
        chosen.iter_mut().zip(&groups).filter(|(_, g)| !g.is_empty()).for_each(|(c, g)| *c = mean(g));
    }
    for p in image.pixels_mut().filter(|p| p[3] > 0) {
        let c = chosen[near(&chosen, [p[0] as f32, p[1] as f32, p[2] as f32])];
        *p = Rgba([c[0].round() as u8, c[1].round() as u8, c[2].round() as u8, p[3]]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A ring on a slightly uneven backdrop: its hole shows the backdrop.
    fn ring() -> Vec<u8> {
        png(RgbaImage::from_fn(200, 240, |x, y| {
            let r = (((x as f32 - 100.0).powi(2) + (y as f32 - 120.0).powi(2)) as f32).sqrt();
            if (40.0..80.0).contains(&r) { Rgba([x as u8, 40, y as u8, 255]) } else { Rgba([210 + (x % 3) as u8, 210, 212, 255]) }
        })).unwrap()
    }

    #[test]
    fn a_drawing_becomes_a_small_solid_piece() {
        let out = finish(&ring(), &Finish { cut: true, height: Some(40), colors: Some(12), ..Finish::default() }).unwrap();
        let out = image::load_from_memory(&out).unwrap().to_rgba8();
        assert_eq!(out.dimensions(), (40, 40));
        assert!(out.pixels().all(|p| p[3] == 0 || p[3] == 255));
        assert_eq!((out.get_pixel(20, 20)[3], out.get_pixel(0, 0)[3], out.get_pixel(5, 20)[3]), (0, 0, 255));
        let colors: std::collections::HashSet<_> = out.pixels().filter(|p| p[3] > 0).map(|p| p.0).collect();
        assert!((6..=12).contains(&colors.len()), "{}", colors.len());
    }

    #[test]
    fn what_has_no_plain_backdrop_is_not_cut() {
        let busy = png(RgbaImage::from_fn(60, 60, |x, y| Rgba([(x * 37 % 255) as u8, (y * 91 % 255) as u8, (x * y % 255) as u8, 255]))).unwrap();
        assert!(finish(&busy, &Finish { cut: true, ..Finish::default() }).unwrap_err().contains("not plain"));
        assert!(finish(b"no picture", &Finish::default()).is_err());
    }

    #[test]
    fn a_small_picture_is_placed_whole_on_the_canvas() {
        let small = png(RgbaImage::from_fn(10, 30, |x, _| if x < 5 { Rgba([250, 0, 0, 0]) } else { Rgba([10, 20, 200, 255]) })).unwrap();
        let out = image::load_from_memory(&place(&small, 160, 256).unwrap()).unwrap().to_rgba8();
        assert_eq!(out.dimensions(), (160, 256));
        assert_eq!((out.get_pixel(2, 2).0, out.get_pixel(60, 128).0), (BACKDROPS[0], BACKDROPS[0]), "clear parts show the backdrop, not the color hidden in them");
        assert!(out.get_pixel(100, 128)[2] > 180 && out.get_pixel(100, 128)[0] < 40);
    }
}
