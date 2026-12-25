//! The scene format and its painting.

use crate::mask::{curve, Mask, Point};
use crate::{finish, hex, luma, open, ramp_of, trace, Rgb};
use image::{Rgba, RgbaImage};
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::path::Path;

/// The large canvas is at most this many pixels.
const LARGE: f32 = 9e6;
const MAX_SIDE: u64 = 4096;
const MAX_FORMS: usize = 600;

pub struct Painted {
    pub image: RgbaImage,
    /// What the painter noticed: forms off the canvas, hidden, unnamed parts.
    pub notes: Vec<String>,
    pub forms: usize,
    /// How much happens within each larger form that is seen: its name and
    /// the average step in brightness between its neighbouring pixels.
    pub detail: Vec<(String, f32)>,
    /// A small picture enlarged with rulers, beside it every form numbered
    /// in the order of the scene.
    pub plan: Option<image::RgbImage>,
}

/// Forms seen with fewer pixels than this say little about their finish.
const SEEN: usize = 40;

/// The average step between neighbours that belong to the same area.
pub(crate) fn detail(img: &RgbaImage, owner: &[Option<usize>], areas: usize) -> Vec<Option<f32>> {
    let (w, h) = (img.width() as usize, img.height() as usize);
    let light = |i: usize| { let p = img.as_raw(); luma([p[i * 4] as f32, p[i * 4 + 1] as f32, p[i * 4 + 2] as f32]) };
    let mut sums = vec![(0.0f32, 0usize, 0usize); areas];
    for i in 0..w * h {
        let Some(o) = owner[i].filter(|o| *o < areas) else { continue };
        sums[o].2 += 1;
        for j in [(i % w + 1 < w).then_some(i + 1), (i / w + 1 < h).then_some(i + w)].into_iter().flatten().filter(|j| owner[*j] == Some(o)) {
            sums[o].0 += (light(i) - light(j)).abs();
            sums[o].1 += 1;
        }
    }
    sums.into_iter().map(|(sum, n, seen)| (seen >= SEEN && n > 0).then(|| sum / n as f32)).collect()
}

/// One layer at the large size, and the shade it throws on what lies below.
struct Canvas {
    w: usize,
    h: usize,
    s: usize,
    rgb: Vec<Rgb>,
    on: Vec<f32>,
    shade: Vec<f32>,
}

impl Canvas {
    fn new(w: usize, h: usize, s: usize) -> Canvas {
        let n = w * s * h * s;
        Canvas { w, h, s, rgb: vec![[0.0; 3]; n], on: vec![0.0; n], shade: vec![0.0; n] }
    }
    fn size(&self) -> (usize, usize) {
        (self.w * self.s, self.h * self.s)
    }
}

/// Shadow is not black: it keeps the warm and the blue of what it falls on.
const SHADE: Rgb = [0.75, 0.95, 0.85];

fn num(v: &Value) -> Option<f32> {
    v.as_f64().map(|n| n as f32).or_else(|| v.as_str()?.trim().parse().ok()).filter(|n: &f32| n.is_finite())
}

fn pair(v: &Value) -> Option<Point> {
    match v {
        Value::Array(a) if a.len() >= 2 => Some((num(&a[0])?, num(&a[1])?)),
        Value::Object(o) => Some((num(o.get("x")?)?, num(o.get("y")?)?)),
        _ => None,
    }
}

/// Points as `[[x,y],…]`, `[x,y,x,y,…]` or `"x,y x,y"`.
fn points(v: &Value) -> Option<Vec<Point>> {
    if let Value::String(s) = v {
        let n: Vec<f32> = s.split(|c: char| c == ',' || c.is_whitespace()).filter(|t| !t.is_empty()).map(|t| t.parse().ok()).collect::<Option<_>>()?;
        return (n.len() >= 4).then(|| n.chunks_exact(2).map(|p| (p[0], p[1])).collect());
    }
    let list = v.as_array()?;
    if list.iter().all(|p| p.is_number()) {
        return (list.len() >= 4).then(|| list.chunks_exact(2).map(|p| Some((num(&p[0])?, num(&p[1])?))).collect::<Option<_>>()).flatten();
    }
    list.iter().map(pair).collect()
}

fn get(o: &Map<String, Value>, key: &str, or: f32) -> f32 {
    o.get(key).and_then(num).unwrap_or(or)
}

