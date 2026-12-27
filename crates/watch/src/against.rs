//! One file held against another: the same measures on both, lined up in
//! time, the biggest difference first.

use crate::sheet::{self, Cell};
use crate::sight::{change, portion, Seen};
use crate::sound::Heard;
use crate::{spans, take, times, trim, Options, Report, Strip, Taken};
use std::path::Path;

/// Differences listed; fixing the biggest changes the rest.
const TOP: usize = 12;
/// Lighter differences than this nobody notices.
const LEAST: f64 = 0.15;
/// Looked for: one file starting later than the other, up to this many seconds.
const LATER: f64 = 3.0;

/// How heavy a difference is (1: anyone notices) and what it is.
type Item = (f64, String);

/// How `result` differs from `reference`.
pub fn compare(reference: &Path, result: &Path, options: &Options) -> Result<Report, String> {
    let which = |name: &'static str| move |e: String| if e == "Stopped." { e } else { format!("{name}: {e}") };
    let a = take(reference, options, None).map_err(which("The first file"))?;
    let size = a.source.sight.as_ref().map_or((0, 0), |s| (s.w, s.h));
    let b = take(result, options, Some(size)).map_err(which("The second file"))?;
    let mut text = format!("Reference: {}\nResult:    {}", a.about(), b.about());
    if a.seen.is_some() != b.seen.is_some() && a.heard.is_some() != b.heard.is_some() {
        return Err(format!("{text}\nOne has only pictures and the other only sound: nothing in them can be held against each other."));
    }
    let mut items: Vec<Item> = Vec::new();
    let mut alike: Vec<f64> = Vec::new();
    let (la, lb) = (a.source.to - a.source.from, b.source.to - b.source.from);
    if (la - lb).abs() > 0.03 {
        items.push(((la - lb).abs() / la.max(lb) * 10.0, format!("Length: reference {la:.2} s, result {lb:.2} s ({:.2} s {}).", (la - lb).abs(), if lb > la { "too long" } else { "too short" })));
    }
    // Times below are counted from the start of each part.
    let shift = shift(&a, &b);
    if shift.abs() > 0.0 {
        items.push(((shift.abs() / 0.12).min(4.0), format!("Timing: the result runs {:.2} s {} than the reference. The rest is compared with that taken out.", shift.abs(), if shift > 0.0 { "later" } else { "earlier" })));
    }
    let shared = (la.min(lb - shift)).min(la) - (-shift).max(0.0);
    let mut boxes = Vec::new();
    match (&a.seen, &b.seen) {
        (Some(x), Some(y)) => {
            alike.push(pictures(&a, x, &b, y, shift, &mut items));
            boxes = moments(&a, x, &b, y, shift);
        }
        (Some(_), None) => items.push((6.0, "The result has no picture.".into())),
        (None, Some(_)) => items.push((3.0, "The result has a picture, the reference has none.".into())),
        _ => {}
    }
    match (&a.heard, &b.heard) {
        (Some(x), Some(y)) if x.mute() != y.mute() => items.push((6.0, format!("The {} is silent, the {} is not.", if x.mute() { "reference" } else { "result" }, if x.mute() { "result" } else { "reference" }))),
        (Some(x), Some(y)) if !x.mute() => alike.push(sounds(x, y, shift, a.source.from, &mut items)),
        (Some(x), None) if !x.mute() => items.push((6.0, "The result has no sound, the reference has.".into())),
        (None, Some(y)) if !y.mute() => items.push((4.0, "The result has sound, the reference has none.".into())),
        _ => {}
    }
    items.retain(|i| i.0 >= LEAST);
    items.sort_by(|p, q| q.0.total_cmp(&p.0));
    let same = items.is_empty();
    let likeness = if same { 1.0 } else { (alike.iter().sum::<f64>() / alike.len().max(1) as f64 * (shared / la.max(lb)).clamp(0.0, 1.0)).clamp(0.0, 0.999) };
    if same {
        text += "\n\nNo measure tells them apart. Look at the sheet once more: what a measure misses, the eye may find.";
    } else {
        text += &format!("\n\n{:.0}% alike, moment by moment. What differs, biggest first (times in the reference):", likeness * 100.0);
        for (i, (_, what)) in items.iter().take(TOP).enumerate() {
            text += &format!("\n{}. {what}", i + 1);
        }
        if items.len() > TOP {
            text += &format!("\n…and {} smaller ones.", items.len() - TOP);
        }
    }
    text += &measures(&a, &b);
    // The sheet: the same moments of both, one above the other.
    let strips = [&a, &b].iter().filter(|t| t.heard.as_ref().is_some_and(|h| !h.mute())).count() as u32;
    let (mut files, mut shown) = (Vec::new(), Vec::new());
    let mut grid = sheet::grid(1, (1, 1), None, 0, 1);
    if let (Some(x), Some(_)) = (&a.seen, &b.seen) {
        let frame = (a.source.area[2], a.source.area[3]);
        let both = |t: &f64| t - a.source.from + shift >= -1e-6 && t - a.source.from + shift < lb;
        let room = options.size.map_or(10, |s| sheet::grid(1, frame, Some(s), strips, 2).room);
        let mut next = None;
        shown = match options.fps {
            Some(fps) => {
                let room = options.size.map_or(24, |_| room);
                let (t, n) = crate::steady(a.source.from, a.source.to, fps.min(a.source.sight.as_ref().map_or(fps, |s| s.fps.max(1.0))), room);
                next = n;
                t
            }
            None => {
                let mut t = x.pick(room);
                // The moments that differ most are always among them.
                for (at, _) in boxes.iter().take(2) {
                    if let Some(near) = t.iter_mut().skip(1).min_by(|p, q| (**p - at).abs().total_cmp(&(**q - at).abs())) {
                        *near = *at;
                    }
                }
                t
            }
        };
        shown.sort_by(f64::total_cmp);
        shown.dedup();
        shown.retain(both);
        grid = sheet::grid(shown.len(), frame, options.size, strips, 2);
        let other: Vec<f64> = shown.iter().map(|t| (t - a.source.from + shift).max(0.0) + b.source.from).collect();
        let (p, q) = (a.source.stills(&shown, grid.cell)?, b.source.stills(&other, grid.cell)?);
        let cells = |images: Vec<Option<image::RgbImage>>, times: &[f64], marked: bool| -> Vec<Cell> {
            images.into_iter().enumerate().map(|(i, image)| Cell { number: i + 1, at: times[i], image, boxed: marked.then(|| boxes.iter().min_by(|a, b| (a.0 - shown[i]).abs().total_cmp(&(b.0 - shown[i]).abs())).filter(|b| (b.0 - shown[i]).abs() < 0.06).and_then(|b| b.1)).flatten() }).collect()
        };
        files = vec![cells(p, &shown, false), cells(q, &other, true)];
        if let Some(next) = next {
            text += &format!("\nThe sheet is full: call again with start={next:.2} for the moments after it.");
        }
    }
    let span = la.max(lb);
    let marks = |from: f64, by: f64| shown.iter().map(|t| t - a.source.from + by + from).collect::<Vec<_>>();
    let strips: Vec<Strip> = [a.strip("REFERENCE", marks(a.source.from, 0.0), span, b.heard.as_ref()), b.strip("RESULT", marks(b.source.from, shift), span, a.heard.as_ref())].into_iter().flatten().collect();
    let picture = if files.iter().all(Vec::is_empty) && strips.is_empty() { None } else { Some(sheet::draw(files, grid, &strips)?) };
    if picture.is_some() {
        text += match (!shown.is_empty(), !strips.is_empty()) {
            (true, false) => "\n\nAttached: the same moments of both, the result below the reference, a red box around where it differs.",
            (true, true) => "\n\nAttached: the same moments of both, the result below the reference, a red box around where it differs; then the sound of each: waveform and spectrum, on one scale.",
            _ => "\n\nAttached: the sound of each, on one scale: waveform, then spectrum (low pitches at the bottom, bright is loud), blue ticks where a sound starts.",
        };
    }
    Ok(Report { text, picture, same, likeness, sound: None })
}

