//! One part's surface: is it closed, does it look the right way out, and
//! which loose pieces is it made of.

use crate::geo::{add, dot, cross, len, mul, normal, sub, wide, Bounds, Groups, P};
use crate::load::Part;
use std::collections::HashMap;

pub(crate) struct Piece {
    pub tris: Vec<u32>,
    pub bounds: Bounds,
    pub closed: bool,
    /// Faces that look the other way than most of their piece.
    pub flipped: usize,
    pub flipped_at: P,
    /// Most of its faces look inward.
    pub inside_out: bool,
    /// A leaf, a cloth, a plane: its border is meant to be there.
    pub sheet: bool,
    pub holes: Vec<Hole>,
}

pub(crate) struct Hole {
    pub around: f64,
    pub at: P,
}

#[derive(Default)]
pub(crate) struct Surface {
    pub pieces: Vec<Piece>,
    /// Edges where more than two faces meet.
    pub crowded: usize,
    pub flat: usize,
    pub twice: usize,
}

/// Points in one place are one point, however often the file writes them.
fn weld(part: &Part) -> (Vec<u32>, usize) {
    let b = part.bounds();
    let far = b.min.iter().chain(&b.max).fold(0.0f64, |m, v| m.max(v.abs()));
    let grain = (b.diagonal() * 1e-6).max(far * 2.5e-7).max(f64::MIN_POSITIVE);
    let mut seen: HashMap<[i64; 3], u32> = HashMap::with_capacity(part.points.len());
    let ids = part.points.iter().map(|p| {
        let key = wide(*p).map(|v| (v / grain).round() as i64);
        let next = seen.len() as u32;
        *seen.entry(key).or_insert(next)
    }).collect();
    (ids, seen.len())
}

