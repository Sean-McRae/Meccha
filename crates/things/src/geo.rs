//! The little geometry everything here is built on: points, boxes, and a
//! tree over triangles that answers "how near" and "what does this ray hit".

pub(crate) type P = [f64; 3];

pub(crate) fn add(a: P, b: P) -> P {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
pub(crate) fn sub(a: P, b: P) -> P {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
pub(crate) fn mul(a: P, k: f64) -> P {
    [a[0] * k, a[1] * k, a[2] * k]
}
pub(crate) fn dot(a: P, b: P) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
pub(crate) fn cross(a: P, b: P) -> P {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
pub(crate) fn len(a: P) -> f64 {
    dot(a, a).sqrt()
}
pub(crate) fn unit(a: P) -> P {
    let l = len(a);
    if l > 0.0 { mul(a, 1.0 / l) } else { a }
}
pub(crate) fn wide(a: [f32; 3]) -> P {
    [a[0] as f64, a[1] as f64, a[2] as f64]
}

pub(crate) type Tri = [P; 3];

/// Twice the area, along the side the face looks to.
pub(crate) fn normal(t: &Tri) -> P {
    cross(sub(t[1], t[0]), sub(t[2], t[0]))
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Bounds {
    pub min: P,
    pub max: P,
}

impl Bounds {
    pub const EMPTY: Bounds = Bounds { min: [f64::INFINITY; 3], max: [f64::NEG_INFINITY; 3] };
    pub fn grow(&mut self, p: P) {
        for k in 0..3 {
            self.min[k] = self.min[k].min(p[k]);
            self.max[k] = self.max[k].max(p[k]);
        }
    }
    pub fn join(&mut self, b: &Bounds) {
        for k in 0..3 {
            self.min[k] = self.min[k].min(b.min[k]);
            self.max[k] = self.max[k].max(b.max[k]);
        }
    }
    pub fn of(points: impl IntoIterator<Item = P>) -> Bounds {
        let mut b = Bounds::EMPTY;
        points.into_iter().for_each(|p| b.grow(p));
        b
    }
    pub fn is_empty(&self) -> bool {
        self.min[0] > self.max[0]
    }
    pub fn size(&self) -> P {
        if self.is_empty() { [0.0; 3] } else { sub(self.max, self.min) }
    }
    pub fn center(&self) -> P {
        if self.is_empty() { [0.0; 3] } else { mul(add(self.min, self.max), 0.5) }
    }
    pub fn diagonal(&self) -> f64 {
        len(self.size())
    }
    pub fn gap(&self, b: &Bounds) -> f64 {
        let mut d = [0.0; 3];
        for (k, d) in d.iter_mut().enumerate() {
            *d = (b.min[k] - self.max[k]).max(self.min[k] - b.max[k]).max(0.0);
        }
        len(d)
    }
    pub fn away(&self, p: P) -> f64 {
        self.gap(&Bounds { min: p, max: p })
    }
    pub fn holds(&self, b: &Bounds) -> bool {
        (0..3).all(|k| self.min[k] <= b.min[k] && self.max[k] >= b.max[k])
    }
}

pub(crate) fn nearest_on(t: &Tri, p: P) -> P {
    let [a, b, c] = *t;
    let (ab, ac, ap) = (sub(b, a), sub(c, a), sub(p, a));
    let (d1, d2) = (dot(ab, ap), dot(ac, ap));
    if d1 <= 0.0 && d2 <= 0.0 {
        return a;
    }
    let bp = sub(p, b);
    let (d3, d4) = (dot(ab, bp), dot(ac, bp));
    if d3 >= 0.0 && d4 <= d3 {
        return b;
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 && d1 > d3 {
        return add(a, mul(ab, d1 / (d1 - d3)));
    }
    let cp = sub(p, c);
    let (d5, d6) = (dot(ab, cp), dot(ac, cp));
    if d6 >= 0.0 && d5 <= d6 {
        return c;
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 && d2 > d6 {
        return add(a, mul(ac, d2 / (d2 - d6)));
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && d4 - d3 >= 0.0 && d5 - d6 >= 0.0 && (d4 - d3) + (d5 - d6) > 0.0 {
        return add(b, mul(sub(c, b), (d4 - d3) / ((d4 - d3) + (d5 - d6))));
    }
    let all = va + vb + vc;
    if all.abs() < f64::MIN_POSITIVE { a } else { add(a, add(mul(ab, vb / all), mul(ac, vc / all))) }
}

/// Where a ray meets a triangle, in multiples of `d`.
pub(crate) fn hit(t: &Tri, o: P, d: P) -> Option<f64> {
    let (e1, e2) = (sub(t[1], t[0]), sub(t[2], t[0]));
    let h = cross(d, e2);
    let a = dot(e1, h);
    if a == 0.0 || !a.is_finite() {
        return None;
    }
    let s = sub(o, t[0]);
    let u = dot(s, h) / a;
    let q = cross(s, e1);
    let v = dot(d, q) / a;
    if u < 0.0 || v < 0.0 || u + v > 1.0 {
        return None;
    }
    let at = dot(e2, q) / a;
    (at >= 0.0).then_some(at)
}

fn between_edges(p1: P, q1: P, p2: P, q2: P) -> (P, P) {
    let (d1, d2, r) = (sub(q1, p1), sub(q2, p2), sub(p1, p2));
    let (a, e, f) = (dot(d1, d1), dot(d2, d2), dot(d2, r));
    let clamp = |x: f64| x.clamp(0.0, 1.0);
    let (s, t);
    if a <= 0.0 && e <= 0.0 {
        return (p1, p2);
    }
    if a <= 0.0 {
        (s, t) = (0.0, clamp(f / e));
    } else {
        let c = dot(d1, r);
        if e <= 0.0 {
            (s, t) = (clamp(-c / a), 0.0);
        } else {
            let b = dot(d1, d2);
            let denom = a * e - b * b;
            let s0 = if denom > 1e-14 * a * e { clamp((b * f - c * e) / denom) } else { 0.0 };
            let t0 = (b * s0 + f) / e;
            if t0 < 0.0 {
                (s, t) = (clamp(-c / a), 0.0);
            } else if t0 > 1.0 {
                (s, t) = (clamp((b - c) / a), 1.0);
            } else {
                (s, t) = (s0, t0);
            }
        }
    }
    (add(p1, mul(d1, s)), add(p2, mul(d2, t)))
}

/// The nearest two points of two triangles; the same point where they cross.
fn between(a: &Tri, b: &Tri) -> (f64, P, P) {
    let mut best = (f64::INFINITY, a[0], b[0]);
    let mut take = |p: P, q: P| {
        let d = len(sub(p, q));
        if d < best.0 {
            best = (d, p, q);
        }
    };
    for i in 0..3 {
        take(a[i], nearest_on(b, a[i]));
        take(nearest_on(a, b[i]), b[i]);
        for j in 0..3 {
            let (p, q) = between_edges(a[i], a[(i + 1) % 3], b[j], b[(j + 1) % 3]);
            take(p, q);
        }
        for (t, o) in [(a, b), (b, a)] {
            let d = sub(t[(i + 1) % 3], t[i]);
            if let Some(at) = hit(o, t[i], d).filter(|at| *at <= 1.0) {
                let p = add(t[i], mul(d, at));
                take(p, p);
            }
        }
    }
    best
}

struct Node {
    bounds: Bounds,
    /// A leaf's first triangle, or where the second child is (the first follows its parent).
    at: u32,
    /// Triangles in a leaf; 0 for a branch.
    n: u32,
}

/// Triangles in a tree of boxes.
pub(crate) struct Tree {
    nodes: Vec<Node>,
    pub tris: Vec<Tri>,
}

impl Tree {
    pub fn new(tris: Vec<Tri>) -> Tree {
        let centers: Vec<P> = tris.iter().map(|t| mul(add(add(t[0], t[1]), t[2]), 1.0 / 3.0)).collect();
        let mut order: Vec<u32> = (0..tris.len() as u32).collect();
        let mut nodes = Vec::with_capacity(tris.len() / 2 + 1);
        if !tris.is_empty() {
            Self::split(&tris, &centers, &mut order, 0, &mut nodes);
        }
        Tree { nodes, tris: order.iter().map(|i| tris[*i as usize]).collect() }
    }

    fn split(tris: &[Tri], centers: &[P], order: &mut [u32], start: usize, nodes: &mut Vec<Node>) {
        let mut bounds = Bounds::EMPTY;
        order.iter().for_each(|i| tris[*i as usize].iter().for_each(|p| bounds.grow(*p)));
        let me = nodes.len();
        nodes.push(Node { bounds, at: start as u32, n: order.len() as u32 });
        if order.len() <= 4 {
            return;
        }
        let spread = Bounds::of(order.iter().map(|i| centers[*i as usize])).size();
        let axis = (0..3).max_by(|a, b| spread[*a].total_cmp(&spread[*b])).unwrap_or(0);
        // Halves by count: the depth stays small whatever the file holds.
        let mid = order.len() / 2;
        order.select_nth_unstable_by(mid, |a, b| centers[*a as usize][axis].total_cmp(&centers[*b as usize][axis]));
        let (left, right) = order.split_at_mut(mid);
        nodes[me].n = 0;
        Self::split(tris, centers, left, start, nodes);
        nodes[me].at = nodes.len() as u32;
        Self::split(tris, centers, right, start + mid, nodes);
    }

    pub fn bounds(&self) -> Bounds {
        self.nodes.first().map_or(Bounds::EMPTY, |n| n.bounds)
    }

    /// The surface point nearest to `p`, how far it is, and its triangle.
    pub fn nearest(&self, p: P) -> Option<(f64, P, usize)> {
        let mut best: Option<(f64, P, usize)> = None;
        let mut open = vec![0usize];
        while let Some(i) = open.pop() {
            let node = self.nodes.get(i)?;
            if best.is_some_and(|b| node.bounds.away(p) >= b.0) {
                continue;
            }
            if node.n > 0 {
                for k in node.at as usize..(node.at + node.n) as usize {
                    let q = nearest_on(&self.tris[k], p);
                    let d = len(sub(p, q));
                    if best.is_none_or(|b| d < b.0) {
                        best = Some((d, q, k));
                    }
                }
            } else {
                let (l, r) = (i + 1, node.at as usize);
                let near_left = self.nodes[l].bounds.away(p) <= self.nodes[r].bounds.away(p);
                open.extend(if near_left { [r, l] } else { [l, r] });
            }
        }
        best
    }

    /// Every place a ray goes through.
    pub fn hits(&self, o: P, d: P, mut each: impl FnMut(f64, usize)) {
        let mut open = vec![0usize];
        while let Some(i) = open.pop() {
            let Some(node) = self.nodes.get(i) else { return };
            let (mut from, mut to) = (0.0f64, f64::INFINITY);
            for k in 0..3 {
                if d[k] == 0.0 {
                    if o[k] < node.bounds.min[k] || o[k] > node.bounds.max[k] {
                        to = -1.0;
                    }
                    continue;
                }
                let (a, b) = ((node.bounds.min[k] - o[k]) / d[k], (node.bounds.max[k] - o[k]) / d[k]);
                from = from.max(a.min(b));
                to = to.min(a.max(b));
            }
            if from > to * (1.0 + 1e-12) + 1e-300 {
                continue;
            }
            if node.n > 0 {
                for k in node.at as usize..(node.at + node.n) as usize {
                    if let Some(at) = hit(&self.tris[k], o, d) {
                        each(at, k);
                    }
                }
            } else {
                open.extend([i + 1, node.at as usize]);
            }
        }
    }

    /// Enclosed on every side: six rays, none along an axis, all leave
    /// through an odd number of walls.
    pub fn encloses(&self, p: P) -> bool {
        if self.bounds().away(p) > 0.0 {
            return false;
        }
        [[1.0, 0.0137, 0.0219], [0.0173, 1.0, 0.0111], [0.0231, 0.0157, 1.0]].iter().all(|d| {
            [*d, mul(*d, -1.0)].iter().all(|d| {
                let mut n = 0;
                self.hits(p, *d, |_, _| n += 1);
                n % 2 == 1
            })
        })
    }

    /// The nearest points of two surfaces, if nearer than `within`; stops at
    /// the first contact. `steps` bounds the work.
    pub fn between(&self, other: &Tree, within: f64, enough: f64, steps: &mut u64) -> Option<(f64, P, P)> {
        let mut best: Option<(f64, P, P)> = None;
        let mut open = vec![(0usize, 0usize)];
        while let Some((i, j)) = open.pop() {
            let (a, b) = (self.nodes.get(i)?, other.nodes.get(j)?);
            let bound = best.map_or(within, |b| b.0);
            if a.bounds.gap(&b.bounds) > bound || *steps == 0 {
                continue;
            }
            *steps -= 1;
            match (a.n > 0, b.n > 0) {
                (true, true) => {
                    for k in a.at as usize..(a.at + a.n) as usize {
                        for m in b.at as usize..(b.at + b.n) as usize {
                            let found = between(&self.tris[k], &other.tris[m]);
                            if found.0 <= best.map_or(within, |b| b.0) {
                                best = Some(found);
                                if found.0 <= enough {
                                    return best;
                                }
                            }
                        }
                    }
                }
                (a_leaf, b_leaf) => {
                    let split_a = b_leaf || (!a_leaf && a.bounds.diagonal() > b.bounds.diagonal());
                    let mut two = if split_a { [(i + 1, j), (a.at as usize, j)] } else { [(i, j + 1), (i, b.at as usize)] };
                    let gap = |p: &(usize, usize)| self.nodes[p.0].bounds.gap(&other.nodes[p.1].bounds);
                    if gap(&two[0]) < gap(&two[1]) {
                        two.swap(0, 1);
                    }
                    open.extend(two);
                }
            }
        }
        best
    }

    /// Triangle pairs whose boxes come within `tol` of each other.
    pub fn pairs(&self, other: &Tree, tol: f64, steps: &mut u64, mut each: impl FnMut(&Tri, &Tri)) {
        let mut open = vec![(0usize, 0usize)];
        while let Some((i, j)) = open.pop() {
            let (Some(a), Some(b)) = (self.nodes.get(i), other.nodes.get(j)) else { return };
            if a.bounds.gap(&b.bounds) > tol || *steps == 0 {
                continue;
            }
            *steps -= 1;
            if a.n > 0 && b.n > 0 {
                for k in a.at as usize..(a.at + a.n) as usize {
                    for m in b.at as usize..(b.at + b.n) as usize {
                        each(&self.tris[k], &other.tris[m]);
                    }
                }
            } else if b.n > 0 || (a.n == 0 && a.bounds.diagonal() > b.bounds.diagonal()) {
                open.extend([(i + 1, j), (a.at as usize, j)]);
            } else {
                open.extend([(i, j + 1), (i, b.at as usize)]);
            }
        }
    }
}

/// The area two triangles share when they lie in one plane, and whether they
/// look to the same side.
pub(crate) fn shared_area(a: &Tri, b: &Tri, tol: f64) -> Option<(f64, bool)> {
    let (na, nb) = (normal(a), normal(b));
    let (la, lb) = (len(na), len(nb));
    if la <= 0.0 || lb <= 0.0 {
        return None;
    }
    let facing = dot(na, nb) / (la * lb);
    let n = mul(na, 1.0 / la);
    if facing.abs() < 0.9999 || b.iter().any(|p| dot(sub(*p, a[0]), n).abs() > tol) {
        return None;
    }
    let u = unit(sub(a[1], a[0]));
    let v = cross(n, u);
    let flat = |p: &P| (dot(sub(*p, a[0]), u), dot(sub(*p, a[0]), v));
    let clip: Vec<(f64, f64)> = a.iter().map(flat).collect();
    let mut poly: Vec<(f64, f64)> = b.iter().map(flat).collect();
    for i in 0..3 {
        let (p, q) = (clip[i], clip[(i + 1) % 3]);
        let side = |r: (f64, f64)| (q.0 - p.0) * (r.1 - p.1) - (q.1 - p.1) * (r.0 - p.0);
        let mut next = Vec::with_capacity(poly.len() + 1);
        for k in 0..poly.len() {
            let (r, s) = (poly[k], poly[(k + 1) % poly.len()]);
            let (dr, ds) = (side(r), side(s));
            if dr >= 0.0 {
                next.push(r);
            }
            if (dr > 0.0 && ds < 0.0) || (dr < 0.0 && ds > 0.0) {
                let t = dr / (dr - ds);
                next.push((r.0 + (s.0 - r.0) * t, r.1 + (s.1 - r.1) * t));
            }
        }
        poly = next;
        if poly.len() < 3 {
            return None;
        }
    }
    let area = (0..poly.len()).map(|k| poly[k].0 * poly[(k + 1) % poly.len()].1 - poly[(k + 1) % poly.len()].0 * poly[k].1).sum::<f64>().abs() / 2.0;
    (area > 0.0).then_some((area, facing > 0.0))
}

/// Points spread evenly over a surface, always the same ones, each with its triangle.
pub(crate) fn spread(tris: &[Tri], n: usize) -> Vec<(P, u32)> {
    let areas: Vec<f64> = tris.iter().map(|t| len(normal(t))).collect();
    let all: f64 = areas.iter().sum();
    if !(all > 0.0) || !all.is_finite() {
        return tris.iter().take(n).enumerate().map(|(i, t)| (t[0], i as u32)).collect();
    }
    let (mut out, mut sum, mut k) = (Vec::with_capacity(n), 0.0, 0usize);
    for (i, area) in areas.iter().enumerate() {
        sum += area;
        while k < n && (k as f64 + 0.5) / n as f64 * all <= sum {
            // Two low-discrepancy numbers, folded into the triangle.
            let (mut u, mut v) = ((k as f64 * 0.754877666).fract(), (k as f64 * 0.569840291).fract());
            if u + v > 1.0 {
                (u, v) = (1.0 - u, 1.0 - v);
            }
            let t = &tris[i];
            out.push((add(t[0], add(mul(sub(t[1], t[0]), u), mul(sub(t[2], t[0]), v))), i as u32));
            k += 1;
        }
    }
    out
}

/// Sets that grow together, each member knowing whether it is turned
/// relative to its set.
pub(crate) struct Groups {
    up: Vec<u32>,
    turned: Vec<bool>,
}

impl Groups {
    pub fn new(n: usize) -> Groups {
        Groups { up: (0..n as u32).collect(), turned: vec![false; n] }
    }
    pub fn root(&mut self, i: usize) -> (usize, bool) {
        let (mut at, mut turned) = (i, false);
        while self.up[at] as usize != at {
            turned ^= self.turned[at];
            at = self.up[at] as usize;
        }
        // Shorten the way for next time.
        let (root, mut walk, mut rest) = (at, i, turned);
        while self.up[walk] as usize != walk {
            let (next, own) = (self.up[walk] as usize, self.turned[walk]);
            self.up[walk] = root as u32;
            self.turned[walk] = rest;
            rest ^= own;
            walk = next;
        }
        (root, turned)
    }
    pub fn join(&mut self, a: usize, b: usize, turned: bool) {
        let ((ra, ta), (rb, tb)) = (self.root(a), self.root(b));
        if ra != rb {
            let (low, high) = (ra.min(rb), ra.max(rb));
            self.up[high] = low as u32;
            self.turned[high] = ta ^ tb ^ turned;
        }
    }
}