/// How much later the result runs, when lining it up helps clearly.
fn shift(a: &Taken, b: &Taken) -> f64 {
    const STEP: f64 = 0.02;
    // What each shows and sounds like at every step, as one row of numbers.
    let rows = |t: &Taken, picture: bool| -> Vec<Vec<f32>> {
        let n = ((t.source.to - t.source.from).min(60.0) / STEP) as usize;
        (0..n).map(|i| {
            let at = i as f64 * STEP;
            match (&t.seen, &t.heard) {
                (Some(s), _) if picture => s.coarse[s.film.on_show(t.source.from + at)].iter().map(|v| v / 255.0).collect(),
                (_, Some(h)) => {
                    let row = &h.bands[((at / h.step) as usize).min(h.bands.len() - 1)];
                    row.chunks(8).map(|c| (c.iter().sum::<f32>() / 8.0 - h.top).max(-60.0) / 60.0).collect()
                }
                _ => Vec::new(),
            }
        }).collect()
    };
    let sound = a.heard.as_ref().zip(b.heard.as_ref()).is_some_and(|(x, y)| !x.mute() && !y.mute());
    let sight = a.seen.as_ref().zip(b.seen.as_ref()).is_some_and(|(x, y)| !x.film.sparse && !y.film.sparse && x.coarse[0].len() == y.coarse[0].len());
    // Sound tells the time best; pictures do where there is none.
    for picture in [false, true] {
        if !(if picture { sight } else { sound }) {
            continue;
        }
        let (x, y) = (rows(a, picture), rows(b, picture));
        let most = ((LATER / STEP) as usize).min(x.len().min(y.len()) / 3) as i64;
        let off = |by: i64| -> f32 {
            let (mut sum, mut n) = (0.0f32, 0u32);
            for (i, p) in x.iter().enumerate() {
                if let Some(q) = usize::try_from(i as i64 + by).ok().and_then(|j| y.get(j)) {
                    sum += p.iter().zip(q).map(|(p, q)| (p - q).abs()).sum::<f32>() / p.len().max(1) as f32;
                    n += 1;
                }
            }
            sum / n.max(1) as f32
        };
        let stay = off(0);
        if stay < 0.004 {
            return 0.0;
        }
        let best = (-most..=most).map(|by| (off(by), by)).min_by(|p, q| p.0.total_cmp(&q.0).then(p.1.abs().cmp(&q.1.abs())));
        if let Some((least, _)) = best.filter(|b| b.0 < stay * 0.6 && b.1.abs() >= 2) {
            // What repeats fits at many places nearly as well: the nearest is meant.
            let good = |by: i64| (-most..=most).contains(&by) && off(by) <= least + (stay - least) * 0.01;
            let mut by = (0..=most).flat_map(|k| [k, -k]).find(|k| good(*k)).unwrap_or(0);
            while let Some(next) = [by - 1, by + 1].into_iter().find(|k| (-most..=most).contains(k) && off(*k) < off(by)) {
                by = next;
            }
            return by as f64 * STEP;
        }
        if sound {
            // The sound is in time or tells nothing; do not guess from pictures.
            return 0.0;
        }
    }
    0.0
}

