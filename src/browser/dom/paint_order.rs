//! Paint-order occlusion (spec E §7.2; browser-use
//! `dom/serializer/paint_order.py`).

use super::filter::{SimpIdx, SimplifiedTree};
use super::py;
use super::tree::{DomTree, NodeIdx};
use std::collections::{BTreeMap, HashMap};

/// browser-use `Rect`: closed, axis-aligned.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x1: f64,
    pub y1: f64,
    pub x2: f64,
    pub y2: f64,
}

impl Rect {
    pub fn new(x1: f64, y1: f64, x2: f64, y2: f64) -> Self {
        Rect { x1, y1, x2, y2 }
    }
    pub fn area(&self) -> f64 {
        (self.x2 - self.x1) * (self.y2 - self.y1)
    }
    pub fn intersects(&self, o: &Rect) -> bool {
        !(self.x2 <= o.x1 || o.x2 <= self.x1 || self.y2 <= o.y1 || o.y2 <= self.y1)
    }
    pub fn contains(&self, o: &Rect) -> bool {
        self.x1 <= o.x1 && self.y1 <= o.y1 && self.x2 >= o.x2 && self.y2 >= o.y2
    }
}

/// browser-use `RectUnionPure`: a disjoint set of rectangles.
#[derive(Debug, Clone, Default)]
pub struct RectUnionPure {
    rects: Vec<Rect>,
}

impl RectUnionPure {
    /// browser-use `RectUnionPure._MAX_RECTS`.
    pub const MAX_RECTS: usize = 5000;

    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.rects.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rects.is_empty()
    }

    /// `a \ b` as up to four pieces (bottom, top, left, right).
    fn split_diff(a: &Rect, b: &Rect) -> Vec<Rect> {
        let mut parts = Vec::with_capacity(4);
        if a.y1 < b.y1 {
            parts.push(Rect::new(a.x1, a.y1, a.x2, b.y1));
        }
        if b.y2 < a.y2 {
            parts.push(Rect::new(a.x1, b.y2, a.x2, a.y2));
        }
        let y_lo = a.y1.max(b.y1);
        let y_hi = a.y2.min(b.y2);
        if a.x1 < b.x1 {
            parts.push(Rect::new(a.x1, y_lo, b.x1, y_hi));
        }
        if b.x2 < a.x2 {
            parts.push(Rect::new(b.x2, y_lo, a.x2, y_hi));
        }
        parts
    }

    /// True iff `r` is fully covered by the union.
    pub fn contains(&self, r: &Rect) -> bool {
        if self.rects.is_empty() {
            return false;
        }
        let mut stack = vec![*r];
        for s in &self.rects {
            let mut next = Vec::new();
            for piece in &stack {
                if s.contains(piece) {
                    continue;
                }
                if piece.intersects(s) {
                    next.extend(Self::split_diff(piece, s));
                } else {
                    next.push(*piece);
                }
            }
            if next.is_empty() {
                return true;
            }
            stack = next;
        }
        false
    }

    /// Insert `r` unless covered; true if the union grew.
    pub fn add(&mut self, r: Rect) -> bool {
        if self.rects.len() >= Self::MAX_RECTS {
            return false;
        }
        if self.contains(&r) {
            return false;
        }
        let mut pending = vec![r];
        for s in &self.rects {
            let mut next = Vec::new();
            for piece in &pending {
                if piece.intersects(s) {
                    next.extend(Self::split_diff(piece, s));
                } else {
                    next.push(*piece);
                }
            }
            pending = next;
        }
        self.rects.extend(pending);
        true
    }
}

/// The occlusion context of a node: its session and the frame id of the
/// nearest enclosing iframe/frame element.
type Context = (String, Option<String>);

/// pyris: browser-use `PaintOrderRemover._document_context`.
fn document_context(tree: &DomTree, original: NodeIdx) -> Context {
    let n = tree.node(original);
    let session = py_str_opt(n.session_id.as_deref());
    let mut parent = n.parent;
    while let Some(p) = parent {
        let pn = tree.node(p);
        if pn.tag == "iframe" || pn.tag == "frame" {
            return (session, pn.frame_id.clone());
        }
        parent = pn.parent;
    }
    (session, None)
}

/// `str(x)` of an optional string (`'None'` for None).
fn py_str_opt(s: Option<&str>) -> String {
    s.map(str::to_string).unwrap_or_else(|| "None".into())
}