/// Lighter or darker tones around one color, as painters do it: shadows a
/// little cooler and richer, lights a little warmer.
fn ramp_around(c: [u8; 4]) -> Vec<Rgb> {
    let c = [c[0] as f32, c[1] as f32, c[2] as f32];
    [-0.62f32, -0.42, -0.2, 0.0, 0.22, 0.45, 0.68]
        .iter()
        .map(|k| {
            if *k <= 0.0 {
                let m = 1.0 + k;
                [c[0] * m, c[1] * m * (1.0 + k * 0.12), c[2] * m + 16.0 * -k]
            } else {
                [c[0] + (255.0 - c[0]) * k, c[1] + (250.0 - c[1]) * k * 0.95, c[2] + (228.0 - c[2]).max(0.0) * k * 0.8]
            }
        })
        .collect()
}

fn material(v: &Value, named: &HashMap<String, Vec<Rgb>>, dir: &Path) -> Result<Vec<Rgb>, String> {
    let rgb = |c: [u8; 4]| [c[0] as f32, c[1] as f32, c[2] as f32];
    match v {
        Value::String(s) => match (named.get(s.as_str()), hex(s)) {
            (Some(r), _) => Ok(r.clone()),
            (None, Some(c)) => Ok(ramp_around(c)),
            _ => Err(format!("there is no material \"{s}\" (name one under materials, or give a color like \"#8a5a3c\")")),
        },
        Value::Array(a) => {
            let r: Vec<Rgb> = a.iter().map(|c| c.as_str().and_then(hex).map(rgb).ok_or_else(|| format!("{c} is not a color like \"#8a5a3c\""))).collect::<Result<_, _>>()?;
            match r.len() {
                0 => Err("a material needs at least one color".into()),
                1 => Ok(vec![r[0], r[0]]),
                _ => Ok(r),
            }
        }
        Value::Object(o) => {
            let from = o.get("from").and_then(Value::as_str).ok_or("a material is a list of colors from dark to light, one color, or {\"from\": picture, \"region\": [x,y,w,h]}")?;
            let pic = open(&dir.join(from))?;
            let [x, y, w, h] = region(o.get("region"), &pic)?;
            let mut colors: Vec<Rgb> = Vec::new();
            for (py, px) in (y..y + h).flat_map(|py| (x..x + w).map(move |px| (py, px))) {
                let p = pic.get_pixel(px, py);
                if p[3] > 127 {
                    colors.push(rgb(p.0));
                }
            }
            let ramp = ramp_of(&mut colors);
            if ramp.is_empty() { Err(format!("that region of {from} is empty")) } else { Ok(ramp) }
        }
        _ => Err("a material is a list of colors from dark to light, one color, or {\"from\": picture, \"region\": [x,y,w,h]}".into()),
    }
}

pub(crate) fn region(v: Option<&Value>, pic: &RgbaImage) -> Result<[u32; 4], String> {
    let Some(v) = v.filter(|v| !v.is_null()) else { return Ok([0, 0, pic.width(), pic.height()]) };
    let n: Vec<u32> = v.as_array().map(|a| a.iter().filter_map(num).map(|n| n.max(0.0) as u32).collect()).unwrap_or_default();
    let [x, y, w, h] = n[..] else { return Err("region is [x, y, width, height]".into()) };
    if x >= pic.width() || y >= pic.height() || w == 0 || h == 0 {
        return Err(format!("the region [{x}, {y}, {w}, {h}] is outside the picture, which is {}×{}", pic.width(), pic.height()));
    }
    Ok([x, y, w.min(pic.width() - x), h.min(pic.height() - y)])
}

fn tone(ramp: &[Rgb], v: f32) -> Rgb {
    let v = v.clamp(0.0, 1.0) * (ramp.len() - 1) as f32;
    let i = (v as usize).min(ramp.len().saturating_sub(2));
    let (f, a, b) = (v - i as f32, ramp[i], ramp[(i + 1).min(ramp.len() - 1)]);
    [a[0] + (b[0] - a[0]) * f, a[1] + (b[1] - a[1]) * f, a[2] + (b[2] - a[2]) * f]
}

fn list<'a>(o: &'a Map<String, Value>, key: &str) -> Vec<&'a Map<String, Value>> {
    match o.get(key) {
        Some(Value::Array(a)) => a.iter().filter_map(Value::as_object).collect(),
        Some(Value::Object(one)) => vec![one],
        _ => Vec::new(),
    }
}