/// Both small pictures at one size: the first's.
fn at_size(gray: &[u8], from: (usize, usize), to: (usize, usize)) -> Vec<u8> {
    if from == to {
        return gray.to_vec();
    }
    image::GrayImage::from_raw(from.0 as u32, from.1 as u32, gray.to_vec()).map(|g| image::imageops::resize(&g, to.0 as u32, to.1 as u32, image::imageops::FilterType::Triangle).into_raw()).unwrap_or_default()
}

/// The pairs of pictures to hold against each other: index and time in each.
fn pairs(a: &Taken, x: &Seen, b: &Taken, y: &Seen, shift: f64) -> Vec<(usize, usize)> {
    let n = x.film.at.len();
    (0..n).step_by(n.div_ceil(600)).filter_map(|i| {
        let t = x.film.at[i] - a.source.from + shift + b.source.from;
        (t >= b.source.from - 0.001 && t < y.film.end).then(|| (i, y.film.on_show(t + 0.001)))
    }).collect()
}

/// The moments that differ most, apart from each other, and where (as shares).
fn moments(a: &Taken, x: &Seen, b: &Taken, y: &Seen, shift: f64) -> Vec<(f64, Option<[f32; 4]>)> {
    let (w, h) = (x.film.w, x.film.h);
    let mut all: Vec<(f32, f64, [usize; 4])> = pairs(a, x, b, y, shift).into_iter().map(|(i, j)| {
        let c = change(&x.film.gray[i], &at_size(&y.film.gray[j], (y.film.w, y.film.h), (w, h)), w, 24);
        (c.share, x.film.at[i], c.bounds)
    }).filter(|c| c.0 > 0.0005).collect();
    all.sort_by(|p, q| q.0.total_cmp(&p.0));
    let apart = (a.source.to - a.source.from) / 12.0;
    let mut out: Vec<(f64, Option<[f32; 4]>)> = Vec::new();
    // Every moment keeps its box; the two worst come first, apart in time.
    let mut rest = Vec::new();
    for (_, at, c) in all {
        // A box around everything points at nothing.
        let boxed = (c[2] * c[3] * 10 < w * h * 8).then(|| [c[0] as f32 / w as f32, c[1] as f32 / h as f32, c[2] as f32 / w as f32, c[3] as f32 / h as f32]);
        if out.len() < 2 && out.iter().all(|o| (o.0 - at).abs() > apart) { out.push((at, boxed)) } else { rest.push((at, boxed)) }
    }
    out.extend(rest);
    out
}

