//! How far two shapes are apart once one is laid over the other: moved,
//! turned and scaled as a whole first, so what is left is the shape itself.

use crate::draw::{sheet, sides, Shot};
use crate::geo::{add, cross, dot, len, mul, normal, spread, sub, unit, wide, Bounds, Groups, Tree, Tri, P};
use crate::load::{Clock, Scene};
use crate::{list, name_of, percent, times, Report, Units, TOP};

#[derive(Clone, Copy)]
struct Move {
    scale: f64,
    /// Rows.
    turn: [P; 3],
    shift: P,
}

const STILL: Move = Move { scale: 1.0, turn: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], shift: [0.0; 3] };

impl Move {
    fn turned(&self, p: P) -> P {
        self.turn.map(|r| dot(r, p))
    }
    fn on(&self, p: P) -> P {
        add(mul(self.turned(p), self.scale), self.shift)
    }
    fn back(&self, p: P) -> P {
        let q = mul(sub(p, self.shift), 1.0 / self.scale);
        add(add(mul(self.turn[0], q[0]), mul(self.turn[1], q[1])), mul(self.turn[2], q[2]))
    }
    /// Twice the cosine of how far it is turned, plus one: more is less turned.
    fn upright(&self) -> f64 {
        self.turn[0][0] + self.turn[1][1] + self.turn[2][2]
    }
    fn mirrored(&self) -> bool {
        dot(cross(self.turn[0], self.turn[1]), self.turn[2]) < 0.0
    }
}

struct Body {
    tree: Tree,
    points: Vec<(P, u32)>,
    center: P,
    radius: f64,
}

const FINE: usize = 9_000;
const COARSE: usize = 300;

impl Body {
    fn new(scene: &Scene) -> Body {
        let (mut tris, mut of) = (Vec::with_capacity(scene.triangles()), Vec::with_capacity(scene.triangles()));
        for (k, part) in scene.parts.iter().enumerate() {
            tris.extend((0..part.tris.len()).map(|i| part.tri(i)));
            of.resize(tris.len(), k as u32);
        }
        let points: Vec<(P, u32)> = spread(&tris, FINE).into_iter().map(|(p, t)| (p, of[t as usize])).collect();
        let n = points.len().max(1) as f64;
        let center = mul(points.iter().fold([0.0; 3], |s, p| add(s, p.0)), 1.0 / n);
        let radius = (points.iter().map(|p| dot(sub(p.0, center), sub(p.0, center))).sum::<f64>() / n).sqrt();
        Body { tree: Tree::new(tris), points, center, radius }
    }
    fn some(&self, n: usize) -> impl Iterator<Item = P> + '_ {
        self.points.iter().step_by((self.points.len() / n).max(1)).map(|p| p.0)
    }
}

/// Pairs of near points, from both sides: on the reference, on the result.
fn meet(a: &Body, b: &Body, m: &Move, n: usize) -> Vec<(f64, P, P)> {
    let mut out: Vec<(f64, P, P)> = Vec::with_capacity(n * 2);
    out.extend(b.some(n).filter_map(|p| a.tree.nearest(m.on(p)).map(|(d, q, _)| (d, q, p))));
    out.extend(a.some(n).filter_map(|q| b.tree.nearest(m.back(q)).map(|(d, p, _)| (d * m.scale, q, p))));
    out
}

/// The mean distance without the worst tenth, which may be a missing piece.
fn apart(pairs: &mut Vec<(f64, P, P)>) -> f64 {
    pairs.sort_by(|a, b| a.0.total_cmp(&b.0));
    pairs.truncate((pairs.len() * 9).div_ceil(10));
    pairs.iter().map(|p| p.0).sum::<f64>() / pairs.len().max(1) as f64
}