/// The form's area on the large canvas.
fn area(o: &Map<String, Value>, c: &Canvas) -> Result<Mask, String> {
    let s = c.s as f32;
    let big = |p: &[Point]| p.iter().map(|(x, y)| (x * s, y * s)).collect::<Vec<_>>();
    let sharp = o.get("sharp").and_then(Value::as_bool).unwrap_or(false);
    if let Some(shape) = o.get("shape") {
        let p = points(shape).filter(|p| p.len() >= 3).ok_or("shape needs at least three points: [[x,y], …]")?;
        return Ok(Mask::area(&if sharp { big(&p) } else { curve(&big(&p), true) }, c.size()));
    }
    if let Some(e) = o.get("ellipse") {
        let n: Vec<f32> = e.as_array().map(|a| a.iter().filter_map(num).collect()).unwrap_or_default();
        let [x, y, rx, ry] = n[..] else { return Err("ellipse is [center x, center y, radius x, radius y]".into()) };
        let p: Vec<Point> = (0..72).map(|i| (i as f32 / 72.0 * std::f32::consts::TAU).sin_cos()).map(|(b, a)| ((x + rx * a) * s, (y + ry * b) * s)).collect();
        return Ok(Mask::area(&p, c.size()));
    }
    if let Some(line) = o.get("line") {
        let p = points(line).filter(|p| p.len() >= 2).ok_or("line needs at least two points: [[x,y], …]")?;
        let (from, to) = widths(o, 1.0);
        return Ok(Mask::stroke(&if sharp { big(&p) } else { curve(&big(&p), false) }, from * s, to * s, c.size()));
    }
    Err("needs one of shape, ellipse, line, pixels or picture".into())
}

/// `width`: one number, or from one to another along the line.
fn widths(o: &Map<String, Value>, or: f32) -> (f32, f32) {
    match o.get("width") {
        Some(Value::Array(a)) if a.len() >= 2 => (num(&a[0]).unwrap_or(or), num(&a[1]).unwrap_or(or)),
        Some(v) => num(v).map_or((or, or), |n| (n, n)),
        None => (or, or),
    }
}

