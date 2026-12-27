//! A 3D file, seen exactly.
//!
//! A render shows a model one side of a thing and hides its faults.
//! [`measure`] says what is in the file with numbers it computed (size,
//! holes, faces turned the wrong way, parts that hang free or go through
//! each other, what a camera sees) and draws it from every side;
//! [`compare`] says how far two shapes are apart. They state facts and
//! never pass judgement.

mod contacts;
mod draw;
mod geo;
mod load;
mod shape;
mod surface;
mod view;

use geo::{len, normal, P};
use load::{Camera, Clock, Scene};
use std::path::{Path, PathBuf};

/// At most this many of one kind of finding are spelled out; the rest is counted.
pub const TOP: usize = 5;

/// Where to look from, for a file without a camera or for another view.
#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    pub from: [f64; 3],
    /// Without it: the middle of what is drawn.
    pub to: Option<[f64; 3]>,
    /// Top to bottom, in degrees.
    pub angle: f64,
    /// Width by height.
    pub aspect: f64,
}

/// Whether a file that a 3D file names may be opened. Asked with the path
/// as it is written there and with the place it leads to.
pub type MayOpen = std::sync::Arc<dyn Fn(&Path) -> bool + Send + Sync>;

#[derive(Clone)]
pub struct Options {
    pub camera: Option<Look>,
    /// Which axis is up, when the file does not say: 'y' or 'z'.
    pub up: Option<char>,
    /// Only the parts whose name holds this.
    pub part: Option<String>,
    /// How long one call may work.
    pub seconds: f64,
    /// Files it names may lie in this folder too, not only in its own.
    pub within: Option<PathBuf>,
    /// Without it, every file in those folders.
    pub may_open: Option<MayOpen>,
}

