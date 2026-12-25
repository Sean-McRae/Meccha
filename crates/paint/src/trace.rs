//! From a real picture to a scene: how it is built, as forms that can be
//! changed.

use crate::finish::Piece;
use crate::scene::region;
use crate::{luma, open, ramp_of, Rgb};
use image::RgbaImage;
use serde_json::{json, Value};
use std::path::Path;

/// Up to this many pixels wide and high, a picture opens pixel by pixel.
const EXACT: u32 = 160;
/// More detail than this is not a scene anyone can work with.
const MOST: usize = 60;
/// Parts smaller than this are placed pixel by pixel: an eye, a buckle.
const PLACED: usize = 26;

/// The areas of one color family in a picture, as a scene that paints
/// something close to it. `area` limits it to a part.
pub fn trace(path: &Path, area: Option<&Value>) -> Result<Value, String> {
    let pic = open(path)?;
    let [x0, y0, w, h] = region(area, &pic)?;
    let mut img = image::imageops::crop_imm(&pic, x0, y0, w, h).to_image();
    // Large pictures are read at a size where forms, not grain, remain.
    let most = 220.0;
    let shrink = (w.max(h) as f32 / most).max(1.0);
    if shrink > 1.0 {
        img = image::imageops::resize(&img, (w as f32 / shrink).round().max(1.0) as u32, (h as f32 / shrink).round().max(1.0) as u32, image::imageops::FilterType::Triangle);
    }
    // At this size every pixel was placed, so the scene keeps every pixel.
    if shrink == 1.0 && w.max(h) <= EXACT {
        return rows(&img, None);
    }
    let labels = areas(&img, 0.45, [8.0, 14.0], ((img.width() * img.height()) as f32 / 900.0).max(4.0));
    let n = labels.iter().max().map_or(0, |m| *m + 1) as usize;
    let (iw, ih) = (img.width() as usize, img.height() as usize);
    let mut cells: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (i, l) in labels.iter().enumerate().filter(|(_, l)| **l >= 0) {
        cells[*l as usize].push(i);
    }
    let mut order: Vec<usize> = (0..n).filter(|l| cells[*l].len() >= 4).collect();
    // Big ones lie behind small ones.
    order.sort_by_key(|l| std::cmp::Reverse(cells[*l].len()));
    order.truncate(MOST);
    let mut materials = serde_json::Map::new();
    let mut forms = Vec::new();
    let r1 = |v: f32| (v * 10.0).round() / 10.0;
    for (k, l) in order.iter().enumerate() {
        let px = |i: usize| { let p = img.as_raw(); [p[i * 4] as f32, p[i * 4 + 1] as f32, p[i * 4 + 2] as f32] };
        let mut colors: Vec<Rgb> = cells[*l].iter().map(|i| px(*i)).collect();
        let ramp = ramp_of(&mut colors);
        let (lo, hi) = (luma(ramp[0]), luma(ramp[ramp.len() - 1]).max(luma(ramp[0]) + 1.0));
        let value = |i: usize| (luma(px(i)) - lo) / (hi - lo);
        let mut tones: Vec<f32> = cells[*l].iter().map(|i| value(*i)).collect();
        tones.sort_by(f32::total_cmp);
        let mid = tones[tones.len() / 2];
        let outline = outline(&labels, *l as i32, iw, ih);
        if outline.len() < 3 {
            continue;
        }
        // The rim: how much darker the outermost pixels are.
        let rim: Vec<f32> = cells[*l].iter().filter(|i| { let (x, y) = (*i % iw, *i / iw); x == 0 || y == 0 || x + 1 == iw || y + 1 == ih || [**i - 1, **i + 1, **i - iw, **i + iw].iter().any(|j| labels[*j] != *l as i32) }).map(|i| value(*i)).collect();
        let edge = (mid - rim.iter().sum::<f32>() / rim.len().max(1) as f32).max(0.0) * 1.3;
        // Where the light falls: the strongest differences from the middle tone.
        let mut left: Vec<(usize, f32)> = cells[*l].iter().map(|i| (*i, value(*i) - mid)).collect();
        let reach = ((cells[*l].len() as f32).sqrt() / 5.0).max(1.2);
        let mut lights = Vec::new();
        for _ in 0..(cells[*l].len() / 20).min(10) {
            let score = |c: usize| {
                let (cx, cy) = ((c % iw) as f32, (c / iw) as f32);
                let (mut s, mut n) = (0.0, 0.0);
                for (i, v) in &left {
                    let d = ((*i % iw) as f32 - cx).powi(2) + ((*i / iw) as f32 - cy).powi(2);
                    let k = (-d / (reach * reach)).exp();
                    s += v * k;
                    n += k;
                }
                s / n.max(1e-3)
            };
            let step = (left.len() / 300).max(1);
            let Some((c, v)) = left.iter().step_by(step).map(|(i, _)| (*i, score(*i))).max_by(|a, b| a.1.abs().total_cmp(&b.1.abs())).filter(|(_, v)| v.abs() > 0.1) else { break };
            let (cx, cy) = ((c % iw) as f32, (c / iw) as f32);
            for (i, value) in left.iter_mut() {
                *value -= v * (-(((*i % iw) as f32 - cx).powi(2) + ((*i / iw) as f32 - cy).powi(2)) / (reach * reach)).exp();
            }
            lights.push(json!({"at": [r1((cx + 0.5) * shrink), r1((cy + 0.5) * shrink)], "size": [r1(reach * shrink), r1(reach * shrink)], "light": (v * 100.0).round() / 100.0}));
        }
        let name = format!("part {}", k + 1);
        materials.insert(name.clone(), json!(ramp.iter().map(|c| format!("#{:02x}{:02x}{:02x}", c[0] as u8, c[1] as u8, c[2] as u8)).collect::<Vec<_>>()));
        let shape: Vec<Value> = outline.iter().map(|(x, y)| json!([r1(x * shrink), r1(y * shrink)])).collect();
        let mut form = json!({"name": name, "material": name, "shape": shape, "sharp": true, "tone": (mid * 100.0).round() / 100.0, "round": 0, "edge": (edge * 100.0).round() / 100.0, "shadow": 0});
        if !lights.is_empty() {
            form["lights"] = Value::Array(lights);
        }
        forms.push(form);
    }
    if forms.is_empty() {
        return Err("nothing in that picture is large enough to be a form".into());
    }
    let clear = img.pixels().any(|p| p[3] < 128);
    let mut scene = json!({"size": [w, h]});
    if !clear {
        let p = img.get_pixel(0, 0);
        scene["background"] = json!(format!("#{:02x}{:02x}{:02x}", p[0], p[1], p[2]));
    }
    scene["materials"] = Value::Object(materials);
    scene["forms"] = Value::Array(forms);
    if shrink == 1.0 && w * h <= 40_000 {
        finish(&mut scene, &img);
    }
    Ok(scene)
}

