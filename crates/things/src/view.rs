//! What a camera really shows: what is hidden and by what, cut off, too
//! small to make out, or outside the picture.

use crate::draw::{draw, Paint, Reach, NONE};
use crate::load::{Camera, Clock, Scene};
use crate::{list, name_of, percent};

/// The counting picture is this many pixels on its longer side.
const LONG: usize = 960;

pub(crate) fn read(scene: &Scene, camera: &Camera, clock: &Clock) -> Vec<String> {
    let aspect = camera.aspect.unwrap_or(16.0 / 9.0);
    let (w, h) = if aspect >= 1.0 { (LONG, (LONG as f64 / aspect) as usize) } else { ((LONG as f64 * aspect) as usize, LONG) };
    let mut spots: Vec<Reach> = Vec::new();
    let f = draw(scene, camera, w, h, &Paint::Real, Some(&mut spots), None, clock);
    let n = scene.parts.len();
    let mut seen = vec![0u32; n];
    let mut backs = vec![0u32; n];
    let (mut x, mut y) = ((w, 0), (h, 0));
    for (i, id) in f.part.iter().enumerate().filter(|(_, id)| **id != NONE) {
        seen[*id as usize] += 1;
        backs[*id as usize] += f.back[i] as u32;
        (x.0, x.1) = (x.0.min(i % w), x.1.max(i % w));
        (y.0, y.1) = (y.0.min(i / w), y.1.max(i / w));
    }
    let all: u32 = seen.iter().sum();
    let mut out = Vec::new();
    if all == 0 {
        out.push("Nothing of the scene is in this picture: the camera looks elsewhere, or stands inside or behind it.".into());
        return out;
    }
    let pixels = (w * h) as f64;
    let side = |v: usize, of: usize| percent(v as f64 / of as f64);
    out.push(format!(
        "The scene fills {} of the frame; free space left {}, right {}, above {}, below {}.",
        percent(all as f64 / pixels), side(x.0, w), side(w - 1 - x.1, w), side(y.0, h), side(h - 1 - y.1, h)
    ));
    let name = |i: usize| name_of(scene, i);

    let (mut outside, mut hidden, mut cut, mut tiny) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for i in 0..n {
        let r = &spots[i];
        if r.pixels == 0 {
            if r.x.0 > r.x.1 || r.x.1 < 0.0 || r.x.0 > w as f64 || r.y.1 < 0.0 || r.y.0 > h as f64 {
                outside.push(i);
            } else {
                tiny.push((i, 0.0, 0.0));
            }
            continue;
        }
        if (seen[i] as f64) < r.pixels as f64 * 0.25 {
            hidden.push(i);
        }
        let edges: Vec<(&str, f64)> = [("left", -r.x.0), ("right", r.x.1 - w as f64), ("top", -r.y.0), ("bottom", r.y.1 - h as f64)]
            .into_iter().filter(|(_, d)| *d > 1.0).collect();
        if !edges.is_empty() || r.behind {
            let whole = (r.x.1 - r.x.0).max(1.0) * (r.y.1 - r.y.0).max(1.0);
            let within = (r.x.1.min(w as f64) - r.x.0.max(0.0)) * (r.y.1.min(h as f64) - r.y.0.max(0.0));
            let mut by: Vec<&str> = edges.iter().map(|e| e.0).collect();
            if r.behind {
                by.push("camera itself");
            }
            cut.push((i, if r.behind { 0.0 } else { within / whole }, by.join(" and ")));
        }
        let (wide, high) = (r.x.1.min(w as f64) - r.x.0.max(0.0), r.y.1.min(h as f64) - r.y.0.max(0.0));
        if wide.max(high) < LONG as f64 * 0.0125 {
            tiny.push((i, wide, high));
        }
    }
    if !outside.is_empty() {
        out.push(format!("Outside the picture: {}.", list(outside.iter().map(|i| name(*i)), 6)));
    }
    if !hidden.is_empty() {
        // Who stands in front: the hidden parts drawn alone say where to look.
        hidden.sort_by_key(|i| (seen[*i] > 0, std::cmp::Reverse(spots[*i].pixels)));
        let told = hidden.iter().take(6).map(|i| {
            let mut only = vec![false; n];
            only[*i] = true;
            let alone = draw(scene, camera, w, h, &Paint::Real, None, Some(&only), clock);
            let mut by = std::collections::BTreeMap::new();
            alone.part.iter().zip(&f.part).filter(|(a, b)| **a != NONE && **b != NONE && **b != *i as u32).for_each(|(_, b)| *by.entry(*b).or_insert(0u32) += 1);
            let who = by.into_iter().max_by_key(|b| b.1).map_or(String::new(), |b| format!(" behind {}", name(b.0 as usize)));
            let share = seen[*i] as f64 / spots[*i].pixels as f64;
            if seen[*i] == 0 { format!("{} (not at all visible{who})", name(*i)) } else { format!("{} ({} visible{who})", name(*i), percent(share)) }
        }).collect::<Vec<_>>();
        let more = hidden.len() - told.len();
        out.push(format!("Hidden: {}{}.", told.join("; "), if more > 0 { format!("; {more} more") } else { String::new() }));
    }
    if !cut.is_empty() {
        cut.sort_by(|a, b| a.1.total_cmp(&b.1));
        out.push(format!("Cut off: {}.", list(cut.iter().map(|(i, share, by)| if *share > 0.0 { format!("{} by the {by} ({} of it in the picture)", name(*i), percent(*share)) } else { format!("{} by the {by}", name(*i)) }), 6)));
    }
    if !tiny.is_empty() {
        tiny.sort_by(|a, b| (a.1 * a.2).total_cmp(&(b.1 * b.2)));
        let full = 1920.0 / LONG as f64;
        out.push(format!("Too small to make out (pixels at 1920 on the long side): {}.", list(tiny.iter().map(|(i, w, h)| format!("{} {:.0}×{:.0}", name(*i), w * full, h * full)), 6)));
    }
    let back: u32 = backs.iter().sum();
    if back as f64 > all as f64 * 0.002 {
        let mut which: Vec<usize> = (0..n).filter(|i| backs[*i] > 0).collect();
        which.sort_by_key(|i| std::cmp::Reverse(backs[*i]));
        out.push(format!("{} of what it shows is the back of faces, which most engines leave out (a hole to see through): {}.", percent(back as f64 / all as f64), list(which.iter().map(|i| name(*i)), 4)));
    }
    let mut large: Vec<usize> = (0..n).filter(|i| seen[*i] > 0).collect();
    large.sort_by_key(|i| std::cmp::Reverse(seen[*i]));
    if n > 1 {
        out.push(format!("Most of the frame goes to: {}.", list(large.iter().map(|i| format!("{} {}", name(*i), percent(seen[*i] as f64 / pixels))), 5)));
    }
    out
}