impl Default for Options {
    fn default() -> Self {
        Options { camera: None, up: None, part: None, seconds: 30.0, within: None, may_open: None }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Report {
    pub text: String,
    /// A PNG to look at: the thing from several sides, or both things with
    /// what differs in red.
    pub picture: Option<Vec<u8>>,
    /// One view of the thing alone, the way one looks at a finished piece.
    pub view: Option<Vec<u8>>,
    /// Nothing differs.
    pub same: bool,
    /// 0 to 1.
    pub likeness: f64,
}

/// Whether a path names a file this reads, by its ending.
pub fn reads(path: &Path) -> bool {
    path.extension().is_some_and(|e| ["glb", "gltf", "obj", "stl", "ply"].iter().any(|k| e.eq_ignore_ascii_case(k)))
}

#[derive(Clone, Copy)]
pub(crate) struct Units(pub bool);

impl Units {
    pub fn length(&self, v: f64) -> String {
        let few = |v: f64| {
            let digits = if v == 0.0 { 0 } else { (2 - v.abs().log10().floor() as i32).clamp(0, 9) as usize };
            let text = format!("{v:.digits$}");
            if text.contains('.') { text.trim_end_matches('0').trim_end_matches('.').to_string() } else { text }
        };
        match v.abs() {
            _ if !self.0 => few(v),
            0.0 => "0 m".into(),
            a if a >= 1.0 => format!("{} m", few(v)),
            a if a >= 0.01 => format!("{} cm", few(v * 100.0)),
            _ => format!("{} mm", few(v * 1000.0)),
        }
    }
    pub fn point(&self, p: P) -> String {
        let far = p.iter().fold(0.0f64, |m, v| m.max(v.abs()));
        let digits = if far >= 1000.0 { 0 } else if far >= 10.0 { 2 } else { 3 };
        format!("({})", p.map(|v| format!("{:.digits$}", if v.abs() < 0.0005 { 0.0 } else { v })).join(", "))
    }
}

pub(crate) fn percent(share: f64) -> String {
    let v = share * 100.0;
    if v > 0.0 && v < 1.0 { format!("{v:.2}%") } else if v < 10.0 || (v > 99.0 && v < 100.0) { format!("{v:.1}%") } else { format!("{v:.0}%") }
}

pub(crate) fn times(v: f64) -> String {
    if v >= 10.0 { format!("{v:.0} times") } else if v >= 0.1 { format!("{v:.2} times") } else { format!("{v:.5} times") }
}

/// The first few, and how many more there are.
pub(crate) fn list(all: impl Iterator<Item = String>, top: usize) -> String {
    let all: Vec<String> = all.collect();
    let more = all.len().saturating_sub(top);
    let told = all[..all.len() - more].join(", ");
    if more > 0 { format!("{told} and {more} more") } else { told }
}

pub(crate) fn name_of(scene: &Scene, i: usize) -> String {
    let name = &scene.parts[i].name;
    let n = name.chars().count();
    match n {
        0 => format!("part {}", i + 1),
        // Long names differ at their end.
        41.. => format!("\"…{}\"", name.chars().skip(n - 38).collect::<String>()),
        _ => format!("\"{name}\""),
    }
}

/// The materials some face really uses.
pub(crate) fn used(scene: &Scene) -> Vec<usize> {
    let mut all: Vec<usize> = scene.parts.iter().flat_map(|p| p.materials.iter().map(|m| *m as usize)).collect::<std::collections::HashSet<_>>().into_iter().collect();
    all.sort_unstable();
    all
}

fn plural(n: usize, one: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {one}s") }
}

fn open(path: &Path, options: &Options) -> Result<Scene, String> {
    let mut scene = load::load(path, options)?;
    match options.up {
        Some('y' | 'Y') => scene.up = 1,
        Some('z' | 'Z') => scene.up = 2,
        _ => {}
    }
    if let Some(wanted) = options.part.as_ref().map(|p| p.trim_matches(|c: char| c.is_whitespace() || c == '…' || c == '"').to_lowercase()).filter(|p| !p.is_empty()) {
        let names: Vec<String> = (0..scene.parts.len()).map(|i| name_of(&scene, i)).collect();
        let mut keep: Vec<bool> = names.iter().zip(&scene.parts).map(|(n, p)| p.name.to_lowercase().contains(&wanted) || *n == wanted).collect();
        // "part 1" is not "part 10".
        if keep.iter().all(|k| !k) {
            keep = names.iter().map(|n| n.to_lowercase().contains(&wanted)).collect();
        }
        if keep.iter().any(|k| *k) && keep.iter().any(|k| !k) {
            scene.notes.push(format!("Only {} of {} parts are looked at; what they do to the others is not seen here.", keep.iter().filter(|k| **k).count(), names.len()));
        }
        let mut keep = keep.into_iter();
        scene.parts.retain(|_| keep.next().unwrap_or(false));
        if scene.parts.is_empty() {
            return Err(format!("no part is named {wanted:?}. There are: {}.", list(names.into_iter(), 30)));
        }
    }
    Ok(scene)
}

/// What is in one 3D file.
pub fn measure(path: &Path, options: &Options) -> Result<Report, String> {
    let clock = Clock::new(options.seconds);
    let scene = open(path, options)?;
    let units = Units(scene.metres);
    let b = scene.bounds();
    let s = b.size();
    let mut text = Vec::new();
    let up = ["x", "y", "z"][scene.up];
    let sizes = [0, 1, 2].map(|k| format!("{} {}{}", ["x", "y", "z"][k], units.length(s[k]), if k == scene.up { " (up)" } else { "" })).join(" × ");
    text.push(format!(
        "{}: size {sizes}. From {} to {}{}.",
        scene.format, units.point(b.min), units.point(b.max),
        if scene.metres { ", in metres".to_string() } else { format!(". The file names no unit (STL and many OBJ files mean millimetres) and no up axis ({up} is taken; say up to change it)") }
    ));
    if scene.triangles() == 0 {
        text.push(format!("{} and no faces: a cloud of points. There is no surface to measure or draw.", plural(scene.parts.iter().map(|p| p.points.len()).sum(), "point")));
        return Ok(Report { text: text.join("\n"), same: true, likeness: 1.0, ..Report::default() });
    }
    let shapes: std::collections::HashSet<usize> = scene.parts.iter().map(|p| p.shape).collect();
    let copies = scene.parts.len() - shapes.len();
    let materials = used(&scene);
    text.push(format!(
        "{}{}, {}, {}, {}{}{}.",
        plural(scene.parts.len(), "part"),
        if copies > 0 { format!(" ({} different shapes, the rest copies)", shapes.len()) } else { String::new() },
        plural(scene.triangles(), "triangle"),
        plural(materials.len(), "material"),
        plural(scene.textures.len(), "picture"),
        if scene.textures.is_empty() { String::new() } else { format!(" ({})", list(scene.textures.iter().map(|t| format!("{} {}×{}", t.name, t.size.0, t.size.1)), 4)) },
        if scene.animations > 0 { format!(", {} (measured standing still)", plural(scene.animations, "animation")) } else { String::new() },
    ));
    if scene.parts.len() > 1 {
        let mut order: Vec<usize> = (0..scene.parts.len()).collect();
        let boxes: Vec<_> = scene.parts.iter().map(|p| p.bounds()).collect();
        order.sort_by(|x, y| boxes[*y].diagonal().total_cmp(&boxes[*x].diagonal()));
        text.push("Largest parts (size x × y × z, middle, triangles):".into());
        for i in order.iter().take(12) {
            text.push(format!("  {}: {}, at {}, {}", name_of(&scene, *i), boxes[*i].size().map(|v| units.length(v)).join(" × "), units.point(boxes[*i].center()), scene.parts[*i].tris.len()));
        }
        if order.len() > 12 {
            text.push(format!("  and {} smaller ones", order.len() - 12));
        }
    }

    let (only, around, framing) = framed(&scene);
    if let Some(look) = &options.camera {
        // A closer look at a thing already measured: only what this one shows.
        let camera = Camera { aspect: Some(look.aspect.clamp(0.1, 10.0)), ..Camera::look("given", look.from, look.to.unwrap_or(around.center()), scene.up, (look.angle.clamp(1.0, 170.0).to_radians() / 2.0).tan(), false) };
        text.push(format!("\nSeen from {}, looking at {}:", units.point(look.from), units.point(look.to.unwrap_or(around.center()))));
        text.extend(view::read(&scene, &camera, &clock));
        text.push(list(scene.notes.iter().cloned(), 6));
        let picture = draw::single(&scene, &camera, &around, scene.up, &Clock::new(DRAWING));
        return Ok(Report { text: text.join("\n").trim_end().to_string(), view: picture.clone(), picture, same: true, likeness: 1.0 });
    }

    // Drawn while it is measured.
    let (facts, drawn) = std::thread::scope(|scope| {
        let drawn = scope.spawn(|| draw::overview(&scene, Some(&only), &around, scene.up, scene.cameras.first(), &Clock::new(DRAWING)));
        (facts(&scene, &units, &clock), drawn.join().unwrap_or_default())
    });
    text.extend(facts);
    let scale = drawn.pixels_a_unit;
    text.push(format!(
        "\nThe picture: from two corners{}, then from four sides and above at one scale ({} {}). Bright pink is the back of a face.{framing}",
        if scene.cameras.is_empty() { "" } else { ", through its camera" },
        if scale >= 10.0 { format!("{scale:.0}") } else { format!("{scale:.3}") },
        if scene.metres { "pixels a metre" } else { "pixels a unit" },
    ));
    Ok(Report { text: text.join("\n"), picture: drawn.sheet, view: drawn.first, same: true, likeness: 1.0 })
}

/// How long one drawing may take.
const DRAWING: f64 = 8.0;

/// Runs `job` for 0 to `n`, a few at once, and gives the answers in order.
pub(crate) fn together<T: Send>(n: usize, job: impl Fn(usize) -> T + Sync) -> Vec<T> {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let mut all: Vec<(usize, T)> = std::thread::scope(|scope| {
        let work: Vec<_> = (0..std::thread::available_parallelism().map_or(1, |n| n.get()).clamp(1, 4).min(n)).map(|_| scope.spawn(|| {
            let mut mine = Vec::new();
            loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if i >= n {
                    return mine;
                }
                mine.push((i, job(i)));
            }
        })).collect();
        work.into_iter().flat_map(|w| w.join().unwrap_or_else(|e| std::panic::resume_unwind(e))).collect()
    });
    all.sort_by_key(|a| a.0);
    all.into_iter().map(|a| a.1).collect()
}

/// The surfaces, how the parts stand to each other, and what the file's own
/// cameras see.
fn facts(scene: &Scene, units: &Units, clock: &Clock) -> Vec<String> {
    let mut text = Vec::new();
    let surfaces: Vec<_> = together(scene.parts.len(), |i| (!clock.over()).then(|| surface::read(&scene.parts[i]))).into_iter().map_while(|s| s).collect();
    text.push(String::new());
    text.extend(walls(scene, &surfaces, units));
    if surfaces.len() == scene.parts.len() {
        text.extend(standing(scene, &contacts::read(scene, &surfaces, clock), units));
    } else {
        text.push("Time ran out before the parts were held against each other; measure one part at a time.".into());
    }
    text.extend(density(scene, units));
    for camera in scene.cameras.iter().take(3) {
        text.push(format!("\nThrough the camera{} at {}:", if camera.name.is_empty() { String::new() } else { format!(" \"{}\"", camera.name) }, units.point(camera.at)));
        text.extend(view::read(scene, camera, clock));
    }
    if scene.cameras.len() > 3 {
        text.push(format!("{} more cameras are not looked through.", scene.cameras.len() - 3));
    }
    if !scene.notes.is_empty() {
        text.push(String::new());
        text.push(list(scene.notes.iter().cloned(), 6));
    }
    text
}

/// What the views are fitted to: a floor or sky far larger than everything
/// on or in it would leave the rest a speck. Which parts to draw, the box to
/// fit, and what was done, in words.
fn framed(scene: &Scene) -> (Vec<bool>, geo::Bounds, String) {
    let boxes: Vec<geo::Bounds> = scene.parts.iter().map(|p| p.bounds()).collect();
    let mut order: Vec<usize> = (0..boxes.len()).collect();
    order.sort_by(|a, b| boxes[*b].diagonal().total_cmp(&boxes[*a].diagonal()));
    // The box of each part and all smaller ones.
    let mut rest = vec![geo::Bounds::EMPTY; order.len() + 1];
    for (k, i) in order.iter().enumerate().rev() {
        rest[k] = rest[k + 1];
        rest[k].join(&boxes[*i]);
    }
    let (mut only, mut cut, mut left, mut from) = (vec![true; boxes.len()], Vec::new(), Vec::new(), 0);
    while from + 1 < order.len() {
        let (i, inner) = (order[from], &rest[from + 1]);
        let (size, long) = (boxes[i].size(), boxes[i].diagonal());
        let holds = (0..3).all(|k| boxes[i].min[k] <= inner.min[k] && boxes[i].max[k] >= inner.max[k]);
        if long < inner.diagonal() * 2.5 || inner.diagonal() <= 0.0 {
            break;
        }
        if size.iter().fold(f64::INFINITY, |m, v| m.min(*v)) < long * 0.02 {
            cut.push(i);
        } else if holds {
            only[i] = false;
            left.push(i);
        } else {
            break;
        }
        from += 1;
    }
    let mut said = String::new();
    for (which, what) in [(&cut, "far larger than the rest, so it reaches past the picture"), (&left, "all around the rest, so it is left out of the picture")] {
        if !which.is_empty() {
            said += &format!(" {}: {what}.", list(which.iter().map(|i| name_of(scene, *i)), TOP));
        }
    }
    (only, rest[from], said)
}

/// How the shape in `result` differs from the one in `reference`.
pub fn compare(reference: &Path, result: &Path, options: &Options) -> Result<Report, String> {
    let clock = Clock::new(options.seconds);
    let (a, b) = (open(reference, options)?, open(result, options)?);
    if a.triangles() == 0 || b.triangles() == 0 {
        return Err("one of them holds only points and no surface to compare".into());
    }
    let solid = |s: &Scene| s.parts.iter().all(|p| surface::read(p).pieces.iter().all(|p| p.closed && p.flipped == 0));
    let both = solid(&a) && solid(&b);
    let mut report = shape::compare(&a, &b, both, &clock);
    for (whose, scene) in [("reference", &a), ("result", &b)].iter().filter(|s| !s.1.notes.is_empty()) {
        report.text += &format!("\nThe {whose}: {}", list(scene.notes.iter().cloned(), 6));
    }
    Ok(report)
}

/// Holes, turned faces and other faults of the surfaces themselves.
fn walls(scene: &Scene, surfaces: &[surface::Surface], units: &Units) -> Vec<String> {
    let mut out = Vec::new();
    let name = |i: usize| name_of(scene, i);
    let (mut holes, mut turned, mut sheets) = (Vec::new(), Vec::new(), Vec::new());
    let (mut crowded, mut flat, mut twice) = (Vec::new(), 0, Vec::new());
    for (i, s) in surfaces.iter().enumerate() {
        let open: Vec<&surface::Hole> = s.pieces.iter().filter(|p| !p.sheet).flat_map(|p| &p.holes).collect();
        if let Some(large) = open.iter().max_by(|a, b| a.around.total_cmp(&b.around)) {
            holes.push((large.around, format!("{} {} (largest {} around, at {})", name(i), plural(open.len(), "hole"), units.length(large.around), units.point(large.at))));
        }
        if s.pieces.iter().any(|p| p.sheet) {
            sheets.push(i);
        }
        let all: usize = s.pieces.iter().map(|p| p.flipped).sum();
        if all > 0 {
            let worst = s.pieces.iter().max_by_key(|p| p.flipped).unwrap();
            let shown = scene.parts[i].materials.iter().all(|m| scene.materials.get(*m as usize).is_some_and(|m| m.double_sided)) && !scene.parts[i].materials.is_empty();
            let shown = if shown { ", but its material is two-sided, so they still show" } else { "" };
            let whole = s.pieces.iter().filter(|p| p.inside_out).all(|p| p.flipped == p.tris.len()) && s.pieces.iter().any(|p| p.inside_out);
            turned.push((all, if whole && all * 10 > scene.parts[i].tris.len() * 9 { format!("{} is inside out (all of its {} faces look inward{shown})", name(i), all) } else { format!("{} {} of {} (one at {}{shown})", name(i), all, scene.parts[i].tris.len(), units.point(worst.flipped_at)) }));
        }
        if s.crowded > 0 {
            crowded.push(format!("{} {}", name(i), s.crowded));
        }
        flat += s.flat;
        if s.twice > 0 {
            twice.push(format!("{} {}", name(i), s.twice));
        }
    }
    holes.sort_by(|a, b| b.0.total_cmp(&a.0));
    turned.sort_by(|a, b| b.0.cmp(&a.0));
    if holes.is_empty() && sheets.is_empty() {
        out.push("Surfaces: every one is closed, no holes.".into());
    } else {
        if !holes.is_empty() {
            out.push(format!("Holes: {}.", list(holes.into_iter().map(|h| h.1), TOP)));
        }
        if !sheets.is_empty() {
            out.push(format!("Without thickness (a single sheet, seen from one side only unless its material is two-sided): {}.", list(sheets.iter().map(|i| name(*i)), TOP)));
        }
    }
    if turned.is_empty() {
        out.push("Faces: all of each piece look the same way out.".into());
    } else {
        out.push(format!("Faces turned the wrong way: {}. The back of a face is left out or unlit in most engines.", list(turned.into_iter().map(|t| t.1), TOP)));
    }
    if !crowded.is_empty() {
        out.push(format!("Edges where more than two faces meet (not a clean solid): {}.", list(crowded.into_iter(), TOP)));
    }
    if !twice.is_empty() {
        out.push(format!("Faces that are there twice in one part (they flicker): {}.", list(twice.into_iter(), TOP)));
    }
    if flat > 0 {
        out.push(format!("{} without any area.", plural(flat, "face")));
    }
    out
}

/// What floats, goes into something else, or lies in the same place.
fn standing(scene: &Scene, c: &contacts::Contacts, units: &Units) -> Vec<String> {
    let mut out = Vec::new();
    if c.things.len() < 2 {
        return out;
    }
    let name = |i: usize| c.things[i].name.clone();
    if c.by_part {
        out.push("So many loose pieces that whole parts were held against each other, not their pieces.".into());
    }
    if c.floating.is_empty() {
        if !c.unfinished {
            out.push("Floating: nothing; every part touches another or stands on the lowest level.".into());
        }
    } else {
        out.push("Floating (touches nothing, and is not on the lowest level):".into());
        for f in c.floating.iter().take(TOP) {
            let largest = f.things.iter().max_by(|a, b| c.things[**a].bounds.diagonal().total_cmp(&c.things[**b].bounds.diagonal())).copied().unwrap_or(0);
            let with = if f.things.len() > 1 { format!(" with {} it touches", plural(f.things.len() - 1, "other")) } else { String::new() };
            out.push(format!("  {}{with} at {}: {} from the nearest thing, {}; {} above the lowest level", name(largest), units.point(c.things[largest].bounds.center()), units.length(f.gap), name(f.to), units.length(f.height)));
        }
        if c.floating.len() > TOP {
            out.push(format!("  and {} more", c.floating.len() - TOP));
        }
    }
    let (buried, through): (Vec<_>, Vec<_>) = c.inside.iter().partition(|i| i.share > 0.985);
    if !buried.is_empty() {
        out.push(format!("Wholly inside another, so never seen from outside: {}.", list(buried.iter().map(|i| format!("{} in {}", name(i.inner), name(i.outer))), TOP)));
    }
    if !through.is_empty() {
        out.push("Goes into another (joints often do on purpose):".into());
        for i in through.iter().take(TOP) {
            out.push(format!("  {} into {}: {} deep at {}, {} of its surface", name(i.inner), name(i.outer), units.length(i.depth), units.point(i.at), percent(i.share)));
        }
        if through.len() > TOP {
            out.push(format!("  and {} more", through.len() - TOP));
        }
    }
    if !c.same.is_empty() {
        out.push(format!("Surfaces in exactly the same place, looking the same way (they flicker; move one by a hair): {}.", list(c.same.iter().map(|s| {
            let alike = scene.parts[c.things[s.a].part].shape == scene.parts[c.things[s.b].part].shape && c.things[s.a].bounds.gap(&c.things[s.b].bounds) == 0.0 && len(geo::sub(c.things[s.a].bounds.center(), c.things[s.b].bounds.center())) < 1e-6;
            format!("{} and {}{} near {}", name(s.a), name(s.b), if alike { " (one and the same shape twice)" } else { "" }, units.point(s.at))
        }), TOP)));
    }
    if c.resting > 0 {
        out.push(format!("{} rest on each other face to face.", plural(c.resting, "pair")));
    }
    if c.unfinished {
        out.push("Time ran out before every pair was checked; measure one part, or give more time, for the rest.".into());
    }
    out
}

/// How finely each part's pictures are laid over it.
fn density(scene: &Scene, units: &Units) -> Vec<String> {
    let mut out = Vec::new();
    let (mut rows, mut bare) = (Vec::new(), Vec::new());
    for (i, part) in scene.parts.iter().enumerate() {
        let mapped = part.uvs.len() == part.points.len();
        let (mut area, mut dots, mut wants) = (0.0f64, 0.0f64, false);
        for (k, t) in part.tris.iter().enumerate() {
            let m = &scene.materials[part.material(k).min(scene.materials.len() - 1)];
            let Some(texture) = m.texture else { continue };
            wants = true;
            if !mapped {
                break;
            }
            let uv = t.map(|v| part.uvs[v as usize].map(|v| v as f64));
            let (w, h) = scene.textures[texture].size;
            let flat = ((uv[1][0] - uv[0][0]) * (uv[2][1] - uv[0][1]) - (uv[1][1] - uv[0][1]) * (uv[2][0] - uv[0][0])).abs() / 2.0;
            area += len(normal(&part.tri(k))) / 2.0;
            dots += flat * w as f64 * h as f64 * (m.tile[0] * m.tile[1]).abs() as f64;
        }
        if wants && (!mapped || dots <= 0.0 || !dots.is_finite()) {
            bare.push(i);
        } else if area > 0.0 && dots > 0.0 {
            rows.push(((dots / area).sqrt(), area, i));
        }
    }
    let per = if units.0 { "pixels a metre" } else { "pixels a unit" };
    let figure = |v: f64| if v >= 10.0 { format!("{v:.0}") } else { format!("{v:.3}") };
    rows.sort_by(|a, b| a.0.total_cmp(&b.0));
    if rows.len() == 1 {
        out.push(format!("Texture detail: {} {per}.", figure(rows[0].0)));
    } else if let (Some(low), Some(high)) = (rows.first(), rows.last()) {
        // The middle of the surface, not of the parts: many screws say little.
        let half = rows.iter().map(|r| r.1).sum::<f64>() / 2.0;
        let mut sum = 0.0;
        let middle = rows.iter().find(|r| { sum += r.1; sum >= half }).map_or(low.0, |r| r.0);
        out.push(format!("Texture detail: {} {per} for most of the surface, from {} ({}) to {} ({}), {} apart.", figure(middle), figure(low.0), name_of(scene, low.2), figure(high.0), name_of(scene, high.2), times(high.0 / low.0)));
        let blurry: Vec<_> = rows.iter().filter(|r| r.0 * 2.0 < middle).collect();
        if !blurry.is_empty() {
            out.push(format!("Less than half as fine as the rest, so blurry beside it: {}.", list(blurry.iter().map(|r| format!("{} {}", name_of(scene, r.2), figure(r.0))), TOP)));
        }
        let fine: Vec<_> = rows.iter().rev().filter(|r| r.0 > middle * 2.0).collect();
        if !fine.is_empty() {
            out.push(format!("More than twice as fine as the rest: {}.", list(fine.iter().map(|r| format!("{} {}", name_of(scene, r.2), figure(r.0))), TOP)));
        }
    }
    if !bare.is_empty() {
        out.push(format!("Has a picture but no place on it for its points (it shows one color): {}.", list(bare.iter().map(|i| name_of(scene, *i)), TOP)));
    }
    out
}

#[cfg(test)]
mod tests;