/// The thing without its flat background, and that background.
fn alone(img: &RgbaImage) -> (RgbaImage, Option<image::Rgba<u8>>) {
    let (w, h) = (img.width() as usize, img.height() as usize);
    let clear = img.pixels().any(|p| p[3] < 128);
    let back = (!clear).then(|| *img.get_pixel(0, 0)).filter(|b| {
        let edge = (0..w).flat_map(|x| [(x, 0), (x, h - 1)]).chain((0..h).flat_map(|y| [(0, y), (w - 1, y)]));
        let (same, all) = edge.fold((0, 0), |(s, n), (x, y)| (s + usize::from(img.get_pixel(x as u32, y as u32) == b), n + 1));
        same * 10 > all * 6
    });
    let mut img = img.clone();
    if let Some(b) = back {
        img.pixels_mut().filter(|p| **p == b).for_each(|p| p[3] = 0);
    }
    (img, back)
}

/// The piece of a picture that lies at these points (what [`trace`] tells
/// apart as a part), or everything drawn in `area`. A point beside what is
/// drawn means the nearest part; where that was comes back too.
pub(crate) fn piece(path: &Path, at: &[(f32, f32)], area: Option<&Value>) -> Result<(Piece, Option<(f32, f32)>), String> {
    let pic = open(path)?;
    let whole = [0, 0, pic.width(), pic.height()];
    let [x0, y0, w, h] = if at.is_empty() { region(area, &pic)? } else { whole };
    let mut img = alone(&image::imageops::crop_imm(&pic, x0, y0, w, h).to_image()).0;
    // Brushwork is read at up to this size; larger only takes longer.
    let shrink = (w.max(h) as f32 / 700.0).max(1.0);
    if shrink > 1.0 {
        img = image::imageops::resize(&img, (w as f32 / shrink) as u32, (h as f32 / shrink) as u32, image::imageops::FilterType::Triangle);
    }
    let (w, h) = (img.width() as usize, img.height() as usize);
    let mut on: Vec<bool> = img.pixels().map(|p| p[3] > 127).collect();
    let mut moved = None;
    if !at.is_empty() {
        let coarse = (w.max(h) as f32 / 220.0).max(1.0);
        let small = if coarse > 1.0 { image::imageops::resize(&img, (w as f32 / coarse) as u32, (h as f32 / coarse) as u32, image::imageops::FilterType::Triangle) } else { img.clone() };
        let labels = if w.max(h) <= EXACT as usize { areas(&small, 0.15, [7.0, 13.0], 12.0) } else { areas(&small, 0.45, [8.0, 14.0], ((small.width() * small.height()) as f32 / 900.0).max(4.0)) };
        let label = |x: f32, y: f32| {
            let (x, y) = ((x / coarse) as i64, (y / coarse) as i64);
            (x >= 0 && y >= 0 && x < small.width() as i64 && y < small.height() as i64).then(|| labels[y as usize * small.width() as usize + x as usize]).filter(|l| *l >= 0)
        };
        let mut wanted: Vec<i32> = at.iter().filter_map(|(x, y)| label(x / shrink, y / shrink)).collect();
        if wanted.is_empty() {
            let far = |i: usize| { let (x, y) = ((i % small.width() as usize) as f32, (i / small.width() as usize) as f32); (x - at[0].0 / shrink / coarse).powi(2) + (y - at[0].1 / shrink / coarse).powi(2) };
            if let Some(i) = (0..labels.len()).filter(|i| labels[*i] >= 0).min_by(|a, b| far(*a).total_cmp(&far(*b))) {
                wanted.push(labels[i]);
                let full = |v: u32| (v as f32 * coarse * shrink).round();
                moved = Some((full(i as u32 % small.width()), full(i as u32 / small.width())));
            }
        }
        if wanted.is_empty() {
            return Err(format!("nothing is drawn at {at:?} in {}", path.display()));
        }
        on.iter_mut().enumerate().for_each(|(i, o)| *o &= label((i % w) as f32, (i / w) as f32).is_some_and(|l| wanted.contains(&l)));
    }
    let rgb = img.pixels().map(|p| [p[0] as f32, p[1] as f32, p[2] as f32]).collect();
    // Only the box it fills.
    let inside = || on.iter().enumerate().filter(|(_, o)| **o).map(|(i, _)| (i % w, i / w));
    let (x0, x1) = inside().fold((w, 0), |(a, b), (x, _)| (a.min(x), b.max(x)));
    let (y0, y1) = inside().fold((h, 0), |(a, b), (_, y)| (a.min(y), b.max(y)));
    if x0 > x1 || y0 > y1 {
        return Err(format!("nothing is drawn there in {}", path.display()));
    }
    let all: Vec<Rgb> = rgb;
    let take: Vec<usize> = (y0..=y1).flat_map(|y| (x0..=x1).map(move |x| y * w + x)).collect();
    Ok((Piece { w: x1 - x0 + 1, h: y1 - y0 + 1, on: take.iter().map(|i| on[*i]).collect(), rgb: take.iter().map(|i| all[*i]).collect() }, moved))
}