/// The move that best lays the second points on the first (Horn 1987).
fn fit(pairs: &[(f64, P, P)], mirror: bool) -> Option<Move> {
    let flip = |p: P| if mirror { [-p[0], p[1], p[2]] } else { p };
    let n = pairs.len() as f64;
    let (ca, cb) = pairs.iter().fold(([0.0; 3], [0.0; 3]), |(a, b), p| (add(a, p.1), add(b, flip(p.2))));
    let (ca, cb) = (mul(ca, 1.0 / n), mul(cb, 1.0 / n));
    let mut s = [[0.0f64; 3]; 3];
    let (mut va, mut vb) = (0.0, 0.0);
    for (_, a, b) in pairs {
        let (a, b) = (sub(*a, ca), sub(flip(*b), cb));
        (0..3).for_each(|i| (0..3).for_each(|j| s[i][j] += b[i] * a[j]));
        va += dot(a, a);
        vb += dot(b, b);
    }
    let mut m = [
        [s[0][0] + s[1][1] + s[2][2], s[1][2] - s[2][1], s[2][0] - s[0][2], s[0][1] - s[1][0]],
        [0.0, s[0][0] - s[1][1] - s[2][2], s[0][1] + s[1][0], s[2][0] + s[0][2]],
        [0.0, 0.0, s[1][1] - s[0][0] - s[2][2], s[1][2] + s[2][1]],
        [0.0, 0.0, 0.0, s[2][2] - s[0][0] - s[1][1]],
    ];
    (0..4).for_each(|i| (0..i).for_each(|j| m[i][j] = m[j][i]));
    // The strongest direction of a symmetric table, by turning it flat.
    let mut v = [[0.0f64; 4]; 4];
    (0..4).for_each(|i| v[i][i] = 1.0);
    for _ in 0..24 {
        for p in 0..3 {
            for q in p + 1..4 {
                if m[p][q].abs() < 1e-300 {
                    continue;
                }
                let theta = (m[q][q] - m[p][p]) / (2.0 * m[p][q]);
                let t = theta.signum() / (theta.abs() + (theta * theta + 1.0).sqrt());
                let t = if theta == 0.0 { 1.0 } else { t };
                let c = 1.0 / (t * t + 1.0).sqrt();
                let sn = t * c;
                for k in 0..4 {
                    let (x, y) = (m[k][p], m[k][q]);
                    (m[k][p], m[k][q]) = (c * x - sn * y, sn * x + c * y);
                }
                for k in 0..4 {
                    let (x, y) = (m[p][k], m[q][k]);
                    (m[p][k], m[q][k]) = (c * x - sn * y, sn * x + c * y);
                    let (x, y) = (v[k][p], v[k][q]);
                    (v[k][p], v[k][q]) = (c * x - sn * y, sn * x + c * y);
                }
            }
        }
    }
    let best = (0..4).max_by(|a, b| m[*a][*a].total_cmp(&m[*b][*b]))?;
    let [w, x, y, z] = [0, 1, 2, 3].map(|k| v[k][best]);
    let mut turn = [
        [1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y - w * z), 2.0 * (x * z + w * y)],
        [2.0 * (x * y + w * z), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z - w * x)],
        [2.0 * (x * z - w * y), 2.0 * (y * z + w * x), 1.0 - 2.0 * (x * x + y * y)],
    ];
    if mirror {
        turn.iter_mut().for_each(|r| r[0] = -r[0]);
    }
    let scale = (va / vb).sqrt();
    if !scale.is_finite() || scale <= 0.0 {
        return None;
    }
    let only = Move { scale, turn, shift: [0.0; 3] };
    let mid = if mirror { [-cb[0], cb[1], cb[2]] } else { cb };
    Some(Move { shift: sub(ca, only.on(mid)), ..only })
}

/// The 24 ways a box can lie, or their mirror images.
fn ways(mirror: bool) -> Vec<[P; 3]> {
    let axes = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    let mut out = Vec::new();
    for i in 0..3 {
        for j in (0..3).filter(|j| *j != i) {
            for (a, b) in [(1.0, 1.0), (1.0, -1.0), (-1.0, 1.0), (-1.0, -1.0)] {
                let (x, y) = (mul(axes[i], a), mul(axes[j], b));
                let z = cross(x, y);
                out.push([x, y, if mirror { mul(z, -1.0) } else { z }]);
            }
        }
    }
    out
}

