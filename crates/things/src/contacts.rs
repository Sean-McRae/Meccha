//! How the pieces of a scene stand to each other: what hangs free, what goes
//! into something else, and what lies exactly in the same place.

use crate::geo::{shared_area, spread, Bounds, Groups, Tree, P};
use crate::load::{Clock, Scene};
use crate::surface::Surface;

/// Past this many loose pieces whole parts are held against each other.
const MANY: usize = 4_000;
const SAMPLES: usize = 160;

pub(crate) struct Thing {
    pub part: usize,
    pub name: String,
    pub bounds: Bounds,
    tris: Vec<u32>,
    tree: Option<Tree>,
}

pub(crate) struct Floating {
    pub things: Vec<usize>,
    pub to: usize,
    pub gap: f64,
    pub height: f64,
}

pub(crate) struct Inside {
    pub inner: usize,
    pub outer: usize,
    /// How much of its surface is inside, and how deep.
    pub share: f64,
    pub depth: f64,
    pub at: P,
}

pub(crate) struct Same {
    pub a: usize,
    pub b: usize,
    pub area: f64,
    pub at: P,
}

#[derive(Default)]
pub(crate) struct Contacts {
    pub things: Vec<Thing>,
    pub floating: Vec<Floating>,
    pub inside: Vec<Inside>,
    /// Surfaces in one plane that look the same way: they flicker.
    pub same: Vec<Same>,
    /// Pairs that rest on each other face to face.
    pub resting: usize,
    pub by_part: bool,
    pub unfinished: bool,
}

#[derive(Default)]
struct Found {
    held: Vec<(usize, usize)>,
    inside: Vec<Inside>,
    same: Vec<Same>,
    resting: usize,
    unfinished: bool,
}