/// A small picture as layers that can be reshaped: each larger part is its
/// outline, its material and the real piece it is painted after (`called` is
/// the picture's name in the scene); only small details are pixels. `None`
/// for a picture too large for this.
pub fn layers(path: &Path, called: &str) -> Result<Option<Value>, String> {
    let pic = open(path)?;
    if pic.width().max(pic.height()) > EXACT {
        return Ok(None);
    }
    let mut scene = rows(&pic, Some(called))?;
    scene["pictures"] = json!({ called: path.to_string_lossy() });
    // What repainting a part loses (an eye in a face) stays as it is, a
    // detail of its own on top.
    let img = alone(&pic).0;
    let lost = spots(&scene, &img, 60.0);
    for (k, [x0, y0, x1, y1]) in lost.into_iter().take(12).enumerate() {
        let cell = |x: usize, y: usize| { let p = img.get_pixel(x as u32, y as u32); (p[3] > 127).then_some([p[0] as f32, p[1] as f32, p[2] as f32]) };
        let tones = tones((y0..=y1).flat_map(|y| (x0..=x1).map(move |x| (x, y))).filter_map(|(x, y)| cell(x, y)).collect());
        let rows: Vec<String> = (y0..=y1).map(|y| (x0..=x1).map(|x| cell(x, y).map_or('.', |c| {
            char::from(b'0' + (0..tones.len()).min_by(|a, b| dist(tones[*a], c).total_cmp(&dist(tones[*b], c))).unwrap_or(0) as u8)
        })).collect()).collect();
        let name = format!("detail {}, {}% down{}", k + 1, (y0 + y1) * 50 / img.height() as usize, [", left", "", ", right"][((x0 + x1) * 3 / (2 * img.width() as usize)).min(2)]);
        scene["materials"][&name] = json!(tones.iter().map(|c| format!("#{:02x}{:02x}{:02x}", c[0] as u8, c[1] as u8, c[2] as u8)).collect::<Vec<_>>());
        if let Some(forms) = scene["forms"].as_array_mut() {
            forms.push(json!({"name": name, "material": name, "at": [x0, y0], "pixels": rows}));
        }
    }
    Ok(Some(scene))
}