fn lay_over(a: &Body, b: &Body, clock: &Clock) -> (Move, f64) {
    let still = apart(&mut meet(a, b, &STILL, COARSE * 3));
    let size = a.radius.max(f64::MIN_POSITIVE);
    if still < size * 1e-6 {
        return (STILL, still);
    }
    let mut best = (STILL, still);
    for mirror in [false, true] {
        // A mirror image only when it is clearly the better reading.
        if mirror && best.1 < size * 0.004 {
            break;
        }
        let mut starts: Vec<(f64, Move)> = ways(mirror).into_iter().map(|turn| {
            let m = Move { scale: a.radius / b.radius.max(f64::MIN_POSITIVE), turn, shift: [0.0; 3] };
            let m = Move { shift: sub(a.center, m.on(b.center)), ..m };
            (apart(&mut meet(a, b, &m, COARSE)), m)
        }).collect();
        if !mirror {
            starts.push((0.0, STILL));
        }
        starts.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut ends: Vec<(Move, f64)> = Vec::new();
        for (_, start) in starts.into_iter().take(8) {
            let mut m = start;
            let mut last = f64::INFINITY;
            for _ in 0..60 {
                let mut pairs = meet(a, b, &m, COARSE * 2);
                let now = apart(&mut pairs);
                if clock.over() || now > last * 0.9995 {
                    break;
                }
                last = now;
                match fit(&pairs, mirror) {
                    Some(next) => m = next,
                    None => break,
                }
            }
            let end = apart(&mut meet(a, b, &m, COARSE * 3));
            ends.push((m, end));
        }
        // What looks the same turned several ways is turned the least.
        let least = ends.iter().map(|e| e.1).fold(f64::INFINITY, f64::min);
        let end = ends.into_iter().filter(|e| e.1 <= least * 1.1 + size * 1e-4).max_by(|a, b| a.0.upright().total_cmp(&b.0.upright()));
        if let Some(end) = end.filter(|e| e.1 < best.1 * if mirror { 0.5 } else { 1.0 }) {
            best = end;
        }
    }
    // Where it stands is taken as meant unless moving it really helps.
    if still <= best.1 * 1.05 + size * 1e-5 { (STILL, still) } else { best }
}

/// Along straight lines through both: how much of each is solid, and of both.
fn volumes(a: &Tree, b: &Tree, clock: &Clock) -> Option<(f64, f64, f64)> {
    const N: usize = 72;
    let mut all = a.bounds();
    all.join(&b.bounds());
    let s = all.size();
    let way = [0.0, 0.0, 1.0];
    let (mut va, mut vb, mut both) = (0.0, 0.0, 0.0);
    for i in 0..N * N {
        if clock.over() {
            return None;
        }
        let o = [all.min[0] + s[0] * ((i % N) as f64 + 0.5137) / N as f64, all.min[1] + s[1] * ((i / N) as f64 + 0.4871) / N as f64, all.min[2] - s[2] * 0.01 - 1e-9];
        let mut marks: Vec<(f64, usize, i32)> = Vec::new();
        for (which, tree) in [a, b].into_iter().enumerate() {
            tree.hits(o, way, |at, t| marks.push((at, which, if normal(&tree.tris[t])[2] > 0.0 { -1 } else { 1 })));
        }
        marks.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut deep = [0i32; 2];
        for pair in marks.windows(2) {
            deep[pair[0].1] += pair[0].2;
            let l = pair[1].0 - pair[0].0;
            va += if deep[0] != 0 { l } else { 0.0 };
            vb += if deep[1] != 0 { l } else { 0.0 };
            both += if deep[0] != 0 && deep[1] != 0 { l } else { 0.0 };
        }
    }
    let cell = s[0] * s[1] / (N * N) as f64;
    Some((va * cell, vb * cell, both * cell))
}

/// Far points that lie together.
struct Spot {
    missing: bool,
    share: f64,
    worst: f64,
    at: P,
    bounds: Bounds,
    parts: Vec<usize>,
}

fn spots(far: Vec<(P, f64, u32)>, of: usize, reach: f64, missing: bool) -> Vec<Spot> {
    let step = far.len().div_ceil(2500).max(1);
    let far: Vec<_> = far.into_iter().step_by(step).collect();
    let mut groups = Groups::new(far.len());
    for i in 0..far.len() {
        for j in 0..i {
            if len(sub(far[i].0, far[j].0)) < reach {
                groups.join(i, j, false);
            }
        }
    }
    let mut out: std::collections::BTreeMap<usize, (Spot, std::collections::BTreeMap<usize, usize>)> = Default::default();
    for (i, (p, d, part)) in far.iter().enumerate() {
        let (s, parts) = out.entry(groups.root(i).0).or_insert((Spot { missing, share: 0.0, worst: 0.0, at: *p, bounds: Bounds::EMPTY, parts: Vec::new() }, Default::default()));
        s.share += step as f64 / of as f64;
        s.bounds.grow(*p);
        if *d > s.worst {
            (s.worst, s.at) = (*d, *p);
        }
        *parts.entry(*part as usize).or_insert(0) += 1;
    }
    out.into_values().map(|(mut s, parts)| {
        let mut parts: Vec<_> = parts.into_iter().collect();
        parts.sort_by_key(|p| std::cmp::Reverse(p.1));
        s.parts = parts.into_iter().map(|p| p.0).collect();
        s
    }).collect()
}