fn noise(n: i64, seed: u64) -> f32 {
    let mut z = (n as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ seed.wrapping_mul(0xd1b5_4a32_d192_ed03);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    ((z ^ (z >> 31)) >> 40) as f32 / (1u64 << 23) as f32 - 1.0
}

/// Noise that changes smoothly between whole numbers.
fn wave(x: f32, seed: u64) -> f32 {
    let (i, f) = (x.floor(), x - x.floor());
    let f = f * f * (3.0 - 2.0 * f);
    noise(i as i64, seed) * (1.0 - f) + noise(i as i64 + 1, seed) * f
}

/// Paints one form on the canvas; `false` when nothing of it is on the page.
fn form(o: &Map<String, Value>, c: &mut Canvas, ramp: &[Rgb], light: Point, seed: u64) -> Result<bool, String> {
    let m = area(o, c)?;
    if m.is_empty() {
        return Ok(false);
    }
    let (s, size) = (c.s as f32, c.size());
    let deep = m.depth(size);
    let widest = deep.iter().cloned().fold(0.0, f32::max) / s;
    let depth = get(o, "depth", (widest * 0.7).clamp(1.0, 24.0)).max(0.2);
    let shadow = get(o, "shadow", 0.35).clamp(0.0, 1.0);
    if shadow > 0.0 {
        // As far as the form stands out.
        let high = (depth * 0.4).max(0.9);
        let off = (-light.0 * high * s, -light.1 * high * 1.5 * s);
        let soft = m.grown((high * 1.6 * s) as usize + 2, size).blurred(0.5 * high * s);
        for (i, v) in soft.v.iter().enumerate() {
            let (x, y) = (soft.x + (i % soft.w) as i64 + off.0 as i64, soft.y + (i / soft.w) as i64 + off.1 as i64);
            if *v > 0.004 && x >= 0 && y >= 0 && x < size.0 as i64 && y < size.1 as i64 {
                let at = y as usize * size.0 + x as usize;
                let k = v * shadow;
                for ch in 0..3 {
                    c.rgb[at][ch] *= 1.0 - k * SHADE[ch];
                }
                c.shade[at] = 1.0 - (1.0 - c.shade[at]) * (1.0 - k);
            }
        }
    }
    // The surface: round towards its rim, level in the middle.
    let mut height = m.clone();
    for (h, d) in height.v.iter_mut().zip(&deep) {
        *h = (1.0 - (1.0 - (d / s / depth).min(1.0)).powi(2)).max(0.0).sqrt() * depth.min(4.0);
    }
    let height = height.grown((1.5 * s) as usize, size).blurred(0.5 * s);
    let (base, round, edge, rim) = (get(o, "tone", 0.5), get(o, "round", 0.6), get(o, "edge", 0.3), get(o, "edge_width", 0.8).max(0.05));
    let mut v: Vec<f32> = Vec::with_capacity(m.v.len());
    for i in 0..m.v.len() {
        let (x, y) = (m.x + (i % m.w) as i64, m.y + (i / m.w) as i64);
        let (gx, gy) = ((height.at(x + 1, y) - height.at(x - 1, y)) * s / 2.0, (height.at(x, y + 1) - height.at(x, y - 1)) * s / 2.0);
        v.push(base + round * 0.42 * (gx * -light.0 + gy * -light.1).clamp(-1.2, 1.2) - edge * (1.0 - deep[i] / s / rim).clamp(0.0, 1.0));
    }
    let mut add = |area: Mask, k: f32| {
        for i in 0..m.v.len() {
            v[i] += k * area.at(m.x + (i % m.w) as i64, m.y + (i / m.w) as i64);
        }
    };
    for f in list(o, "folds") {
        let p = f.get("line").or(f.get("shape")).and_then(points).filter(|p| p.len() >= 2).ok_or("a fold needs a line: {\"line\": [[x,y], …], \"width\": 1, \"dark\": 0.2}")?;
        let (from, to) = widths(f, 1.0);
        let p: Vec<Point> = p.iter().map(|(x, y)| (x * s, y * s)).collect();
        let k = f.get("light").and_then(num).or_else(|| f.get("dark").and_then(num).map(|d| -d.abs())).unwrap_or(-0.2);
        add(Mask::stroke(&curve(&p, false), from * s, if f.get("width").is_some_and(Value::is_array) { to * s } else { from * 0.5 * s }, size).grown((from.max(to) * s) as usize + 2, size).blurred(from * 0.45 * s), k);
    }
    for l in list(o, "lights") {
        let at = l.get("at").and_then(pair).ok_or("a light needs a place: {\"at\": [x,y], \"size\": [2,3], \"light\": 0.3}")?;
        let r = l.get("size").map_or(Some((1.5, 1.5)), |v| pair(v).or_else(|| num(v).map(|n| (n, n)))).ok_or("size is [radius x, radius y]")?;
        let k = l.get("light").and_then(num).or_else(|| l.get("dark").and_then(num).map(|d| -d.abs())).unwrap_or(0.3);
        for (i, v) in v.iter_mut().enumerate() {
            let (x, y) = ((m.x + (i % m.w) as i64) as f32 / s, (m.y + (i / m.w) as i64) as f32 / s);
            *v += k * (-((x - at.0) / r.0.max(0.1)).powi(2) - ((y - at.1) / r.1.max(0.1)).powi(2)).exp();
        }
    }
    if let Some(t) = o.get("strands").and_then(Value::as_object) {
        // Hair, grass, fur, wood, brushed metal: fine lines that fan out
        // from a point, or run one way.
        let (k, fine) = (get(t, "strength", 0.12), get(t, "width", 1.0).max(0.1));
        let from = t.get("from").and_then(pair);
        // Lines as long as the form is wide, however large it is painted.
        let reach = get(t, "length", (widest * 1.6).max(10.0)).max(1.0);
        let dir = t.get("along").and_then(pair).map_or((0.0, 1.0), |(x, y)| { let n = (x * x + y * y).sqrt().max(1e-3); (x / n, y / n) });
        for (i, v) in v.iter_mut().enumerate() {
            let (x, y) = ((m.x + (i % m.w) as i64) as f32 / s, (m.y + (i / m.w) as i64) as f32 / s);
            let (across, near) = match from {
                Some(f) => {
                    let r = ((x - f.0).powi(2) + (y - f.1).powi(2)).sqrt();
                    (((y - f.1).atan2(x - f.0) + 0.05 * (r / reach * 7.0).sin()) * reach / fine, (r / reach * 1.6).clamp(0.2, 1.0))
                }
                None => ((x * -dir.1 + y * dir.0 + 0.3 * wave((x * dir.0 + y * dir.1) * 3.5 / reach, seed ^ 7)) / fine, 1.0),
            };
            *v += k * near * wave(across, seed) * 1.6;
        }
    }
    let grain = get(o, "grain", 0.0);
    if grain != 0.0 {
        for (i, v) in v.iter_mut().enumerate() {
            let (x, y) = ((m.x + (i % m.w) as i64) / c.s as i64, (m.y + (i / m.w) as i64) / c.s as i64);
            *v += grain * noise(x * 7919 + y, seed);
        }
    }
    let solid = get(o, "opacity", 1.0).clamp(0.0, 1.0);
    let soft = get(o, "soft", 0.0);
    let cover = if soft > 0.0 { Some(m.clone().blurred(soft * s)) } else { None };
    for i in 0..m.v.len() {
        let k = cover.as_ref().map_or(m.v[i], |b| b.v[i]) * solid;
        if k <= 0.0 {
            continue;
        }
        let at = (m.y as usize + i / m.w) * size.0 + m.x as usize + i % m.w;
        let (new, was) = (tone(ramp, v[i]), c.on[at]);
        let all = k + was * (1.0 - k);
        for ch in 0..3 {
            c.rgb[at][ch] = (new[ch] * k + c.rgb[at][ch] * was * (1.0 - k)) / all;
        }
        c.on[at] = all;
    }
    Ok(true)
}

/// The finished picture at its true size, built layer by layer.
struct Page {
    w: usize,
    h: usize,
    rgb: Vec<Rgb>,
    on: Vec<f32>,
    /// Placed exactly: never recolored.
    exact: Vec<bool>,
}

impl Page {
    /// Reduces the canvas onto the page and clears it.
    fn take(&mut self, c: &mut Canvas, sharpen: f32, hard: bool) {
        let (w, h, s) = (self.w, self.h, c.s);
        let n = (s * s) as f32;
        let (mut rgb, mut on) = (vec![[0.0f32; 3]; w * h], vec![0.0f32; w * h]);
        for y in 0..h {
            for x in 0..w {
                let (mut sum, mut a, mut shade) = ([0.0f32; 3], 0.0, 0.0);
                for i in (0..s).flat_map(|dy| (0..s).map(move |dx| (y * s + dy) * w * s + x * s + dx)) {
                    a += c.on[i];
                    shade += c.shade[i] * (1.0 - c.on[i]);
                    for ch in 0..3 {
                        sum[ch] += c.rgb[i][ch] * c.on[i];
                    }
                }
                let i = y * w + x;
                if self.on[i] > 0.0 && shade > 0.0 {
                    for ch in 0..3 {
                        self.rgb[i][ch] *= 1.0 - shade / n * SHADE[ch];
                    }
                    self.exact[i] &= shade / n < 0.02;
                }
                if a > 0.0 {
                    rgb[i] = sum.map(|v| v / a);
                    on[i] = a / n;
                }
            }
        }
        let crisp = rgb.clone();
        for i in 0..w * h {
            let k = if hard { (on[i] >= 0.5) as u8 as f32 } else { on[i] };
            if k <= 0.0 {
                continue;
            }
            let mut p = crisp[i];
            if sharpen > 0.0 {
                // Against its neighbours in the same layer.
                let (mut mean, mut n) = ([0.0f32; 3], 0.0);
                for (dx, dy) in (-1i64..=1).flat_map(|dx| (-1i64..=1).map(move |dy| (dx, dy))) {
                    let (x, y) = ((i % w) as i64 + dx, (i / w) as i64 + dy);
                    if x >= 0 && y >= 0 && x < w as i64 && y < h as i64 && on[y as usize * w + x as usize] >= 0.5 {
                        let q = [4.0, 1.5, 0.6][(dx.abs() + dy.abs()) as usize];
                        n += q;
                        for ch in 0..3 {
                            mean[ch] += crisp[y as usize * w + x as usize][ch] * q;
                        }
                    }
                }
                if n > 0.0 {
                    for ch in 0..3 {
                        p[ch] = (p[ch] + (p[ch] - mean[ch] / n) * sharpen).clamp(0.0, 255.0);
                    }
                }
            }
            let was = self.on[i];
            let all = k + was * (1.0 - k);
            for ch in 0..3 {
                self.rgb[i][ch] = (p[ch] * k + self.rgb[i][ch] * was * (1.0 - k)) / all;
            }
            self.on[i] = all;
            self.exact[i] &= k < 0.02;
        }
        *c = Canvas::new(w, h, s);
    }

    fn put(&mut self, x: i64, y: i64, p: [u8; 4]) {
        if p[3] > 127 && x >= 0 && y >= 0 && (x as usize) < self.w && (y as usize) < self.h {
            let i = y as usize * self.w + x as usize;
            self.rgb[i] = [p[0] as f32, p[1] as f32, p[2] as f32];
            self.on[i] = 1.0;
            self.exact[i] = true;
        }
    }

    /// Holds everything painted to this many colors (exact pixels keep theirs).
    fn limit(&mut self, colors: usize) {
        let kept: std::collections::HashSet<[u8; 3]> = (0..self.on.len()).filter(|i| self.exact[*i]).map(|i| self.rgb[i].map(|v| v as u8)).collect();
        let k = colors.saturating_sub(kept.len()).max(2);
        let at: Vec<usize> = (0..self.on.len()).filter(|i| self.on[*i] > 0.0 && !self.exact[*i]).collect();
        let few: std::collections::HashSet<[u8; 3]> = at.iter().map(|i| self.rgb[*i].map(|v| v.round() as u8)).collect();
        if few.len() <= k {
            return;
        }
        // Split the widest group until there are enough, then settle.
        let mut boxes: Vec<Vec<usize>> = vec![at.clone()];
        while boxes.len() < k {
            let spread = |b: &Vec<usize>| {
                (0..3)
                    .map(|ch| {
                        let (lo, hi) = b.iter().fold((f32::MAX, f32::MIN), |(lo, hi), i| (lo.min(self.rgb[*i][ch]), hi.max(self.rgb[*i][ch])));
                        ((hi - lo) * [0.6, 1.0, 0.5][ch] * (b.len() as f32).powf(0.25), ch)
                    })
                    .max_by(|a, b| a.0.total_cmp(&b.0))
                    .unwrap_or((0.0, 0))
            };
            let Some((n, (width, ch))) = boxes.iter().enumerate().map(|(n, b)| (n, spread(b))).max_by(|a, b| a.1 .0.total_cmp(&b.1 .0)) else { break };
            if width <= 0.0 {
                break;
            }
            let mut b = boxes.swap_remove(n);
            b.sort_by(|p, q| self.rgb[*p][ch].total_cmp(&self.rgb[*q][ch]));
            let rest = b.split_off(b.len() / 2);
            boxes.push(b);
            boxes.push(rest);
        }
        let mean = |b: &[usize], rgb: &[Rgb]| { let n = b.len().max(1) as f32; [0, 1, 2].map(|ch| b.iter().map(|i| rgb[*i][ch]).sum::<f32>() / n) };
        let mut centers: Vec<Rgb> = boxes.iter().filter(|b| !b.is_empty()).map(|b| mean(b, &self.rgb)).collect();
        let near = |c: &[Rgb], p: Rgb| (0..c.len()).min_by(|a, b| apart(c[*a], p).total_cmp(&apart(c[*b], p))).unwrap_or(0);
        for _ in 0..if at.len() > 200_000 { 1 } else { 4 } {
            let mut sums = vec![([0.0f64; 3], 0usize); centers.len()];
            for i in &at {
                let sum = &mut sums[near(&centers, self.rgb[*i])];
                (0..3).for_each(|ch| sum.0[ch] += self.rgb[*i][ch] as f64);
                sum.1 += 1;
            }
            for (c, (sum, n)) in centers.iter_mut().zip(&sums) {
                if *n > 0 {
                    *c = sum.map(|v| (v / *n as f64) as f32);
                }
            }
        }
        for i in at {
            self.rgb[i] = centers[near(&centers, self.rgb[i])];
        }
    }
}

fn apart(a: Rgb, b: Rgb) -> f32 {
    0.6 * (a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + 0.5 * (a[2] - b[2]).powi(2)
}

fn list_forms<'a>(v: &'a Value, out: &mut Vec<&'a Map<String, Value>>) {
    for f in v.as_array().into_iter().flatten() {
        match f {
            Value::Object(o) if o.get("forms").is_some_and(Value::is_array) => list_forms(&o["forms"], out),
            Value::Object(o) => out.push(o),
            _ => {}
        }
    }
}

/// Paints the scene. Paths in it are taken from `dir`.
pub fn paint(scene: &Value, dir: &Path) -> Result<Painted, String> {
    let o = scene.as_object().ok_or("a scene is an object: {\"size\": [w, h], \"materials\": {…}, \"forms\": […]}")?;
    let size = o.get("size").and_then(pair).ok_or("size is missing: [width, height] in final pixels")?;
    let (w, h) = (size.0 as u64, size.1 as u64);
    if w == 0 || h == 0 || w > MAX_SIDE || h > MAX_SIDE {
        return Err(format!("size {w}×{h} cannot be painted: each side is 1 to {MAX_SIDE} pixels"));
    }
    let (w, h) = (w as usize, h as usize);
    // Pictures used more than once can have a short name.
    let short = o.get("pictures").and_then(Value::as_object);
    let file = |name: &str| dir.join(short.and_then(|s| s.get(name)).and_then(Value::as_str).unwrap_or(name));
    let mut named: HashMap<String, Vec<Rgb>> = HashMap::new();
    for (name, v) in o.get("materials").and_then(Value::as_object).into_iter().flatten() {
        let ramp = material(v, &named, dir).map_err(|e| format!("material \"{name}\": {e}"))?;
        named.insert(name.clone(), ramp);
    }
    let mut forms = Vec::new();
    list_forms(o.get("forms").ok_or("forms is missing: the list of what to paint, back to front")?, &mut forms);
    if forms.is_empty() || forms.len() > MAX_FORMS {
        return Err(format!("a scene has 1 to {MAX_FORMS} forms, this one {}", forms.len()));
    }
    let light = o.get("light").and_then(pair).map_or((-0.55, -0.6), |(x, y)| { let n = (x * x + y * y).sqrt().max(1e-3) / 0.81; (x / n, y / n) });
    let s = (LARGE / (w * h) as f32).sqrt().clamp(1.0, 8.0) as usize;
    let small = w * h <= 256 * 256;
    let hard = o.get("smooth").and_then(Value::as_bool).map_or(small, |s| !s);
    let sharpen = get(o, "sharpen", if small { 0.7 } else { 0.0 });
    let mut c = Canvas::new(w, h, s);
    let mut page = Page { w, h, rgb: vec![[0.0; 3]; w * h], on: vec![0.0; w * h], exact: vec![false; w * h] };
    if let Some(b) = o.get("background").and_then(Value::as_str).and_then(hex) {
        page.rgb.fill([b[0] as f32, b[1] as f32, b[2] as f32]);
        page.on.fill(b[3] as f32 / 255.0);
    }
    let mut notes = Vec::new();
    for (i, f) in forms.iter().enumerate() {
        let name = f.get("name").and_then(Value::as_str).map_or(format!("form {}", i + 1), |n| format!("\"{n}\""));
        let wrong = |e: String| format!("{name}: {e}");
        if let Some(p) = f.get("pixels") {
            page.take(&mut c, sharpen, hard);
            // Rows of letters and what each letter is; or rows of colors.
            let (x, y) = f.get("at").and_then(pair).unwrap_or((0.0, 0.0));
            let key: HashMap<char, [u8; 4]> = f.get("key").and_then(Value::as_object).into_iter().flatten().filter_map(|(k, v)| Some((k.chars().next()?, hex(v.as_str()?)?))).collect();
            let rows: Vec<&str> = match p {
                Value::String(s) => s.lines().collect(),
                other => other.as_array().into_iter().flatten().filter_map(Value::as_str).collect(),
            };
            // With a material and no key, digits are its tones: 0 the darkest.
            let tones = match f.get("material").filter(|_| key.is_empty()) {
                Some(m) => material(m, &named, dir).map_err(wrong)?,
                None => Vec::new(),
            };
            for (dy, row) in rows.iter().enumerate() {
                if !tones.is_empty() {
                    for (dx, ch) in row.chars().enumerate().filter(|(_, c)| !matches!(c, '.' | ' ')) {
                        let tone = ch.to_digit(10).ok_or_else(|| wrong(format!("'{ch}' is not a tone: with a material, rows are digits, 0 for its darkest color")))? as usize;
                        let c = tones[tone.min(tones.len() - 1)];
                        page.put(x as i64 + dx as i64, y as i64 + dy as i64, [c[0].round() as u8, c[1].round() as u8, c[2].round() as u8, 255]);
                    }
                    continue;
                }
                if key.is_empty() && row.split_whitespace().all(|t| hex(t).is_some() || t == ".") {
                    for (dx, t) in row.split_whitespace().enumerate() {
                        page.put(x as i64 + dx as i64, y as i64 + dy as i64, hex(t).unwrap_or([0; 4]));
                    }
                    continue;
                }
                for (dx, ch) in row.chars().enumerate().filter(|(_, c)| !matches!(c, '.' | ' ')) {
                    let color = key.get(&ch).ok_or_else(|| wrong(format!("the key has no color for '{ch}'")))?;
                    page.put(x as i64 + dx as i64, y as i64 + dy as i64, *color);
                }
            }
            continue;
        }
        if let Some(from) = f.get("picture").and_then(Value::as_str) {
            page.take(&mut c, sharpen, hard);
            let pic = open(&file(from)).map_err(wrong)?;
            let [rx, ry, rw, rh] = region(f.get("region"), &pic).map_err(wrong)?;
            let (x, y) = f.get("at").and_then(pair).unwrap_or((0.0, 0.0));
            let flip = f.get("mirror").and_then(Value::as_bool).unwrap_or(false);
            for (dx, dy) in (0..rw).flat_map(|dx| (0..rh).map(move |dy| (dx, dy))) {
                let from = if flip { rx + rw - 1 - dx } else { rx + dx };
                page.put(x as i64 + dx as i64, y as i64 + dy as i64, pic.get_pixel(from, ry + dy).0);
            }
            continue;
        }
        if let Some(real) = f.get("as") {
            // This shape, painted the way that real piece is painted.
            page.take(&mut c, sharpen, hard);
            let o = real.as_object().ok_or_else(|| wrong("as is {\"picture\": a real picture, \"at\": [x, y] on the piece meant}".into()))?;
            let from = o.get("picture").and_then(Value::as_str).ok_or_else(|| wrong("as needs a picture".into()))?;
            let at = o.get("at").map(|v| pair(v).map(|p| vec![p]).or_else(|| points(v)).unwrap_or_default()).unwrap_or_default();
            let (piece, moved) = trace::piece(&file(from), &at, o.get("region")).map_err(wrong)?;
            if let Some((x, y)) = moved {
                notes.push(format!("{name}: nothing is drawn at {:?} in that picture; painted after the nearest piece, at [{x}, {y}].", [at[0].0, at[0].1]));
            }
            let m = area(f, &c).map_err(wrong)?;
            let shape: Vec<bool> = (0..w * h).map(|i| {
                let (x, y) = ((i % w * s) as i64, (i / w * s) as i64);
                let sum: f32 = (0..s as i64).flat_map(|dy| (0..s as i64).map(move |dx| (dx, dy))).map(|(dx, dy)| m.at(x + dx, y + dy)).sum();
                sum * 2.0 >= (s * s) as f32
            }).collect();
            let mut new = finish::like(&piece, &shape, w, h, i as u64 + 1);
            if let Some(m) = f.get("material").or(f.get("color")) {
                let (ramp, (lo, hi)) = (material(m, &named, dir).map_err(wrong)?, finish::range(&piece));
                new.iter_mut().for_each(|c| *c = tone(&ramp, (luma(*c) - lo) / (hi - lo)));
            }
            if !shape.contains(&true) {
                notes.push(format!("{name} is outside the {w}×{h} picture, so none of it shows."));
            }
            for (i, c) in new.iter().enumerate().filter(|(i, _)| shape[*i]) {
                page.put((i % w) as i64, (i / w) as i64, [c[0].round() as u8, c[1].round() as u8, c[2].round() as u8, 255]);
            }
            continue;
        }
        let ramp = material(f.get("material").or(f.get("color")).unwrap_or(&Value::Null), &named, dir).map_err(wrong)?;
        if !form(f, &mut c, &ramp, light, i as u64 + 1).map_err(wrong)? {
            notes.push(format!("{name} is outside the {w}×{h} picture, so none of it shows."));
        }
    }
    page.take(&mut c, sharpen, hard);
    if let Some(n) = o.get("colors").and_then(num) {
        page.limit((n as usize).clamp(2, 4096));
    }
    let step = o.get("levels").and_then(num).filter(|l| *l >= 2.0).map(|l| 255.0 / (l.min(256.0) - 1.0));
    let mut image = RgbaImage::new(w as u32, h as u32);
    for (i, p) in image.pixels_mut().enumerate() {
        if page.on[i] > 0.0 {
            let v = page.rgb[i].map(|v| match step.filter(|_| !page.exact[i]) {
                Some(s) => ((v / s).round() * s).round() as u8,
                None => v.round() as u8,
            });
            *p = Rgba([v[0], v[1], v[2], (page.on[i] * 255.0).round() as u8]);
        }
    }
    if image.pixels().all(|p| p[3] == 0) {
        return Err("nothing was painted: every form lies outside the picture".into());
    }
    let lit: Vec<f32> = image.pixels().filter(|p| p[3] > 0).map(|p| luma([p[0] as f32, p[1] as f32, p[2] as f32])).collect();
    let (lo, hi) = lit.iter().fold((f32::MAX, f32::MIN), |(l, h), v| (l.min(*v), h.max(*v)));
    if hi - lo < 40.0 {
        notes.push("Everything is close to one brightness: give the materials darker and lighter ends.".into());
    }
    let mut owner: Vec<Option<usize>> = vec![None; w * h];
    for (k, f) in forms.iter().enumerate() {
        if let Ok(m) = area(f, &c) {
            let half = (s / 2) as i64;
            (0..w * h).filter(|i| m.at((i % w * s) as i64 + half, (i / w * s) as i64 + half) >= 0.5).for_each(|i| owner[i] = Some(k));
        } else if let (Some((x, y)), Some(rows)) = (f.get("at").and_then(pair), f.get("pixels").and_then(Value::as_array)) {
            for (dy, row) in rows.iter().filter_map(Value::as_str).enumerate() {
                for dx in row.chars().enumerate().filter(|(_, ch)| !matches!(ch, '.' | ' ')).map(|(dx, _)| dx) {
                    let (x, y) = (x as i64 + dx as i64, y as i64 + dy as i64);
                    if x >= 0 && y >= 0 && x < w as i64 && y < h as i64 {
                        owner[y as usize * w + x as usize] = Some(k);
                    }
                }
            }
        }
    }
    let plan = (w.max(h) <= 160).then(|| crate::plan::plan(&image, &owner));
    // What is placed by hand has its own finish, what is painted after a
    // real piece that piece's.
    let detail = detail(&image, &owner, forms.len()).into_iter().enumerate().filter(|(k, _)| !forms[*k].contains_key("pixels") && !forms[*k].contains_key("as")).filter_map(|(k, d)| Some((forms[k].get("name").and_then(Value::as_str).map_or(format!("form {}", k + 1), str::to_string), d?))).collect();
    Ok(Painted { image, notes, forms: forms.len(), detail, plan })
}
