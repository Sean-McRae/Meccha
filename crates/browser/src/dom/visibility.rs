//! `is_element_visible_according_to_all_parents` (browser-use
//! `DomService.is_element_visible_according_to_all_parents`).

use super::py;
use super::snapshot::DomRect;
use super::tree::{DomTree, NodeIdx, ELEMENT_NODE};

/// browser-use `DomService.is_element_visible_according_to_all_parents(node,
/// html_frames, viewport_threshold)`: CSS-visible, laid out, and inside
/// every enclosing frame viewport (vertically extended by the threshold).
/// Only `<html>` viewports clip; an inner `overflow:auto` box does not.
pub fn is_element_visible_according_to_all_parents(
    tree: &DomTree,
    node: NodeIdx,
    html_frames: &[NodeIdx],
    viewport_threshold: Option<f64>,
) -> bool {
    let n = tree.node(node);
    let Some(snap) = &n.snapshot else {
        return false;
    };
    let display = snap.style("display").unwrap_or("").to_lowercase();
    let visibility = snap.style("visibility").unwrap_or("").to_lowercase();
    if display == "none" || visibility == "hidden" {
        return false;
    }
    if let Some(o) = py::float(snap.style("opacity").unwrap_or("1")) {
        if o <= 0.0 {
            return false;
        }
    }
    let Some(b) = snap.bounds else {
        return false;
    };
    let mut cur = DomRect::new(b.x, b.y, b.width, b.height);
    let Some(threshold) = viewport_threshold else {
        return true;
    };
    for &frame in html_frames.iter().rev() {
        if frame == node {
            continue;
        }
        let f = tree.node(frame);
        let Some(fs) = &f.snapshot else {
            continue;
        };
        if f.node_type == ELEMENT_NODE {
            let upper = f.node_name.to_uppercase();
            if upper == "IFRAME" || upper == "FRAME" {
                if let Some(fb) = fs.bounds {
                    cur.x += fb.x;
                    cur.y += fb.y;
                }
            }
            if f.node_name == "HTML" {
                if let (Some(sr), Some(cr)) = (fs.scroll_rects, fs.client_rects) {
                    let adjusted_x = cur.x - sr.x;
                    let adjusted_y = cur.y - sr.y;
                    let intersects = adjusted_x < cr.width
                        && adjusted_x + cur.width > 0.0
                        && adjusted_y < cr.height + threshold
                        && adjusted_y + cur.height > 0.0 - threshold;
                    if !intersects {
                        return false;
                    }
                    cur.x -= sr.x;
                    cur.y -= sr.y;
                }
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::snapshot::SnapshotNode;
    use crate::dom::tree::DomNode;
    use indexmap::IndexMap;

    fn node(name: &str, snap: SnapshotNode) -> DomNode {
        DomNode {
            node_type: ELEMENT_NODE,
            node_name: name.into(),
            tag: name.to_lowercase(),
            snapshot: Some(snap),
            ..DomNode::default()
        }
    }

    fn styles(pairs: &[(&str, &str)]) -> Option<IndexMap<String, String>> {
        Some(pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect())
    }

    #[test]
    fn viewport_threshold_is_vertical_only_and_strict() {
        let html = node(
            "HTML",
            SnapshotNode {
                bounds: Some(DomRect::new(0.0, 0.0, 1280.0, 5000.0)),
                client_rects: Some(DomRect::new(0.0, 0.0, 1280.0, 800.0)),
                scroll_rects: Some(DomRect::new(0.0, 0.0, 1280.0, 5000.0)),
                ..SnapshotNode::default()
            },
        );
        let at = |x: f64, y: f64, w: f64| {
            node(
                "DIV",
                SnapshotNode {
                    bounds: Some(DomRect::new(x, y, w, 10.0)),
                    computed_styles: styles(&[("display", "block"), ("opacity", "1")]),
                    ..SnapshotNode::default()
                },
            )
        };
        let mut t = DomTree {
            list_disabled: false,
            unread: Vec::new(),
            nodes: vec![html, at(10.0, 1700.0, 10.0), at(10.0, 1900.0, 10.0), at(1300.0, 10.0, 10.0), at(0.0, 10.0, 0.0)],
            root: Some(0),
        };
        let frames = [0];
        assert!(is_element_visible_according_to_all_parents(&t, 1, &frames, Some(1000.0)));
        assert!(!is_element_visible_according_to_all_parents(&t, 2, &frames, Some(1000.0)));
        assert!(!is_element_visible_according_to_all_parents(&t, 3, &frames, Some(1000.0)));
        assert!(!is_element_visible_according_to_all_parents(&t, 4, &frames, Some(1000.0)));
        // The html node itself is skipped in its own frame list.
        assert!(is_element_visible_according_to_all_parents(&t, 0, &frames, Some(1000.0)));
        t.nodes[1].snapshot.as_mut().unwrap().computed_styles = styles(&[("opacity", "0")]);
        assert!(!is_element_visible_according_to_all_parents(&t, 1, &frames, Some(1000.0)));
        t.nodes[1].snapshot.as_mut().unwrap().computed_styles = styles(&[("visibility", "HIDDEN")]);
        assert!(!is_element_visible_according_to_all_parents(&t, 1, &frames, Some(1000.0)));
    }
}