/// How much happens within each larger part of a real picture, as
/// [`crate::Painted::detail`] says it of a painted one.
pub fn detail(path: &Path) -> Vec<f32> {
    let Ok(img) = open(path) else { return Vec::new() };
    if img.width().max(img.height()) > EXACT {
        return Vec::new();
    }
    let img = alone(&img).0;
    let labels = areas(&img, 0.15, [7.0, 13.0], 12.0);
    let owner: Vec<Option<usize>> = labels.iter().map(|l| usize::try_from(*l).ok()).collect();
    crate::scene::detail(&img, &owner, owner.iter().flatten().max().map_or(0, |m| m + 1)).into_iter().flatten().collect()
}

/// How much of all that is outlined in a scene of [`layers`] is its largest
/// layer, 0 to 1.
pub fn largest_share(scene: &Value) -> f32 {
    let area = |shape: &Value| {
        let p: Vec<(f32, f32)> = shape.as_array().into_iter().flatten().map(|p| (p[0].as_f64().unwrap_or(0.0) as f32, p[1].as_f64().unwrap_or(0.0) as f32)).collect();
        (0..p.len()).map(|i| { let (a, b) = (p[i], p[(i + 1) % p.len()]); a.0 * b.1 - b.0 * a.1 }).sum::<f32>().abs() / 2.0
    };
    let areas: Vec<f32> = scene["forms"].as_array().into_iter().flatten().map(|f| area(&f["shape"])).filter(|a| *a > 0.0).collect();
    let all: f32 = areas.iter().sum();
    if all > 0.0 { areas.iter().copied().fold(0.0, f32::max) / all } else { 1.0 }
}