pub(crate) fn read(part: &Part) -> Surface {
    let mut out = Surface::default();
    let (ids, points) = weld(part);
    let n = part.tris.len();
    let mut skip = vec![false; n];
    let mut faces: HashMap<[u32; 3], u32> = HashMap::with_capacity(n);
    // Low corner, high corner, face, and which way the face runs along it.
    let mut edges: Vec<(u32, u32, u32, bool)> = Vec::with_capacity(n * 3);
    for (i, t) in part.tris.iter().enumerate() {
        let c = t.map(|v| ids[v as usize]);
        if c[0] == c[1] || c[1] == c[2] || c[0] == c[2] || len(normal(&part.tri(i))) == 0.0 {
            out.flat += 1;
            // One with three real corners still holds its neighbors together.
            if c[0] == c[1] || c[1] == c[2] || c[0] == c[2] {
                skip[i] = true;
                continue;
            }
        }
        let mut same = c;
        same.sort_unstable();
        if faces.insert(same, i as u32).is_some() {
            out.twice += 1;
            skip[i] = true;
            continue;
        }
        for k in 0..3 {
            let (a, b) = (c[k], c[(k + 1) % 3]);
            edges.push((a.min(b), a.max(b), i as u32, a < b));
        }
    }
    drop(faces);
    edges.sort_unstable();
    let mut whole = Groups::new(n);
    let mut border: Vec<(u32, u32, u32)> = Vec::new();
    let mut unclear: Vec<u32> = Vec::new();
    let mut i = 0;
    while i < edges.len() {
        let mut j = i + 1;
        while j < edges.len() && (edges[j].0, edges[j].1) == (edges[i].0, edges[i].1) {
            j += 1;
        }
        match j - i {
            1 => border.push((edges[i].0, edges[i].1, edges[i].2)),
            2 => whole.join(edges[i].2 as usize, edges[i + 1].2 as usize, edges[i].3 == edges[i + 1].3),
            // Solids that only share an edge stay apart. An odd one out means
            // a wall inside, and no clean inside to speak of.
            n => {
                out.crowded += 1;
                if n % 2 == 1 {
                    unclear.extend(edges[i..j].iter().map(|e| e.2));
                }
            }
        }
        i = j;
    }
    drop(edges);
    let mut where_is = vec![[0.0f64; 3]; points];
    part.points.iter().zip(&ids).for_each(|(p, id)| where_is[*id as usize] = wide(*p));

    let mut of_root: HashMap<usize, usize> = HashMap::new();
    let mut turned: Vec<Vec<u32>> = Vec::new();
    for t in (0..n).filter(|t| !skip[*t]) {
        let (root, other_way) = whole.root(t);
        let k = *of_root.entry(root).or_insert_with(|| {
            out.pieces.push(Piece { tris: Vec::new(), bounds: Bounds::EMPTY, closed: true, flipped: 0, flipped_at: [0.0; 3], inside_out: false, sheet: false, holes: Vec::new() });
            turned.push(Vec::new());
            out.pieces.len() - 1
        });
        out.pieces[k].tris.push(t as u32);
        part.tri(t).iter().for_each(|p| out.pieces[k].bounds.grow(*p));
        if other_way {
            turned[k].push(t as u32);
        }
    }

    // Border edges that touch make one loop.
    let mut loops = Groups::new(points);
    border.iter().for_each(|(a, b, _)| loops.join(*a as usize, *b as usize, false));
    let mut holes: HashMap<usize, (usize, f64, P)> = HashMap::new();
    for (a, b, t) in &border {
        let (p, q) = (where_is[*a as usize], where_is[*b as usize]);
        let piece = of_root[&whole.root(*t as usize).0];
        out.pieces[piece].closed = false;
        let l = len(sub(p, q));
        let hole = holes.entry(loops.root(*a as usize).0).or_insert((piece, 0.0, [0.0; 3]));
        hole.1 += l;
        hole.2 = add(hole.2, mul(add(p, q), 0.5 * l));
    }
    for t in unclear {
        out.pieces[of_root[&whole.root(t as usize).0]].closed = false;
    }
    for (piece, around, sum) in holes.into_values() {
        out.pieces[piece].holes.push(Hole { around, at: mul(sum, 1.0 / around.max(f64::MIN_POSITIVE)) });
    }

    for (piece, turned) in out.pieces.iter_mut().zip(&turned) {
        piece.holes.sort_by(|a, b| b.around.total_cmp(&a.around).then(a.at.partial_cmp(&b.at).unwrap_or(std::cmp::Ordering::Equal)));
        let (mut volume, mut look, mut area) = (0.0, [0.0; 3], 0.0);
        let mut other = turned.iter().peekable();
        let middle = if piece.closed || piece.holes.is_empty() { piece.bounds.center() } else { piece.holes[0].at };
        for t in &piece.tris {
            let way = if other.next_if_eq(&t).is_some() { -1.0 } else { 1.0 };
            let tri = part.tri(*t as usize);
            let face = mul(normal(&tri), way);
            volume += dot(sub(tri[0], middle), cross(sub(tri[1], middle), sub(tri[2], middle))) / 6.0 * way;
            look = add(look, face);
            area += len(face);
        }
        piece.sheet = !piece.closed && len(look) > 0.5 * area;
        let s = piece.bounds.size();
        let tells = piece.closed || (!piece.sheet && volume.abs() > 0.05 * s[0] * s[1] * s[2]);
        // The way out decides which faces are wrong; without an inside, the few are.
        let few = if tells { volume < 0.0 } else { turned.len() * 2 > piece.tris.len() };
        let wrong = if few { piece.tris.len() - turned.len() } else { turned.len() };
        if tells && wrong * 2 > piece.tris.len() {
            piece.inside_out = true;
        }
        piece.flipped = wrong;
        let of_turned: std::collections::HashSet<u32> = turned.iter().copied().collect();
        if let Some(t) = piece.tris.iter().find(|t| of_turned.contains(t) != few) {
            let tri = part.tri(*t as usize);
            piece.flipped_at = mul(add(add(tri[0], tri[1]), tri[2]), 1.0 / 3.0);
        }
    }
    // The inner wall of something hollow looks inward by right.
    let shells: Vec<Bounds> = out.pieces.iter().filter(|p| p.closed && !p.inside_out).map(|p| p.bounds).take(256).collect();
    for piece in out.pieces.iter_mut().filter(|p| p.closed && p.inside_out && p.flipped == p.tris.len()) {
        if shells.iter().any(|s| s.holds(&piece.bounds)) {
            (piece.inside_out, piece.flipped) = (false, 0);
        }
    }
    out
}