fn pictures(a: &Taken, x: &Seen, b: &Taken, y: &Seen, shift: f64, items: &mut Vec<Item>) -> f64 {
    let (w, h) = (x.film.w, x.film.h);
    let (sa, sb) = (&a.source.area, &b.source.area);
    let shape = |s: &[u32; 4]| s[2] as f64 / s[3] as f64;
    if (shape(sa) / shape(sb)).ln().abs() > 0.02 {
        items.push(((shape(sa) / shape(sb)).ln().abs() * 6.0, format!("Shape: reference {}x{}, result {}x{}; its pictures are stretched to compare them.", sa[2], sa[3], sb[2], sb[3])));
    } else if sa[2..] != sb[2..] {
        items.push((0.3, format!("Size: reference {}x{}, result {}x{}.", sa[2], sa[3], sb[2], sb[3])));
    }
    if let (Some(p), Some(q)) = (&a.source.sight, &b.source.sight) {
        if (p.fps / q.fps).ln().abs() > 0.02 {
            items.push(((p.fps / q.fps).ln().abs() * 1.5, format!("Pictures a second: reference {}, result {}.", trim(p.fps), trim(q.fps))));
        }
    }
    let pairs = pairs(a, x, b, y, shift);
    let mut rows: Vec<(f64, f32, f32, [usize; 4])> = Vec::new();
    let (mut light, mut tint) = (0.0f64, [0.0f64; 3]);
    for (i, j) in &pairs {
        let p = &x.film.gray[*i];
        let q = at_size(&y.film.gray[*j], (y.film.w, y.film.h), (w, h));
        let mean = p.iter().zip(&q).map(|(p, q)| p.abs_diff(*q) as f32).sum::<f32>() / p.len() as f32 / 255.0;
        light += q.iter().zip(p).map(|(q, p)| *q as f64 - *p as f64).sum::<f64>() / p.len() as f64;
        (0..3).for_each(|c| tint[c] += y.film.tint[*j][c] as f64 - x.film.tint[*i][c] as f64);
        let c = change(p, &q, w, 24);
        rows.push((x.film.at[*i], mean, c.share, c.bounds));
    }
    let n = rows.len().max(1) as f64;
    let mean = rows.iter().map(|r| r.1 as f64).sum::<f64>() / n;
    light /= n * 2.55;
    if light.abs() >= 1.5 {
        items.push((light.abs() / 10.0, format!("Light: the result is {:.0}% of full {} on average.", light.abs(), if light > 0.0 { "brighter" } else { "darker" })));
    }
    let tint = tint.map(|t| t / n / 2.55 - light);
    if let Some((c, most)) = tint.iter().enumerate().max_by(|p, q| p.1.abs().total_cmp(&q.1.abs())).filter(|t| t.1.abs() >= 1.5) {
        items.push((most.abs() / 10.0, format!("Color: the result has {} {}.", if *most > 0.0 { "more" } else { "less" }, ["red", "green", "blue"][c])));
    }
    // Stretches that differ; a compressor's noise stays below.
    let differs = |r: &(f64, f32, f32, [usize; 4])| r.2 > 0.0015;
    let mut runs: Vec<(usize, usize)> = Vec::new();
    for i in (0..rows.len()).filter(|i| differs(&rows[*i])) {
        match runs.last_mut() {
            Some(r) if rows[i].0 - rows[r.1].0 < 0.35 => r.1 = i,
            _ => runs.push((i, i)),
        }
    }
    let weigh = |r: &(usize, usize)| rows[r.0..=r.1].iter().map(|r| (r.1 as f64 * 12.0).max((r.2 as f64).sqrt() * 4.0)).sum::<f64>() / n;
    runs.sort_by(|p, q| weigh(q).total_cmp(&weigh(p)));
    let unlike = rows.iter().filter(|r| r.2 > 0.5).count() as f64 / n;
    for r in runs.iter().take(4) {
        let worst = rows[r.0..=r.1].iter().max_by(|p, q| p.2.total_cmp(&q.2)).unwrap_or(&rows[r.0]);
        let until = rows.get(r.1 + 1).map_or(x.film.end, |n| n.0);
        items.push((weigh(r).max(0.2), format!("Picture, {:.2}–{until:.2} s: differs, most at {:.2} s ({} of it: {}){}", rows[r.0].0, worst.0, portion(worst.2), x.place(*sa, worst.3), if unlike > 0.8 { ". They show different things all the way, so go by the measures below." } else { "." })));
    }
    if !x.film.sparse && !y.film.sparse {
        let list = |t: &[f64]| if t.is_empty() { "none".to_string() } else { times(t, 8) };
        let (ca, cb) = (x.cut_times(), y.cut_times().iter().map(|t| t - b.source.from - shift + a.source.from).collect::<Vec<_>>());
        let lone = |p: &[f64], q: &[f64]| p.iter().filter(|t| !q.iter().any(|o| (*t - o).abs() < 0.12)).copied().collect::<Vec<_>>();
        let (missing, extra) = (lone(&ca, &cb), lone(&cb, &ca));
        if !missing.is_empty() || !extra.is_empty() {
            items.push(((missing.len() + extra.len()) as f64 / (ca.len() + cb.len()).max(1) as f64 * 2.5, format!("Cuts: {} in the reference, {} in the result; missing at {}, extra at {}.", ca.len(), cb.len(), list(&missing), list(&extra))));
        }
        let seconds = |s: &Seen| crate::length(&s.still);
        let (p, q) = (seconds(x) / (x.film.end - x.film.at[0]), seconds(y) / (y.film.end - y.film.at[0]));
        if (p - q).abs() > 0.05 {
            items.push(((p - q).abs() * 5.0, format!("Stillness: nothing moves for {:.0}% of the reference ({}) and {:.0}% of the result ({}).", p * 100.0, or_none(&x.still), q * 100.0, or_none(&y.still))));
        }
        // Over the same steps in time, so that the rate of pictures does not count.
        let (p, q) = (movement(x), movement(y));
        if p.max(q) > 0.002 && (p.max(1e-4) / q.max(1e-4)).ln().abs() > 0.25 {
            items.push(((p.max(1e-4) / q.max(1e-4)).ln().abs().min(3.0) as f64 * 0.9, format!("Movement: in a tenth of a second {} of the reference changes and {} of the result: too {}.", portion(p), portion(q), if q > p { "much or too fast" } else { "little or too slow" })));
        }
        if let (Some(p), Some(q)) = (&x.repeat, &y.repeat) {
            if (p.every / q.every).ln().abs() > 0.06 || p.at.len() != q.at.len() {
                items.push(((p.every / q.every).ln().abs() * 4.0 + 0.3, format!("Repeating movement: reference {} times, every {:.2} s; result {} times, every {:.2} s.", p.at.len(), p.every, q.at.len(), q.every)));
            }
        }
        let (p, q) = (x.turns(), y.turns());
        if p.len().abs_diff(q.len()) > 1 && !x.things.iter().all(Option::is_none) && !y.things.iter().all(Option::is_none) {
            let list = |t: &[(f64, &str, f32, f32)], from: f64| if t.is_empty() { "never".to_string() } else { format!("{} s", times(&t.iter().map(|t| t.0 + from).collect::<Vec<_>>(), 8)) };
            items.push((((p.len() + 1) as f64 / (q.len() + 1) as f64).ln().abs(), format!("Path: the largest moving thing turns round {} times in the reference ({}) and {} in the result ({}).", p.len(), list(&p, 0.0), q.len(), list(&q, a.source.from - shift - b.source.from))));
        }
        if let (Some(p), Some(q)) = (&x.fresh, &y.fresh) {
            if (p.rate / q.rate).ln().abs() > 0.15 {
                items.push(((p.rate / q.rate).ln().abs() * 2.0, format!("Smoothness: while it moves, {:.1} new pictures a second in the reference, {:.1} in the result (longest wait {:.0} ms against {:.0} ms).", p.rate, q.rate, p.longest * 1000.0, q.longest * 1000.0)));
            }
        }
    }
    let dark = |s: &Seen| s.blank.iter().fold(0.0, |n, b| n + b.1 - b.0);
    if (dark(x) - dark(y)).abs() > 0.08 {
        items.push(((dark(x) - dark(y)).abs() / (x.film.end - x.film.at[0]).max(0.1) * 8.0 + 0.5, format!("Blank picture: {:.2} s in the reference, {:.2} s in the result.", dark(x), dark(y))));
    }
    (1.0 - mean * 4.0).clamp(0.0, 1.0)
}