/// A small picture part by part: each part its material (the colors it runs
/// through, dark to light) and its pixels as digits into them.
///
/// With `after`, larger parts are outlines painted after that picture.
fn rows(img: &RgbaImage, after: Option<&str>) -> Result<Value, String> {
    let (w, h) = (img.width() as usize, img.height() as usize);
    let (img, back) = alone(img);
    let labels = areas(&img, 0.15, [7.0, 13.0], 12.0);
    let mut cells: std::collections::BTreeMap<i32, Vec<usize>> = Default::default();
    labels.iter().enumerate().filter(|(_, l)| **l >= 0).for_each(|(i, l)| cells.entry(*l).or_default().push(i));
    let mut parts: Vec<Vec<usize>> = cells.into_values().collect();
    parts.sort_by_key(|c| std::cmp::Reverse(c.len()));
    let px = |i: usize| { let p = img.as_raw(); [p[i * 4] as f32, p[i * 4 + 1] as f32, p[i * 4 + 2] as f32] };
    // Parts of one material share it: the skin of a face and of a hand.
    let mut kinds: Vec<([f32; 3], Vec<usize>)> = Vec::new();
    for (k, part) in parts.iter().enumerate() {
        let mean = part.iter().fold([0.0; 3], |m, i| { let f = feel(px(*i), 0.1); [0, 1, 2].map(|c| m[c] + f[c] / part.len() as f32) });
        match kinds.iter_mut().filter(|(m, _)| dist(*m, mean) < 90.0).min_by(|a, b| dist(a.0, mean).total_cmp(&dist(b.0, mean))) {
            Some((_, of)) => of.push(k),
            None => kinds.push((mean, vec![k])),
        }
    }
    let mut materials = serde_json::Map::new();
    let mut of = vec![(String::new(), Vec::new()); parts.len()];
    for (n, (_, members)) in kinds.iter().enumerate() {
        let middle = members.iter().flat_map(|k| parts[*k].iter()).fold([0.0f32; 3], |m, i| { let c = px(*i); [0, 1, 2].map(|k| m[k] + c[k]) });
        let count = members.iter().map(|k| parts[*k].len()).sum::<usize>().max(1) as f32;
        let mut name = called(middle.map(|v| v / count)).to_string();
        if materials.contains_key(&name) {
            name = format!("{name} {}", n + 1);
        }
        let tones = tones(members.iter().flat_map(|k| parts[*k].iter().map(|i| px(*i))).collect());
        materials.insert(name.clone(), json!(tones.iter().map(|c| format!("#{:02x}{:02x}{:02x}", c[0] as u8, c[1] as u8, c[2] as u8)).collect::<Vec<_>>()));
        members.iter().for_each(|k| of[*k] = (name.clone(), tones.clone()));
    }
    let mut rank: Vec<Option<usize>> = vec![None; w * h];
    parts.iter().enumerate().for_each(|(k, p)| p.iter().for_each(|i| rank[*i] = Some(k)));
    let mut forms = Vec::new();
    for (k, (part, (material, tones))) in parts.iter().zip(&of).enumerate() {
        let nearest = |c: Rgb| (0..tones.len()).min_by(|a, b| dist(tones[*a], c).total_cmp(&dist(tones[*b], c))).unwrap_or(0);
        let (x0, x1) = part.iter().fold((w, 0), |(a, b), i| (a.min(i % w), b.max(i % w)));
        let (y0, y1) = part.iter().fold((h, 0), |(a, b), i| (a.min(i / w), b.max(i / w)));
        let mut grid = vec![vec!['.'; x1 - x0 + 1]; y1 - y0 + 1];
        part.iter().for_each(|i| grid[i / w - y0][i % w - x0] = char::from(b'0' + nearest(px(*i)) as u8));
        // A point well inside it, to mean this part by.
        let mine: std::collections::HashSet<usize> = part.iter().copied().collect();
        let deep = |i: usize| (1..8).take_while(|r| [i.wrapping_sub(*r), i + r, i.wrapping_sub(r * w), i + r * w].iter().all(|j| mine.contains(j))).count();
        let inside = part.iter().copied().max_by_key(|i| deep(*i)).unwrap_or(part[0]);
        let (mx, my) = part.iter().fold((0, 0), |(a, b), i| (a + i % w, b + i / w));
        let (mx, my) = (mx * 3 / (part.len() * w), my * 100 / (part.len() * h));
        let name = format!("{}: {material}, {}% down{}", k + 1, my, [", left", "", ", right"][mx.min(2)]);
        if let Some(picture) = after.filter(|_| part.len() >= PLACED) {
            // A little under the parts that lie on it, so that moving one of
            // them opens no gap.
            let below = |i: usize| rank[i].is_some_and(|r| r > k);
            let mut under = vec![-1i32; w * h];
            part.iter().for_each(|i| under[*i] = 0);
            for i in part {
                let (x, y) = (i % w, i / w);
                let next = [(x > 0).then(|| i - 1), (x + 1 < w).then(|| i + 1), (y > 0).then(|| i - w), (y + 1 < h).then(|| i + w)];
                next.into_iter().flatten().filter(|j| below(*j)).for_each(|j| under[j] = 0);
            }
            let shape: Vec<Value> = outline(&under, 0, w, h).iter().map(|(x, y)| json!([*x as i64, *y as i64])).collect();
            if shape.len() >= 3 {
                forms.push(json!({"name": name, "shape": shape, "sharp": true, "as": {"picture": picture, "at": [inside % w, inside / w]}}));
                continue;
            }
        }
        forms.push(json!({"name": name, "inside": [inside % w, inside / w], "material": material, "at": [x0, y0], "pixels": grid.iter().map(|r| r.iter().collect::<String>()).collect::<Vec<_>>()}));
    }
    if forms.is_empty() {
        return Err("that picture is empty".into());
    }
    let mut scene = json!({"size": [w, h]});
    if let Some(p) = back {
        scene["background"] = json!(format!("#{:02x}{:02x}{:02x}", p[0], p[1], p[2]));
    }
    // Only the ones something is painted in.
    materials.retain(|m, _| forms.iter().any(|f| f["material"] == m.as_str()));
    scene["materials"] = Value::Object(materials);
    scene["forms"] = Value::Array(forms);
    Ok(scene)
}