pub(crate) fn read(scene: &Scene, surfaces: &[Surface], clock: &Clock) -> Contacts {
    let mut out = Contacts::default();
    let loose: usize = surfaces.iter().map(|s| s.pieces.len()).sum();
    out.by_part = loose > MANY;
    for (i, (part, surface)) in scene.parts.iter().zip(surfaces).enumerate() {
        let name = crate::name_of(scene, i);
        if out.by_part || surface.pieces.len() < 2 {
            out.things.push(Thing { part: i, name, bounds: part.bounds(), tris: (0..part.tris.len() as u32).collect(), tree: None });
        } else {
            for (k, piece) in surface.pieces.iter().enumerate() {
                out.things.push(Thing { part: i, name: format!("{name}, piece {}", k + 1), bounds: piece.bounds, tris: piece.tris.clone(), tree: None });
            }
        }
    }
    let n = out.things.len();
    if n < 2 {
        return out;
    }
    let whole = scene.bounds();
    let touch = whole.diagonal() * 1e-4;
    for thing in &mut out.things {
        if clock.over() {
            out.unfinished = true;
            return out;
        }
        let part = &scene.parts[thing.part];
        thing.tree = Some(Tree::new(thing.tris.iter().map(|t| part.tri(*t as usize)).collect()));
        thing.tris = Vec::new();
    }
    let trees: Vec<&Tree> = out.things.iter().map(|t| t.tree.as_ref().unwrap()).collect();
    let bounds: Vec<Bounds> = trees.iter().map(|t| t.bounds()).collect();

    // Neighbors by their boxes, found by sweeping along one axis.
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|a, b| bounds[*a].min[0].total_cmp(&bounds[*b].min[0]));
    let mut held = Groups::new(n);
    let (mut inside, mut same) = (Vec::new(), Vec::new());
    // What one thing has to do with those after it in the sweep.
    let sweep = |k: usize| {
        let a = order[k];
        let mut found = Found::default();
        for &b in &order[k + 1..] {
            if bounds[b].min[0] > bounds[a].max[0] + touch {
                break;
            }
            if clock.over() {
                found.unfinished = true;
                break;
            }
            if bounds[a].gap(&bounds[b]) > touch {
                continue;
            }
            let near = trees[a].between(trees[b], touch, 0.0, &mut 400_000);
            // Wholly inside without touching the wall is still inside.
            for (inner, outer) in [(a, b), (b, a)] {
                if bounds[outer].size().iter().any(|s| *s <= touch) || bounds[inner].gap(&bounds[outer]) > 0.0 {
                    continue;
                }
                let points = spread(&trees[inner].tris, SAMPLES);
                let (mut n, mut deepest) = (0, (0.0, [0.0; 3]));
                for (p, _) in &points {
                    if !trees[outer].encloses(*p) {
                        continue;
                    }
                    let depth = trees[outer].nearest(*p).map_or(0.0, |d| d.0);
                    if depth > touch * 2.0 {
                        n += 1;
                        if depth > deepest.0 {
                            deepest = (depth, *p);
                        }
                    }
                }
                if n > 0 {
                    found.held.push((a, b));
                    found.inside.push(Inside { inner, outer, share: n as f64 / points.len().max(1) as f64, depth: deepest.0, at: deepest.1 });
                }
            }
            if near.is_none() {
                continue;
            }
            found.held.push((a, b));
            let (mut flicker, mut rest, mut at) = (0.0, 0.0, None);
            trees[a].pairs(trees[b], touch * 0.1, &mut 400_000, |s, t| {
                if let Some((area, together)) = shared_area(s, t, touch * 0.1) {
                    if together {
                        flicker += area;
                        at.get_or_insert(crate::geo::mul(crate::geo::add(crate::geo::add(t[0], t[1]), t[2]), 1.0 / 3.0));
                    } else {
                        rest += area;
                    }
                }
            });
            if flicker > touch * touch * 4.0 {
                found.same.push(Same { a, b, area: flicker, at: at.unwrap_or([0.0; 3]) });
            } else if rest > touch * touch * 4.0 {
                found.resting += 1;
            }
        }
        found
    };
    for found in crate::together(n, sweep) {
        found.held.iter().for_each(|(a, b)| held.join(*a, *b, false));
        inside.extend(found.inside);
        same.extend(found.same);
        out.resting += found.resting;
        out.unfinished |= found.unfinished;
    }
    inside.sort_by(|a, b| (b.share.min(0.99) * b.depth).total_cmp(&(a.share.min(0.99) * a.depth)));
    same.sort_by(|a, b| b.area.total_cmp(&a.area));

    // What hangs together, and whether any of it stands on the ground.
    let mut groups: std::collections::BTreeMap<usize, Vec<usize>> = Default::default();
    (0..n).for_each(|i| groups.entry(held.root(i).0).or_default().push(i));
    let floor = whole.min[scene.up];
    if groups.len() > 1 && !out.unfinished {
        for members in groups.values() {
            let low = members.iter().map(|i| bounds[*i].min[scene.up]).fold(f64::INFINITY, f64::min);
            if low - floor <= touch * 10.0 {
                continue;
            }
            let own: std::collections::HashSet<usize> = members.iter().copied().collect();
            let mut best: Option<(f64, usize)> = None;
            let mut others: Vec<(f64, usize, usize)> = members.iter().take(64).flat_map(|i| (0..n).filter(|j| !own.contains(j)).map(|j| (bounds[*i].gap(&bounds[j]), *i, j)).collect::<Vec<_>>()).collect();
            others.sort_by(|a, b| a.0.total_cmp(&b.0));
            for (gap, i, j) in others {
                if best.is_some_and(|b| gap >= b.0) || clock.over() {
                    break;
                }
                if let Some(d) = trees[i].between(trees[j], best.map_or(f64::INFINITY, |b| b.0), 0.0, &mut 200_000) {
                    best = Some((d.0, j));
                }
            }
            if let Some((gap, to)) = best {
                out.floating.push(Floating { things: members.clone(), to, gap, height: low - floor });
            }
            if clock.over() {
                out.unfinished = true;
                break;
            }
        }
    }
    out.floating.sort_by(|a, b| b.gap.total_cmp(&a.gap));
    (out.inside, out.same) = (inside, same);
    out.things.iter_mut().for_each(|t| t.tree = None);
    out
}