fn or_none(s: &[(f64, f64)]) -> String {
    if s.is_empty() { "never".into() } else { spans(s) }
}

/// Share of the picture that changes in a tenth of a second, on average.
fn movement(s: &Seen) -> f32 {
    let film = &s.film;
    let n = (((film.end - film.at[0]) / 0.1) as usize).clamp(1, 600);
    let step = (film.end - film.at[0]) / n as f64;
    (0..n).map(|k| {
        let t = film.at[0] + k as f64 * step;
        change(&film.gray[film.on_show(t)], &film.gray[film.on_show(t + 0.1)], film.w, 12).share
    }).sum::<f32>() / n as f32
}

fn sounds(x: &Heard, y: &Heard, shift: f64, from: f64, items: &mut Vec<Item>) -> f64 {
    let louder = match (x.lufs, y.lufs) {
        (Some(p), Some(q)) => {
            if (p - q).abs() >= 0.5 {
                items.push(((p - q).abs() as f64 / 3.0, format!("Loudness: reference {p:.1} LUFS, result {q:.1} ({:.1} dB too {}).", (p - q).abs(), if q > p { "loud" } else { "quiet" })));
            }
            q - p
        }
        _ => 0.0,
    };
    // Balance: time by pitch, the overall loudness taken out.
    const PITCHES: [f32; 7] = [0.0, 120.0, 400.0, 1_000.0, 2_500.0, 6_000.0, 1e9];
    let begin = (-shift).max(0.0);
    let end = x.seconds.min(y.seconds - shift);
    let slices = (((end - begin) / 0.25) as usize).clamp(1, 24);
    let at = |i: usize| begin + (end - begin) * i as f64 / slices as f64;
    let (mut gaps, mut total) = (Vec::new(), 0.0f64);
    let audible = x.top.max(y.top - louder) - 50.0;
    for band in 0..PITCHES.len() - 1 {
        let mut run: Option<(usize, f32, f32, usize)> = None;
        for i in 0..=slices {
            let gap = (i < slices).then(|| {
                let p = x.between(at(i), at(i + 1), PITCHES[band], PITCHES[band + 1]).max(audible);
                let q = (y.between(at(i) + shift, at(i + 1) + shift, PITCHES[band], PITCHES[band + 1]) - louder).max(audible);
                total += ((p - q).abs() as f64 / 30.0).min(1.0);
                (p, q)
            });
            run = match (run, gap) {
                (Some((b, p, q, n)), Some((np, nq))) if (np - nq).abs() >= 3.0 && (np > nq) == (p > q) => Some((b, p + np, q + nq, n + 1)),
                (old, gap) => {
                    if let Some((b, p, q, n)) = old {
                        gaps.push((b, i, band, p / n as f32, q / n as f32));
                    }
                    gap.filter(|(p, q)| (p - q).abs() >= 3.0).map(|(p, q)| (i, p, q, 1))
                }
            };
        }
    }
    let weigh = |g: &(usize, usize, usize, f32, f32)| (g.3 - g.4).abs().min(30.0) as f64 / 6.0 * ((g.1 - g.0) as f64 / slices as f64).sqrt();
    gaps.sort_by(|p, q| weigh(q).total_cmp(&weigh(p)));
    // Neighbouring pitches off the same way at the same time are one thing.
    let mut whole: Vec<(usize, usize, usize, f32, f32, usize)> = Vec::new();
    for g in gaps {
        let same = |w: &&mut (usize, usize, usize, f32, f32, usize)| {
            let shared = w.1.min(g.1).saturating_sub(w.0.max(g.0));
            shared * 2 >= (w.1 - w.0).max(g.1 - g.0) && (w.4 > w.3) == (g.4 > g.3) && (g.2 + 1 == w.2 || g.2 == w.5 + 1)
        };
        match whole.iter_mut().find(same) {
            Some(w) => (w.2, w.5) = (w.2.min(g.2), w.5.max(g.2)),
            None => whole.push((g.0, g.1, g.2, g.3, g.4, g.2)),
        }
    }
    for g in whole.iter().take(4) {
        let pitch = |hz: f32| if hz >= 1_000.0 { format!("{} kHz", trim(hz as f64 / 1_000.0)) } else { format!("{hz:.0} Hz") };
        let range = match (g.2, g.5) {
            (0, 5) => "all pitches".to_string(),
            (0, b) => format!("below {}", pitch(PITCHES[b + 1])),
            (a, 5) => format!("above {}", pitch(PITCHES[a])),
            (a, b) => format!("{} to {}", pitch(PITCHES[a]), pitch(PITCHES[b + 1])),
        };
        items.push((weigh(&(g.0, g.1, g.2, g.3, g.4)), format!("Sound, {:.2}–{:.2} s, {range}: up to {:.0} dB too {}, beyond the overall loudness.", at(g.0) + from, at(g.1) + from, (g.3 - g.4).abs(), if g.4 > g.3 { "loud" } else { "quiet" })));
    }
    // Starts, each matched with the nearest free one.
    let theirs: Vec<f64> = y.hits.iter().map(|h| h.at - shift).filter(|t| *t >= begin - 0.02 && *t < end).collect();
    let mine: Vec<f64> = x.hits.iter().map(|h| h.at).filter(|t| *t >= begin - 0.02 && *t < end).collect();
    let mut free = vec![true; theirs.len()];
    let (mut missing, mut late) = (Vec::new(), Vec::new());
    for t in &mine {
        match (0..theirs.len()).filter(|j| free[*j] && (theirs[*j] - t).abs() < 0.08).min_by(|p, q| (theirs[*p] - t).abs().total_cmp(&(theirs[*q] - t).abs())) {
            Some(j) => {
                free[j] = false;
                late.push(theirs[j] - t);
            }
            None => missing.push(t + from),
        }
    }
    let extra: Vec<f64> = theirs.iter().zip(&free).filter(|f| *f.1).map(|t| t.0 + from).collect();
    let list = |t: &[f64]| if t.is_empty() { "none".to_string() } else { format!("{} s", times(t, 10)) };
    if !missing.is_empty() || !extra.is_empty() {
        items.push(((missing.len() + extra.len()) as f64 / mine.len().max(1) as f64 * 4.0, format!("Sounds that start: {} in the reference, {} in the result; missing at {}, extra at {}.", mine.len(), theirs.len(), list(&missing), list(&extra))));
    }
    if let Some(worst) = late.iter().copied().max_by(|p, q| p.abs().total_cmp(&q.abs())).filter(|w| w.abs() >= 0.02) {
        let usual = late.iter().map(|l| l.abs()).sum::<f64>() / late.len() as f64;
        items.push((usual / 0.03 + 0.1, format!("Rhythm: the starts are off by {:.0} ms on average, at most {:.0} ms {}.", usual * 1000.0, worst.abs() * 1000.0, if worst > 0.0 { "late" } else { "early" })));
    }
    match (x.tempo, y.tempo) {
        (Some(p), Some(q)) if (p.0 / q.0).ln().abs() > 0.015 => items.push(((p.0 / q.0).ln().abs() as f64 * 15.0, format!("Beat: reference {:.0} a minute, result {:.0}.", p.0, q.0))),
        (Some(p), None) if p.1 > 0.6 => items.push((1.5, format!("Beat: the reference has a steady one, {:.0} a minute; the result has none.", p.0))),
        _ => {}
    }
    let quiet = |h: &Heard| crate::length(&h.silent);
    if (quiet(x) - quiet(y)).abs() > 0.2 {
        items.push(((quiet(x) - quiet(y)).abs() / x.seconds.max(0.1) * 5.0, format!("Silence: {:.2} s in the reference, {:.2} s in the result.", quiet(x), quiet(y))));
    }
    if y.clipped.len() > x.clipped.len() * 2 + 1 {
        items.push((1.5, format!("Clipping: the result has {} flat tops at full level, the reference {}. Lower its level.", y.clipped.len(), x.clipped.len())));
    }
    (1.0 - total / (slices * (PITCHES.len() - 1)) as f64).clamp(0.0, 1.0)
}