fn dist(a: Rgb, b: Rgb) -> f32 {
    (0..3).map(|c| (a[c] - b[c]).powi(2)).sum()
}

/// Where a color lies: its hue and strength whatever the light, and `light`
/// of its brightness.
fn feel(c: Rgb, light: f32) -> [f32; 3] {
    let l = luma(c);
    let k = 160.0 / (l + 60.0);
    [(c[0] - l) * k, (c[2] - l) * k, l * light]
}

/// A plain word for a color.
fn called(c: Rgb) -> &'static str {
    let (hi, lo) = (c[0].max(c[1]).max(c[2]), c[0].min(c[1]).min(c[2]));
    let l = luma(c);
    if hi - lo < 22.0 || (hi - lo) / hi.max(1.0) < 0.13 {
        return match l as u32 { 0..=50 => "black", 51..=190 => "grey", _ => "white" };
    }
    let d = hi - lo;
    let hue = 60.0 * if hi == c[0] { ((c[1] - c[2]) / d).rem_euclid(6.0) } else if hi == c[1] { (c[2] - c[0]) / d + 2.0 } else { (c[0] - c[1]) / d + 4.0 };
    match hue as u32 {
        10..=44 if l > 165.0 && d / hi < 0.45 => "pale orange",
        12..=48 if l < 125.0 => "brown",
        10..=20 | 21..=38 => "orange",
        39..=66 => "yellow",
        67..=165 => "green",
        166..=195 => "teal",
        196..=255 => "blue",
        256..=300 => "purple",
        301..=340 => "pink",
        _ => "red",
    }
}

/// At most ten colors that stand for these, dark to light.
fn tones(mut colors: Vec<Rgb>) -> Vec<Rgb> {
    colors.sort_by(|a, b| luma(*a).total_cmp(&luma(*b)));
    let mut kinds = colors.clone();
    kinds.dedup();
    let n = kinds.len().min(10);
    let mut means: Vec<Rgb> = (0..n).map(|i| kinds[(i * 2 + 1) * kinds.len() / (n * 2)]).collect();
    for _ in 0..12 {
        let mut sum = vec![([0.0f32; 3], 0.0f32); n];
        for c in &colors {
            let k = (0..n).min_by(|a, b| dist(means[*a], *c).total_cmp(&dist(means[*b], *c))).unwrap_or(0);
            (0..3).for_each(|v| sum[k].0[v] += c[v]);
            sum[k].1 += 1.0;
        }
        (0..n).filter(|k| sum[*k].1 > 0.0).for_each(|k| means[k] = sum[k].0.map(|v| (v / sum[k].1).round()));
    }
    means.sort_by(|a, b| luma(*a).total_cmp(&luma(*b)));
    means
}

/// What only small pictures have: a counted palette, and details of a few
/// pixels (an eye, a buckle) that are placed, not painted.
fn finish(scene: &mut Value, img: &RgbaImage) {
    let used: std::collections::HashSet<[u8; 3]> = img.pixels().filter(|p| p[3] > 127).map(|p| [p[0], p[1], p[2]]).collect();
    if used.len() <= 256 {
        scene["colors"] = json!(used.len());
    }
    if used.iter().flatten().all(|v| { let q = (*v as f32 / 255.0 * 31.0).round(); (q * 255.0 / 31.0 - *v as f32).abs() < 4.6 }) {
        scene["levels"] = json!(32);
    }
    for (k, [x0, y0, x1, y1]) in spots(scene, img, 85.0).into_iter().take(10).enumerate() {
        let rows: Vec<String> = (y0..=y1)
            .map(|y| (x0..=x1).map(|x| { let p = img.get_pixel(x as u32, y as u32); if p[3] > 127 { format!("{:02x}{:02x}{:02x}", p[0], p[1], p[2]) } else { ".".into() } }).collect::<Vec<_>>().join(" "))
            .collect();
        if let Some(forms) = scene["forms"].as_array_mut() {
            forms.push(json!({"name": format!("detail {}", k + 1), "at": [x0, y0], "pixels": rows}));
        }
    }
}

