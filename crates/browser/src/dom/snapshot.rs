//! `build_snapshot_lookup(snapshot, dpr)` -> backend node id -> SnapshotNode
//! (browser-use `dom/enhanced_snapshot.py`).

use indexmap::IndexMap;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// browser-use `REQUIRED_COMPUTED_STYLES` (order matters: the
/// snapshot's style indices are aligned with it).
pub const REQUIRED_COMPUTED_STYLES: [&str; 10] = [
    "display",
    "visibility",
    "opacity",
    "overflow",
    "overflow-x",
    "overflow-y",
    "cursor",
    "pointer-events",
    "position",
    "background-color",
];

/// browser-use `DOMRect`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct DomRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl DomRect {
    pub fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        DomRect {
            x,
            y,
            width,
            height,
        }
    }

    pub fn as_array(&self) -> [f64; 4] {
        [self.x, self.y, self.width, self.height]
    }
}

/// browser-use `EnhancedSnapshotNode`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SnapshotNode {
    pub is_clickable: Option<bool>,
    pub cursor_style: Option<String>,
    /// Document coordinates of the node's own frame, divided by the dpr.
    pub bounds: Option<DomRect>,
    /// Not dpr-scaled.
    pub client_rects: Option<DomRect>,
    /// scrollLeft, scrollTop, scrollWidth, scrollHeight. Not dpr-scaled.
    pub scroll_rects: Option<DomRect>,
    /// `None` when the layout had no styles (an empty dict becomes None).
    pub computed_styles: Option<IndexMap<String, String>>,
    pub paint_order: Option<i64>,
    pub stacking_contexts: Option<i64>,
    pub input_value: Option<String>,
    pub input_checked: Option<bool>,
}

impl SnapshotNode {
    /// `computed_styles.get(name)`.
    pub fn style(&self, name: &str) -> Option<&str> {
        self.computed_styles
            .as_ref()
            .and_then(|s| s.get(name))
            .map(String::as_str)
    }
}

fn ints(v: Option<&Value>) -> Vec<i64> {
    v.and_then(Value::as_array)
        .map(|a| a.iter().map(|x| x.as_i64().unwrap_or(-1)).collect())
        .unwrap_or_default()
}

fn rect_of(v: &Value, scale: f64) -> Option<DomRect> {
    let a = v.as_array()?;
    if a.len() < 4 {
        return None;
    }
    let n = |i: usize| a[i].as_f64().unwrap_or(0.0) / scale;
    Some(DomRect::new(n(0), n(1), n(2), n(3)))
}

fn string_at(strings: &[Value], idx: i64) -> Option<&str> {
    if idx < 0 {
        return None;
    }
    strings.get(idx as usize).and_then(Value::as_str)
}

/// browser-use `_parse_computed_styles`.
fn parse_computed_styles(strings: &[Value], style_indices: &Value) -> IndexMap<String, String> {
    let mut styles = IndexMap::new();
    for (i, idx) in style_indices.as_array().into_iter().flatten().enumerate() {
        if i >= REQUIRED_COMPUTED_STYLES.len() {
            break;
        }
        if let Some(s) = idx.as_i64().and_then(|n| string_at(strings, n)) {
            styles.insert(REQUIRED_COMPUTED_STYLES[i].to_string(), s.to_string());
        }
    }
    styles
}

/// browser-use `_is_sensitive_input`: password/file/hidden inputs and
/// payment or one-time-code autocomplete fields keep their live value out.
fn is_sensitive_input(strings: &[Value], nodes: &Value, snapshot_index: usize) -> bool {
    let Some(lists) = nodes.get("attributes").and_then(Value::as_array) else {
        return false;
    };
    let Some(indices) = lists.get(snapshot_index).and_then(Value::as_array) else {
        return false;
    };
    for pair in indices.chunks(2) {
        if pair.len() < 2 {
            break;
        }
        let (Some(name), Some(value)) = (
            pair[0].as_i64().and_then(|i| string_at(strings, i)),
            pair[1].as_i64().and_then(|i| string_at(strings, i)),
        ) else {
            continue;
        };
        let name = name.to_lowercase();
        let value = value.to_lowercase();
        if name == "type" && matches!(value.as_str(), "password" | "file" | "hidden") {
            return true;
        }
        let password = crate::input::secret::is_secret(None, Some(&value));
        if name == "autocomplete" && (value.starts_with("cc-") || value.starts_with("one-time-code") || password) {
            return true;
        }
    }
    false
}