/// pyris: browser-use `PaintOrderRemover(root).calculate_paint_order()`:
/// marks `ignored_by_paint_order` on nodes fully covered by opaque content
/// painted above them (per document context).
pub fn calculate_paint_order(tree: &DomTree, simp: &mut SimplifiedTree) {
    let Some(root) = simp.root else {
        return;
    };
    let mut all: Vec<SimpIdx> = Vec::new();
    let mut stack = vec![root];
    while let Some(s) = stack.pop() {
        let snap = tree.node(simp.nodes[s].original).snapshot.as_ref();
        if snap.is_some_and(|sn| sn.paint_order.is_some() && sn.bounds.is_some()) {
            all.push(s);
        }
        stack.extend(simp.nodes[s].children.iter().rev().copied());
    }
    let mut grouped: BTreeMap<i64, Vec<SimpIdx>> = BTreeMap::new();
    for s in all {
        let po = tree
            .node(simp.nodes[s].original)
            .snapshot
            .as_ref()
            .and_then(|sn| sn.paint_order)
            .unwrap_or(0);
        grouped.entry(po).or_default().push(s);
    }
    let mut unions: HashMap<Context, RectUnionPure> = HashMap::new();
    for (_, nodes) in grouped.iter().rev() {
        let mut to_add: Vec<(Context, Vec<Rect>)> = Vec::new();
        for &s in nodes {
            let original = simp.nodes[s].original;
            let Some(snap) = tree.node(original).snapshot.as_ref() else {
                continue;
            };
            let Some(b) = snap.bounds else {
                continue;
            };
            let rect = Rect::new(b.x, b.y, b.x + b.width, b.y + b.height);
            let ctx = document_context(tree, original);
            if unions.entry(ctx.clone()).or_default().contains(&rect) {
                simp.nodes[s].ignored_by_paint_order = true;
            }
            if let Some(styles) = snap.computed_styles.as_ref().filter(|s| !s.is_empty()) {
                let transparent = styles
                    .get("background-color")
                    .map(String::as_str)
                    .unwrap_or("rgba(0, 0, 0, 0)")
                    == "rgba(0, 0, 0, 0)";
                let faint = py::float(styles.get("opacity").map(String::as_str).unwrap_or("1"))
                    .is_some_and(|o| o < 0.8);
                if transparent || faint {
                    continue;
                }
            }
            match to_add.iter_mut().find(|(c, _)| *c == ctx) {
                Some((_, rects)) => rects.push(rect),
                None => to_add.push((ctx, vec![rect])),
            }
        }
        for (ctx, rects) in to_add {
            let u = unions.entry(ctx).or_default();
            for r in rects {
                u.add(r);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn union_contains_after_split() {
        let mut u = RectUnionPure::new();
        assert!(!u.contains(&Rect::new(0.0, 0.0, 1.0, 1.0)));
        assert!(u.add(Rect::new(0.0, 0.0, 10.0, 10.0)));
        assert!(u.add(Rect::new(5.0, 0.0, 20.0, 10.0)));
        // The second rect was split: only its uncovered part was stored.
        assert_eq!(u.len(), 2);
        assert!(u.contains(&Rect::new(2.0, 2.0, 18.0, 8.0)));
        assert!(!u.contains(&Rect::new(2.0, 2.0, 21.0, 8.0)));
        assert!(!u.add(Rect::new(1.0, 1.0, 2.0, 2.0)));
        // Touching edges do not intersect (closed rects, strict test).
        assert!(!Rect::new(0.0, 0.0, 1.0, 1.0).intersects(&Rect::new(1.0, 0.0, 2.0, 1.0)));
    }

    #[test]
    fn split_diff_order() {
        let a = Rect::new(0.0, 0.0, 10.0, 10.0);
        let b = Rect::new(2.0, 3.0, 5.0, 6.0);
        let parts = RectUnionPure::split_diff(&a, &b);
        assert_eq!(
            parts,
            vec![
                Rect::new(0.0, 0.0, 10.0, 3.0),
                Rect::new(0.0, 6.0, 10.0, 10.0),
                Rect::new(0.0, 3.0, 2.0, 6.0),
                Rect::new(5.0, 3.0, 10.0, 6.0),
            ]
        );
    }
}