/// Small filled places where the painted scene is far from the real picture:
/// left, top, right, bottom, the largest first.
fn spots(scene: &Value, img: &RgbaImage, far: f32) -> Vec<[usize; 4]> {
    let Ok(now) = crate::paint(scene, Path::new(".")) else { return Vec::new() };
    let (w, h) = (img.width() as usize, img.height() as usize);
    let off = |i: usize| {
        let (a, b) = (img.get_pixel((i % w) as u32, (i / w) as u32), now.image.get_pixel((i % w) as u32, (i / w) as u32));
        a[3] > 127 && (0..3).map(|c| (a[c] as f32 - b[c] as f32).powi(2)).sum::<f32>().sqrt() > far
    };
    let mut seen = vec![false; w * h];
    let mut spots: Vec<(usize, [usize; 4])> = Vec::new();
    for i in 0..w * h {
        if seen[i] || !off(i) {
            continue;
        }
        let (mut stack, mut n, mut b) = (vec![i], 0, [usize::MAX, usize::MAX, 0, 0]);
        seen[i] = true;
        while let Some(j) = stack.pop() {
            let (x, y) = (j % w, j / w);
            n += 1;
            b = [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)];
            for (dx, dy) in (-1i64..=1).flat_map(|dx| (-1i64..=1).map(move |dy| (dx, dy))) {
                let (x, y) = (x as i64 + dx, y as i64 + dy);
                if x >= 0 && y >= 0 && x < w as i64 && y < h as i64 {
                    let k = y as usize * w + x as usize;
                    if !seen[k] && off(k) {
                        seen[k] = true;
                        stack.push(k);
                    }
                }
            }
        }
        // Filled spots, not long rims.
        let (bw, bh) = (b[2] - b[0] + 1, b[3] - b[1] + 1);
        if n >= 5 && n * 3 >= bw * bh && bw * bh <= 400 {
            spots.push((n, b));
        }
    }
    spots.sort_by_key(|(n, _)| std::cmp::Reverse(*n));
    spots.into_iter().map(|(_, b)| b).collect()
}