pub(crate) fn compare(a: &Scene, b: &Scene, solid: bool, clock: &Clock) -> Report {
    let (ba, bb) = (Body::new(a), Body::new(b));
    let units = Units(a.metres);
    let (m, _) = lay_over(&ba, &bb, clock);
    let size = a.bounds().diagonal().max(f64::MIN_POSITIVE);
    let mut moved = Scene { format: b.format, materials: b.materials.clone(), up: a.up, metres: a.metres, ..Default::default() };
    let origin = m.on([0.0; 3]);
    for part in &b.parts {
        moved.parts.push(crate::load::Part {
            name: part.name.clone(),
            points: part.points.iter().map(|p| m.on(wide(*p)).map(|v| v as f32)).collect(),
            normals: part.normals.iter().map(|n| unit(sub(m.on(wide(*n)), origin)).map(|v| v as f32)).collect(),
            tris: if m.mirrored() { part.tris.iter().map(|t| [t[0], t[2], t[1]]).collect() } else { part.tris.clone() },
            materials: part.materials.clone(),
            ..Default::default()
        });
    }
    let still = m.scale == 1.0 && m.shift == [0.0; 3] && m.turn == STILL.turn;
    let over = Tree::new(moved.parts.iter().flat_map(|p| (0..p.tris.len()).map(|i| p.tri(i))).collect::<Vec<Tri>>());

    // Distances over the whole surface, both ways.
    let to_result: Vec<(P, f64, u32)> = ba.points.iter().map(|(p, k)| (*p, over.nearest(*p).map_or(0.0, |d| d.0), *k)).collect();
    let to_reference: Vec<(P, f64, u32)> = bb.points.iter().map(|(p, k)| { let p = m.on(*p); (p, ba.tree.nearest(p).map_or(0.0, |d| d.0), *k) }).collect();
    let mut every: Vec<f64> = to_result.iter().chain(&to_reference).map(|d| d.1).collect();
    every.sort_by(f64::total_cmp);
    let n = every.len().max(1);
    let mean = every.iter().sum::<f64>() / n as f64;
    let (most, worst) = (every.get(n * 95 / 100).copied().unwrap_or(0.0), every.last().copied().unwrap_or(0.0));
    let near = |all: &[(P, f64, u32)]| all.iter().filter(|d| d.1 <= size * 0.01).count() as f64 / all.len().max(1) as f64;
    let (found, right) = (near(&to_result), near(&to_reference));
    let likeness = if found + right > 0.0 { 2.0 * found * right / (found + right) } else { 0.0 };
    let same = still && worst < size * 2e-5;

    let mut lines = Vec::new();
    let mut facts = Vec::new();
    if same {
        lines.push("Same shape in the same place and size: no point of either is off the other.".to_string());
    } else {
        lines.push(format!(
            "Shapes laid over each other: {} of the surface agrees within 1% of the size. Apart by {} on average, 95% within {}, at worst {} ({} of the size).",
            percent(likeness.min(0.999)), units.length(mean), units.length(most), units.length(worst), percent(worst / size)
        ));
        if solid {
            if let Some((va, vb, both)) = volumes(&ba.tree, &over, clock).filter(|v| v.0 > 0.0 && v.1 > 0.0) {
                lines.push(format!("Solid volume in common: {} (shared by both, of what either fills). The result has {} of the reference's volume.", percent((both / (va + vb - both)).min(0.999)), percent(vb / va)));
            }
        }
    }
    // Being elsewhere, turned or another size is a difference too.
    if !still {
        if (m.scale - 1.0).abs() > 0.004 {
            facts.push((((m.scale.ln()).abs() * 0.7).min(1.0), format!("Size: the result is {} the reference's size; scale it by {}.", times(1.0 / m.scale), short(m.scale))));
        }
        if m.mirrored() {
            facts.push((1.0, "The result is a mirror image of the reference.".into()));
        }
        let trace = m.upright() * if m.mirrored() { -1.0 } else { 1.0 };
        let angle = ((trace - 1.0) / 2.0).clamp(-1.0, 1.0).acos().to_degrees();
        if angle > 0.5 && !m.mirrored() {
            let t = &m.turn;
            let mut axis = unit([t[2][1] - t[1][2], t[0][2] - t[2][0], t[1][0] - t[0][1]]);
            if angle > 179.0 {
                axis = unit([0, 1, 2].map(|k| ((t[k][k] + 1.0) / 2.0).max(0.0).sqrt()));
            }
            let about = match (0..3).find(|k| axis[*k].abs() > 0.999) {
                Some(k) => format!("{}{}", if axis[k] < 0.0 { "-" } else { "" }, ["x", "y", "z"][k]),
                None => format!("the axis ({:.2}, {:.2}, {:.2})", axis[0], axis[1], axis[2]),
            };
            facts.push((angle / 180.0, format!("Turned: turn the result by {angle:.0}° about {about} (counterclockwise, seen from that end) to match.")));
        }
        let off = sub(moved.bounds().center(), b.bounds().center());
        if len(off) > size * 0.004 && angle <= 0.5 && (m.scale - 1.0).abs() <= 0.004 {
            facts.push(((len(off) / size).min(1.0), format!("Place: move the result by {}.", units.point(off))));
        }
    }
    let (sa, sb) = (a.bounds().size(), moved.bounds().size());
    let axes: Vec<String> = (0..3).filter(|k| (sa[*k] - sb[*k]).abs() > size * 0.004).map(|k| format!("{} {} instead of {}", ["x", "y", "z"][k], units.length(sb[k]), units.length(sa[k]))).collect();
    if !axes.is_empty() {
        let gap = (0..3).map(|k| (sa[k] - sb[k]).abs()).fold(0.0, f64::max);
        facts.push((gap / size, format!("Proportions{}: {}.", if still { "" } else { " once laid over" }, axes.join(", "))));
    }
    let far = |all: &[(P, f64, u32)]| all.iter().filter(|d| d.1 > (size * 0.004).max(mean * 1.5)).copied().collect::<Vec<_>>();
    let mut wrong = spots(far(&to_result), to_result.len(), size * 0.05, true);
    wrong.extend(spots(far(&to_reference), to_reference.len(), size * 0.05, false));
    for s in wrong {
        let scene = if s.missing { a } else { &moved };
        let names = list(s.parts.iter().map(|k| name_of(scene, *k)), 3);
        let size_there = s.bounds.size().map(|v| units.length(v)).join(" × ");
        let what = if s.missing { "In the reference, not in the result" } else { "In the result, not in the reference" };
        facts.push((s.worst / size * (0.3 + s.share.sqrt()), format!("{what}: {names} around {}, over {size_there}, up to {} away ({} of its surface).", units.point(s.at), units.length(s.worst), percent(s.share))));
    }
    facts.sort_by(|a, b| b.0.total_cmp(&a.0));
    if !facts.is_empty() {
        lines.push("Biggest difference first:".into());
        lines.extend(facts.iter().take(TOP).enumerate().map(|(i, f)| format!("{}. {}", i + 1, f.1)));
        if facts.len() > TOP {
            lines.push(format!("and {} smaller ones; they change once these are fixed.", facts.len() - TOP));
        }
    }
    let count = |s: &Scene| [(s.parts.len(), "part"), (s.triangles(), "triangle"), (crate::used(s).len(), "material"), (s.textures.len(), "picture")].map(|(n, one)| crate::plural(n, one)).join(", ");
    lines.push(format!("Built from: reference {}; result {}.", count(a), count(b)));
    if clock.over() {
        lines.push("Time ran out before everything was measured finely; the numbers may be rough.".into());
    }

    let tint = |tree: &Tree, p: P| {
        let d = (tree.nearest(p).map_or(0.0, |d| d.0) / size / 0.04).clamp(0.0, 1.0).sqrt();
        [196.0 + 30.0 * d, 198.0 - 150.0 * d, 200.0 - 160.0 * d]
    };
    let mut both = a.bounds();
    both.join(&moved.bounds());
    let (from_result, from_reference) = (|p: P| tint(&over, p), |p: P| tint(&ba.tree, p));
    let mut shots: Vec<Shot> = Vec::new();
    for camera in sides(&both, a.up) {
        shots.push(Shot { scene: a, label: format!("REFERENCE {}", camera.name), camera, paint: &from_result });
    }
    for camera in sides(&both, a.up) {
        shots.push(Shot { scene: &moved, label: format!("RESULT {}", camera.name), camera, paint: &from_reference });
    }
    let picture = sheet(&shots, 3, &Clock::new(8.0));
    Report { text: lines.join("\n"), picture, view: None, same, likeness: if same { 1.0 } else { likeness.min(0.999) } }
}

fn short(v: f64) -> String {
    if v >= 100.0 { format!("{v:.0}") } else if v >= 0.1 { format!("{v:.3}") } else { format!("{v:.5}") }
}