/// The same measures of both, side by side.
fn measures(a: &Taken, b: &Taken) -> String {
    let mut rows: Vec<(&str, String, String)> = Vec::new();
    if let (Some(x), Some(y)) = (&a.seen, &b.seen) {
        let mut row = |name, f: &dyn Fn(&Seen) -> String| rows.push((name, f(x), f(y)));
        row("scenes", &|s| (s.cuts.len() + 1).to_string());
        if !x.film.sparse && !y.film.sparse {
            row("changes in 0.1 s", &|s| portion(movement(s)));
            row("nothing moves", &|s| format!("{:.2} s", crate::length(&s.still)));
            row("repeats every", &|s| s.repeat.as_ref().map_or("-".into(), |r| format!("{:.2} s", r.every)));
        }
        row("blank", &|s| format!("{:.2} s", s.blank.iter().fold(0.0, |n, b| n + b.1 - b.0)));
    }
    if let (Some(x), Some(y)) = (&a.heard, &b.heard) {
        let mut row = |name, f: &dyn Fn(&Heard) -> String| rows.push((name, f(x), f(y)));
        row("loudness", &|h| h.lufs.map_or("silent".into(), |l| format!("{l:.1} LUFS")));
        row("highest peak", &|h| if h.peak > -0.05 { "0.0 dB".into() } else { format!("{:.1} dB", h.peak) });
        row("low to 250 Hz", &|h| format!("{:.0} dB", h.between(0.0, h.seconds, 0.0, 250.0)));
        row("middle to 2 kHz", &|h| format!("{:.0} dB", h.between(0.0, h.seconds, 250.0, 2_000.0)));
        row("high", &|h| format!("{:.0} dB", h.between(0.0, h.seconds, 2_000.0, 1e9)));
        row("starts a second", &|h| format!("{:.1}", h.hits.len() as f64 / h.seconds));
        row("beat a minute", &|h| h.tempo.map_or("-".into(), |t| format!("{:.0}", t.0)));
        row("silence", &|h| format!("{:.2} s", crate::length(&h.silent)));
    }
    rows.iter().fold(format!("\n\n{:<18}{:>12}{:>12}", "Measured", "reference", "result"), |o, (n, p, q)| o + &format!("\n{n:<18}{p:>12}{q:>12}"))
}