/// Which area each pixel belongs to; -1 where the picture is empty.
///
/// `light` is how much brightness counts beside hue, `limits` how far apart
/// two areas may be and still be one, `least` the pixels an area needs.
fn areas(img: &RgbaImage, light: f32, limits: [f32; 2], least: f32) -> Vec<i32> {
    let (w, h) = (img.width() as usize, img.height() as usize);
    // Hue counts most: one material runs from dark to light.
    let v: Vec<Option<[f32; 3]>> = img.pixels().map(|p| (p[3] > 127).then(|| feel([p[0] as f32, p[1] as f32, p[2] as f32], light))).collect();
    let gap = |a: [f32; 3], b: [f32; 3]| dist(a, b).sqrt();
    let mut parent: Vec<usize> = (0..w * h).collect();
    fn root(p: &mut [usize], mut i: usize) -> usize {
        while p[i] != i {
            p[i] = p[p[i]];
            i = p[i];
        }
        i
    }
    // Region merging, nearest pairs first; a region's mean must stay near.
    let mut sum: Vec<([f32; 3], f32)> = v.iter().map(|c| (c.unwrap_or([0.0; 3]), 1.0)).collect();
    let mut pairs: Vec<(f32, usize, usize)> = Vec::new();
    for i in 0..w * h {
        let Some(a) = v[i] else { continue };
        for (j, ok) in [(i + 1, i % w + 1 < w), (i + w, i / w + 1 < h)] {
            if let Some(b) = ok.then(|| v[j]).flatten() {
                pairs.push((gap(a, b), i, j));
            }
        }
    }
    pairs.sort_by(|a, b| a.0.total_cmp(&b.0));
    for limit in limits {
        for (_, i, j) in &pairs {
            let (a, b) = (root(&mut parent, *i), root(&mut parent, *j));
            if a == b {
                continue;
            }
            let mean = |s: &([f32; 3], f32)| s.0.map(|v| v / s.1);
            let d = gap(mean(&sum[a]), mean(&sum[b]));
            // A tiny area joins whatever it is nearest to.
            let small = sum[a].1.min(sum[b].1);
            if d < limit * (1.0 + 8.0 / small.sqrt().max(1.0) * 0.1) {
                parent[b] = a;
                let (s, n) = sum[b];
                (0..3).for_each(|k| sum[a].0[k] += s[k]);
                sum[a].1 += n;
            }
        }
    }
    // What is still too small to be a form goes to its closest neighbour.
    for _ in 0..3 {
        for (_, i, j) in &pairs {
            let (a, b) = (root(&mut parent, *i), root(&mut parent, *j));
            if a != b && sum[a].1.min(sum[b].1) < least {
                parent[b] = a;
                let (s, n) = sum[b];
                (0..3).for_each(|k| sum[a].0[k] += s[k]);
                sum[a].1 += n;
            }
        }
    }
    let mut names = std::collections::HashMap::new();
    (0..w * h)
        .map(|i| {
            v[i]?;
            let r = root(&mut parent, i);
            let next = names.len() as i32;
            Some(*names.entry(r).or_insert(next))
        })
        .map(|l| l.unwrap_or(-1))
        .collect()
}

/// The outer outline of an area, thinned to the points that shape it.
fn outline(labels: &[i32], l: i32, w: usize, h: usize) -> Vec<(f32, f32)> {
    let inside = |x: i64, y: i64| x >= 0 && y >= 0 && x < w as i64 && y < h as i64 && labels[y as usize * w + x as usize] == l;
    let Some(first) = labels.iter().position(|v| *v == l) else { return Vec::new() };
    // Walk the cracks between pixels, the area on the right hand.
    let start = ((first % w) as i64, (first / w) as i64);
    let (mut p, mut d) = (start, (1i64, 0i64));
    let mut walk = vec![p];
    for _ in 0..labels.len() * 4 {
        p = (p.0 + d.0, p.1 + d.1);
        if p == start {
            break;
        }
        walk.push(p);
        // The two pixels ahead, left and right of the way.
        let ahead = |side: (i64, i64)| inside(p.0 + (d.0 + side.0 - 1).div_euclid(2), p.1 + (d.1 + side.1 - 1).div_euclid(2));
        let right = (-d.1, d.0);
        let left = (d.1, -d.0);
        d = if ahead(left) { left } else if ahead(right) { d } else { right };
    }
    let points: Vec<(f32, f32)> = walk.iter().map(|(x, y)| (*x as f32, *y as f32)).collect();
    let far = (0..points.len()).max_by(|a, b| off(points[*a], points[0], points[0]).total_cmp(&off(points[*b], points[0], points[0]))).unwrap_or(0);
    let mut out = thin(&points[..=far], 0.75);
    out.pop();
    let mut back = points[far..].to_vec();
    back.push(points[0]);
    out.extend(thin(&back, 0.75));
    out.pop();
    out
}

fn off(p: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let n = dx * dx + dy * dy;
    let t = if n == 0.0 { 0.0 } else { (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / n).clamp(0.0, 1.0) };
    ((p.0 - a.0 - dx * t).powi(2) + (p.1 - a.1 - dy * t).powi(2)).sqrt()
}

/// Douglas and Peucker: only the points that matter.
fn thin(p: &[(f32, f32)], by: f32) -> Vec<(f32, f32)> {
    if p.len() < 3 {
        return p.to_vec();
    }
    let (a, b) = (p[0], p[p.len() - 1]);
    let (at, most) = (1..p.len() - 1).map(|i| (i, off(p[i], a, b))).max_by(|a, b| a.1.total_cmp(&b.1)).unwrap();
    if most <= by {
        return vec![a, b];
    }
    let mut out = thin(&p[..=at], by);
    out.pop();
    out.extend(thin(&p[at..], by));
    out
}