/// browser-use `build_snapshot_lookup(snapshot, device_pixel_ratio)`:
/// one entry per backend node id over every snapshot document (a later
/// document wins a duplicate id).
pub fn build_snapshot_lookup(snapshot: &Value, device_pixel_ratio: f64) -> HashMap<i64, SnapshotNode> {
    let mut lookup = HashMap::new();
    let Some(documents) = snapshot.get("documents").and_then(Value::as_array) else {
        return lookup;
    };
    let empty = Vec::new();
    let strings = snapshot
        .get("strings")
        .and_then(Value::as_array)
        .unwrap_or(&empty);
    for document in documents {
        let nodes = document.get("nodes").unwrap_or(&Value::Null);
        let layout = document.get("layout").unwrap_or(&Value::Null);

        // backend id -> snapshot index, in order (dict assignment: last wins).
        let mut backend_to_index: IndexMap<i64, usize> = IndexMap::new();
        for (i, b) in ints(nodes.get("backendNodeId")).into_iter().enumerate() {
            backend_to_index.insert(b, i);
        }

        // snapshot index -> layout index, first occurrence only.
        let mut layout_index_map: HashMap<i64, usize> = HashMap::new();
        for (j, node_index) in ints(layout.get("nodeIndex")).into_iter().enumerate() {
            layout_index_map.entry(node_index).or_insert(j);
        }

        let clickable = nodes.get("isClickable");
        let clickable_set: HashSet<i64> = clickable
            .map(|c| ints(c.get("index")).into_iter().collect())
            .unwrap_or_default();

        let mut input_value_by_index: HashMap<usize, String> = HashMap::new();
        for key in ["inputValue", "textValue"] {
            let Some(rare) = nodes.get(key).filter(|r| crate::pyfmt::truthy(r)) else {
                continue;
            };
            let idxs = ints(rare.get("index"));
            let vals = ints(rare.get("value"));
            for (idx, si) in idxs.into_iter().zip(vals) {
                if idx < 0 {
                    continue;
                }
                if let Some(s) = string_at(strings, si) {
                    if !is_sensitive_input(strings, nodes, idx as usize) {
                        input_value_by_index.insert(idx as usize, s.to_string());
                    }
                }
            }
        }
        let checked = nodes.get("inputChecked");
        let checked_set: HashSet<i64> = checked
            .map(|c| ints(c.get("index")).into_iter().collect())
            .unwrap_or_default();

        let bounds = layout.get("bounds").and_then(Value::as_array).unwrap_or(&empty);
        let styles = layout.get("styles").and_then(Value::as_array).unwrap_or(&empty);
        let paint_orders = layout.get("paintOrders").and_then(Value::as_array).unwrap_or(&empty);
        let client_rects = layout.get("clientRects").and_then(Value::as_array).unwrap_or(&empty);
        let scroll_rects = layout.get("scrollRects").and_then(Value::as_array).unwrap_or(&empty);
        let stacking = layout
            .get("stackingContexts")
            .and_then(|s| s.get("index"))
            .and_then(Value::as_array)
            .unwrap_or(&empty);

        for (&backend_node_id, &snapshot_index) in &backend_to_index {
            let mut node = SnapshotNode {
                is_clickable: clickable.map(|_| clickable_set.contains(&(snapshot_index as i64))),
                input_value: input_value_by_index.get(&snapshot_index).cloned(),
                input_checked: checked.map(|_| checked_set.contains(&(snapshot_index as i64))),
                ..SnapshotNode::default()
            };
            if let Some(&l) = layout_index_map.get(&(snapshot_index as i64)) {
                if l < bounds.len() {
                    node.bounds = rect_of(&bounds[l], device_pixel_ratio);
                    if l < styles.len() {
                        let parsed = parse_computed_styles(strings, &styles[l]);
                        node.cursor_style = parsed.get("cursor").cloned();
                        if !parsed.is_empty() {
                            node.computed_styles = Some(parsed);
                        }
                    }
                    if l < paint_orders.len() {
                        node.paint_order = paint_orders[l].as_i64();
                    }
                    if l < client_rects.len() {
                        node.client_rects = rect_of(&client_rects[l], 1.0);
                    }
                    if l < scroll_rects.len() {
                        node.scroll_rects = rect_of(&scroll_rects[l], 1.0);
                    }
                    if l < stacking.len() {
                        node.stacking_contexts = stacking[l].as_i64();
                    }
                }
            }
            lookup.insert(backend_node_id, node);
        }
    }
    lookup
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn lookup_scales_bounds_only_and_parses_styles() {
        let snap = json!({
            "strings": ["block", "visible", "1", "pointer", "secret", "type", "password", "typed"],
            "documents": [{
                "nodes": {
                    "backendNodeId": [10, 11, 12],
                    "attributes": [[], [5, 6], []],
                    "isClickable": {"index": [0]},
                    "inputValue": {"index": [1, 2], "value": [4, 7]},
                    "inputChecked": {"index": [2]}
                },
                "layout": {
                    "nodeIndex": [0, 2, 0],
                    "bounds": [[10, 20, 30, 40], [1, 2, 3, 4], [9, 9, 9, 9]],
                    "styles": [[0, 1, 2, -1, -1, -1, 3], []],
                    "paintOrders": [5, 6],
                    "clientRects": [[0, 0, 15, 15], []],
                    "scrollRects": [[1, 2, 100, 200], [0, 0, 0, 0]]
                }
            }]
        });
        let l = build_snapshot_lookup(&snap, 2.0);
        let a = &l[&10];
        assert_eq!(a.bounds, Some(DomRect::new(5.0, 10.0, 15.0, 20.0)));
        assert_eq!(a.client_rects, Some(DomRect::new(0.0, 0.0, 15.0, 15.0)));
        assert_eq!(a.scroll_rects, Some(DomRect::new(1.0, 2.0, 100.0, 200.0)));
        assert_eq!(a.cursor_style.as_deref(), Some("pointer"));
        assert_eq!(a.style("display"), Some("block"));
        assert_eq!(a.paint_order, Some(5));
        assert_eq!(a.is_clickable, Some(true));
        assert_eq!(a.input_checked, Some(false));
        // No layout row: everything layout-derived stays None.
        let b = &l[&11];
        assert_eq!(b.bounds, None);
        assert_eq!(b.computed_styles, None);
        // Password value is kept out.
        assert_eq!(b.input_value, None);
        let c = &l[&12];
        assert_eq!(c.input_value.as_deref(), Some("typed"));
        assert_eq!(c.input_checked, Some(true));
        // Empty styles list -> None; empty client rect -> None.
        assert_eq!(c.computed_styles, None);
        assert_eq!(c.client_rects, None);
        assert_eq!(c.scroll_rects, Some(DomRect::new(0.0, 0.0, 0.0, 0.0)));
    }
}
