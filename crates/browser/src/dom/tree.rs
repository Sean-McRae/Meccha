//! The enhanced DOM tree (§5, §9.1-§9.3, §9.5, §9.6; browser-use
//! `DomService.get_dom_tree` and `EnhancedDOMTreeNode`).
//!
//! The tree is an arena ([`DomTree`]) of [`DomNode`]s addressed by
//! [`NodeIdx`]; parent, children, shadow roots and content documents are
//! indices, so one tree can hold the page and every cross-origin iframe the
//! fan-out recursed into.

use super::clickable::is_interactive;
use super::collect::{get_all_frames, get_all_trees, FrameInfo};
use super::py;
use super::snapshot::{build_snapshot_lookup, DomRect, SnapshotNode};
use super::visibility::is_element_visible_according_to_all_parents;
use crate::pyfmt;
use crate::session::BrowserInstance;
use futures_util::future::BoxFuture;
use indexmap::{IndexMap, IndexSet};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

pub type NodeIdx = usize;

/// `NodeType` values.
pub const ELEMENT_NODE: i64 = 1;
pub const TEXT_NODE: i64 = 3;
pub const DOCUMENT_NODE: i64 = 9;
pub const DOCUMENT_TYPE_NODE: i64 = 10;
pub const DOCUMENT_FRAGMENT_NODE: i64 = 11;

/// browser-use `EnhancedAXProperty` (`value` is `Value::Null` for None).
#[derive(Debug, Clone, PartialEq)]
pub struct AxProperty {
    pub name: String,
    pub value: Value,
}

/// browser-use `EnhancedAXNode`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AxNode {
    pub ax_node_id: String,
    pub ignored: bool,
    pub role: Option<String>,
    pub name: Option<String>,
    pub description: Option<String>,
    /// The chosen option of a select, a slider's position, a field's text.
    pub value: Option<String>,
    pub properties: Option<Vec<AxProperty>>,
    pub child_ids: Option<Vec<String>>,
}

impl AxNode {
    /// browser-use `DomService._build_enhanced_ax_node`.
    pub fn from_cdp(ax: &Value) -> AxNode {
        let text_of = |k: &str| -> Option<String> {
            match ax.get(k).and_then(|o| o.get("value")) {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => Some(s.clone()),
                Some(other) => Some(pyfmt::py_str(other)),
            }
        };
        let properties = ax
            .get("properties")
            .and_then(Value::as_array)
            .filter(|a| !a.is_empty())
            .map(|props| {
                props
                    .iter()
                    .filter_map(|p| {
                        Some(AxProperty {
                            name: p.get("name")?.as_str()?.to_string(),
                            value: p
                                .get("value")
                                .and_then(|v| v.get("value"))
                                .cloned()
                                .unwrap_or(Value::Null),
                        })
                    })
                    .collect()
            });
        let child_ids = ax
            .get("childIds")
            .and_then(Value::as_array)
            .filter(|a| !a.is_empty())
            .map(|a| a.iter().map(pyfmt::py_str).collect());
        AxNode {
            ax_node_id: ax.get("nodeId").map(pyfmt::py_str).unwrap_or_default(),
            ignored: ax.get("ignored").and_then(Value::as_bool).unwrap_or(false),
            role: text_of("role"),
            name: text_of("name"),
            description: text_of("description"),
            value: text_of("value"),
            properties,
            child_ids,
        }
    }

    /// The first property called `name`.
    pub fn property(&self, name: &str) -> Option<&Value> {
        self.properties
            .as_ref()?
            .iter()
            .find(|p| p.name == name)
            .map(|p| &p.value)
    }
}

/// A Python number as browser-use stores it (`str()` differs: `0` vs `0.0`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PyNum {
    Int(i64),
    Float(f64),
}

impl PyNum {
    /// `str(x)`.
    pub fn py_str(&self) -> String {
        match self {
            PyNum::Int(i) => i.to_string(),
            PyNum::Float(f) => pyfmt::py_float_str(*f),
        }
    }
    pub fn as_f64(&self) -> f64 {
        match self {
            PyNum::Int(i) => *i as f64,
            PyNum::Float(f) => *f,
        }
    }
}

/// One `hidden_elements_info` entry.
#[derive(Debug, Clone, PartialEq)]
pub struct HiddenElement {
    pub tag: String,
    pub text: String,
    /// `round(y / viewport_height, 1)`, or the int `0` without a height.
    pub pages: PyNum,
}

/// One `_compound_children` dict.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CompoundComponent {
    pub role: String,
    pub name: String,
    pub valuemin: Option<PyNum>,
    pub valuemax: Option<PyNum>,
    pub valuenow: Option<String>,
    pub options_count: Option<usize>,
    pub first_options: Option<Vec<String>>,
    pub format_hint: Option<String>,
}

/// browser-use `EnhancedDOMTreeNode`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DomNode {
    pub node_id: i64,
    pub backend_node_id: i64,
    pub node_type: i64,
    /// CDP case: upper-case for HTML elements, `#text`, `#document`, ...
    pub node_name: String,
    /// `node_name.lower()` (browser-use `tag_name`).
    pub tag: String,
    pub node_value: String,
    /// DOM order, with the live input value/checked override applied.
    pub attributes: IndexMap<String, String>,
    pub is_scrollable: Option<bool>,
    pub is_visible: Option<bool>,
    pub absolute_position: Option<DomRect>,
    pub target_id: String,
    pub frame_id: Option<String>,
    pub session_id: Option<String>,
    pub content_document: Option<NodeIdx>,
    pub shadow_root_type: Option<String>,
    pub shadow_roots: Option<Vec<NodeIdx>>,
    pub parent: Option<NodeIdx>,
    pub children: Option<Vec<NodeIdx>>,
    pub ax_node: Option<AxNode>,
    pub snapshot: Option<SnapshotNode>,
    pub has_js_click_listener: bool,
    pub hidden_elements_info: Vec<HiddenElement>,
    pub has_hidden_content: bool,
    pub compound_children: Vec<CompoundComponent>,
}

impl DomNode {
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attributes.get(name).map(String::as_str)
    }
    /// `attributes.get(name, '')`.
    pub fn attr_or_empty(&self, name: &str) -> &str {
        self.attr(name).unwrap_or("")
    }
    pub fn bounds(&self) -> Option<DomRect> {
        self.snapshot.as_ref().and_then(|s| s.bounds)
    }
    pub fn is_element(&self) -> bool {
        self.node_type == ELEMENT_NODE
    }
    /// `input` with `type == 'file'` (case-sensitive value).
    pub fn is_file_input(&self) -> bool {
        self.tag == "input" && self.attr("type") == Some("file")
    }
}

/// The scroll numbers of `EnhancedDOMTreeNode.scroll_info`, each
/// already `round(x, 1)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScrollInfo {
    pub scrollable_height: f64,
    pub scrollable_width: f64,
    pub visible_height: f64,
    pub visible_width: f64,
    pub vertical_scroll_percentage: f64,
    pub horizontal_scroll_percentage: f64,
    pub pages_above: f64,
    pub pages_below: f64,
    pub total_pages: f64,
}

/// The enhanced tree of one capture.
#[derive(Debug, Clone, Default)]
pub struct DomTree {
    pub nodes: Vec<DomNode>,
    pub root: Option<NodeIdx>,
    /// Disabled controls count as interactive, so they are listed (marked
    /// `disabled`) instead of silently missing ([`DomConfig::list_disabled`]).
    pub list_disabled: bool,
    /// Frames that are on the page and not in this tree: which, and why.
    pub unread: Vec<(String, String)>,
}

/// Python `max(0, x)`: the int 0 unless `x > 0`.
fn max0(x: f64) -> f64 {
    if x > 0.0 {
        x
    } else {
        0.0
    }
}

impl DomTree {
    pub fn node(&self, i: NodeIdx) -> &DomNode {
        &self.nodes[i]
    }

    /// `children_nodes or []`.
    pub fn children(&self, i: NodeIdx) -> &[NodeIdx] {
        self.nodes[i].children.as_deref().unwrap_or(&[])
    }

    /// browser-use `EnhancedDOMTreeNode.children_and_shadow_roots`: light children, then shadow
    /// roots.
    pub fn children_and_shadow_roots(&self, i: NodeIdx) -> Vec<NodeIdx> {
        let n = &self.nodes[i];
        let mut out: Vec<NodeIdx> = n.children.clone().unwrap_or_default();
        if let Some(sr) = &n.shadow_roots {
            out.extend(sr.iter().copied());
        }
        out
    }

    /// browser-use `EnhancedDOMTreeNode.is_actually_scrollable`.
    pub fn is_actually_scrollable(&self, i: NodeIdx) -> bool {
        let n = &self.nodes[i];
        if n.is_scrollable == Some(true) {
            return true;
        }
        let Some(snap) = &n.snapshot else {
            return false;
        };
        if let (Some(sr), Some(cr)) = (snap.scroll_rects, snap.client_rects) {
            let v = sr.height > cr.height + 1.0;
            let h = sr.width > cr.width + 1.0;
            if v || h {
                if let Some(styles) = snap.computed_styles.as_ref().filter(|s| !s.is_empty()) {
                    let overflow = styles.get("overflow").map(|s| s.to_lowercase()).unwrap_or_else(|| "visible".into());
                    let ox = styles.get("overflow-x").map(|s| s.to_lowercase()).unwrap_or_else(|| overflow.clone());
                    let oy = styles.get("overflow-y").map(|s| s.to_lowercase()).unwrap_or_else(|| overflow.clone());
                    let s = ["auto", "scroll", "overlay"];
                    return s.contains(&overflow.as_str()) || s.contains(&ox.as_str()) || s.contains(&oy.as_str());
                }
                return matches!(
                    n.tag.as_str(),
                    "div" | "main" | "section" | "article" | "aside" | "body" | "html"
                );
            }
        }
        false
    }

    /// `is_scrollable or is_actually_scrollable`.
    pub fn is_any_scrollable(&self, i: NodeIdx) -> bool {
        self.nodes[i].is_scrollable == Some(true) || self.is_actually_scrollable(i)
    }

    /// browser-use `EnhancedDOMTreeNode.should_show_scroll_info`.
    pub fn should_show_scroll_info(&self, i: NodeIdx) -> bool {
        let n = &self.nodes[i];
        if n.tag == "iframe" {
            return true;
        }
        if !self.is_any_scrollable(i) {
            return false;
        }
        if n.tag == "body" || n.tag == "html" {
            return true;
        }
        if let Some(p) = n.parent {
            if self.is_any_scrollable(p) {
                return false;
            }
        }
        true
    }

    /// browser-use `EnhancedDOMTreeNode.scroll_info`.
    pub fn scroll_info(&self, i: NodeIdx) -> Option<ScrollInfo> {
        if !self.is_actually_scrollable(i) {
            return None;
        }
        let snap = self.nodes[i].snapshot.as_ref()?;
        let (sr, cr) = (snap.scroll_rects?, snap.client_rects?);
        let (scroll_top, scroll_left) = (sr.y, sr.x);
        let (sh, sw, vh, vw) = (sr.height, sr.width, cr.height, cr.width);
        let above = max0(scroll_top);
        let below = max0(sh - vh - scroll_top);
        let mut v_pct = 0.0;
        let mut h_pct = 0.0;
        if sh > vh {
            let m = sh - vh;
            v_pct = if m > 0.0 { scroll_top / m * 100.0 } else { 0.0 };
        }
        if sw > vw {
            let m = sw - vw;
            h_pct = if m > 0.0 { scroll_left / m * 100.0 } else { 0.0 };
        }
        let pages_above = if vh > 0.0 { above / vh } else { 0.0 };
        let pages_below = if vh > 0.0 { below / vh } else { 0.0 };
        let total_pages = if vh > 0.0 { sh / vh } else { 1.0 };
        let r = |x: f64| pyfmt::py_round(x, 1);
        Some(ScrollInfo {
            scrollable_height: sh,
            scrollable_width: sw,
            visible_height: vh,
            visible_width: vw,
            vertical_scroll_percentage: r(v_pct),
            horizontal_scroll_percentage: r(h_pct),
            pages_above: r(pages_above),
            pages_below: r(pages_below),
            total_pages: r(total_pages),
        })
    }

    /// browser-use `_find_html_in_content_document` (note: the first child
    /// whose tag name is `html` can be the `<!doctype html>` node).
    fn find_html_in_content_document(&self, i: NodeIdx) -> Option<NodeIdx> {
        let cd = self.nodes[i].content_document?;
        if self.nodes[cd].tag == "html" {
            return Some(cd);
        }
        self.children(cd).iter().copied().find(|&c| self.nodes[c].tag == "html")
    }

    /// browser-use `EnhancedDOMTreeNode.get_scroll_info_text`.
    pub fn get_scroll_info_text(&self, i: NodeIdx) -> String {
        if self.nodes[i].tag == "iframe" {
            if self.nodes[i].content_document.is_some() {
                if let Some(info) = self.find_html_in_content_document(i).and_then(|h| self.scroll_info(h)) {
                    if info.pages_below > 0.0 || info.pages_above > 0.0 {
                        return format!(
                            "scroll: {}↑ {}↓ {}%",
                            py::fixed(info.pages_above, 1),
                            py::fixed(info.pages_below, 1),
                            pyfmt::py_int(info.vertical_scroll_percentage)
                        );
                    }
                }
            }
            return "scroll".into();
        }
        let Some(info) = self.scroll_info(i) else {
            return String::new();
        };
        let mut parts = Vec::new();
        if info.scrollable_height > info.visible_height {
            parts.push(format!(
                "{} pages above, {} pages below",
                py::fixed(info.pages_above, 1),
                py::fixed(info.pages_below, 1)
            ));
        }
        if info.scrollable_width > info.visible_width {
            parts.push(format!("horizontal {}%", py::fixed(info.horizontal_scroll_percentage, 0)));
        }
        parts.join(" ")
    }

    /// browser-use `EnhancedDOMTreeNode.get_all_children_text()`:
    /// text nodes reached through element children (no shadow roots, no
    /// content documents), joined with newlines, stripped.
    pub fn get_all_children_text(&self, i: NodeIdx) -> String {
        fn collect(t: &DomTree, i: NodeIdx, out: &mut Vec<String>) {
            let n = &t.nodes[i];
            if n.node_type == TEXT_NODE {
                out.push(n.node_value.clone());
            } else if n.node_type == ELEMENT_NODE {
                for &c in t.children(i) {
                    collect(t, c, out);
                }
            }
        }
        let mut parts = Vec::new();
        collect(self, i, &mut parts);
        py::strip(&parts.join("\n")).to_string()
    }

    /// browser-use `EnhancedDOMTreeNode.xpath`.
    pub fn xpath(&self, i: NodeIdx) -> String {
        let mut segments: Vec<String> = Vec::new();
        let mut cur = Some(i);
        while let Some(c) = cur {
            let n = &self.nodes[c];
            if n.node_type != ELEMENT_NODE && n.node_type != DOCUMENT_FRAGMENT_NODE {
                break;
            }
            if n.node_type == DOCUMENT_FRAGMENT_NODE {
                cur = n.parent;
                continue;
            }
            if let Some(p) = n.parent {
                if self.nodes[p].node_name.to_lowercase() == "iframe" {
                    break;
                }
            }
            let position = self.element_position(c);
            let tag = n.node_name.to_lowercase();
            segments.insert(
                0,
                if position > 0 { format!("{tag}[{position}]") } else { tag },
            );
            cur = n.parent;
        }
        segments.join("/")
    }

    fn element_position(&self, c: NodeIdx) -> usize {
        let n = &self.nodes[c];
        let Some(p) = n.parent else {
            return 0;
        };
        let Some(siblings) = self.nodes[p].children.as_ref().filter(|s| !s.is_empty()) else {
            return 0;
        };
        let name = n.node_name.to_lowercase();
        let same: Vec<NodeIdx> = siblings
            .iter()
            .copied()
            .filter(|&s| self.nodes[s].node_type == ELEMENT_NODE && self.nodes[s].node_name.to_lowercase() == name)
            .collect();
        if same.len() <= 1 {
            return 0;
        }
        same.iter().position(|&s| s == c).map(|p| p + 1).unwrap_or(0)
    }

    /// browser-use `is_hidden_by_threshold`, the helper of `_count_hidden_elements_in_iframes`:
    /// outside the viewport threshold but not hidden by CSS.
    fn is_hidden_by_threshold(&self, i: NodeIdx) -> bool {
        let n = &self.nodes[i];
        if n.is_visible == Some(true) {
            return false;
        }
        let Some(snap) = &n.snapshot else {
            return false;
        };
        if snap.bounds.is_none() {
            return false;
        }
        let display = snap.style("display").unwrap_or("").to_lowercase();
        let visibility = snap.style("visibility").unwrap_or("").to_lowercase();
        let mut css_hidden = display == "none" || visibility == "hidden";
        if let Some(o) = py::float(snap.style("opacity").unwrap_or("1")) {
            css_hidden = css_hidden || o <= 0.0;
        }
        !css_hidden
    }

    fn collect_hidden_elements(&self, i: NodeIdx, viewport_height: f64, out: &mut Vec<HiddenElement>) {
        let n = &self.nodes[i];
        if n.node_type == ELEMENT_NODE && is_interactive(self, i) && self.is_hidden_by_threshold(i) {
            let mut text = String::new();
            if let Some(name) = n.ax_node.as_ref().and_then(|a| a.name.as_deref()).filter(|s| !s.is_empty()) {
                text = py::head(name, 40);
            } else if !n.attributes.is_empty() {
                let pick = [n.attr_or_empty("placeholder"), n.attr_or_empty("title"), n.attr_or_empty("aria-label")]
                    .into_iter()
                    .find(|s| !s.is_empty())
                    .unwrap_or("");
                text = py::head(pick, 40);
            }
            let y = n.bounds().map(|b| b.y).unwrap_or(0.0);
            let pages = if viewport_height > 0.0 {
                PyNum::Float(pyfmt::py_round(y / viewport_height, 1))
            } else {
                PyNum::Int(0)
            };
            out.push(HiddenElement {
                tag: if n.tag.is_empty() { "?".into() } else { n.tag.clone() },
                text: if text.is_empty() { "(no label)".into() } else { text },
                pages,
            });
        }
        for &c in self.children(i) {
            self.collect_hidden_elements(c, viewport_height, out);
        }
        for &s in self.nodes[i].shadow_roots.clone().unwrap_or_default().iter() {
            self.collect_hidden_elements(s, viewport_height, out);
        }
    }

    fn has_any_hidden_content(&self, i: NodeIdx) -> bool {
        if self.is_hidden_by_threshold(i) {
            return true;
        }
        self.children(i).iter().any(|&c| self.has_any_hidden_content(c))
            || self.nodes[i]
                .shadow_roots
                .as_deref()
                .unwrap_or(&[])
                .iter()
                .any(|&s| self.has_any_hidden_content(s))
    }

    /// browser-use `DomService._count_hidden_elements_in_iframes`.
    pub fn count_hidden_elements_in_iframes(&mut self, i: NodeIdx) {
        let mut stack = vec![i];
        let mut order = Vec::new();
        // Pre-order: node, children, content document, shadow roots.
        while let Some(c) = stack.pop() {
            order.push(c);
            let n = &self.nodes[c];
            let mut next: Vec<NodeIdx> = n.children.clone().unwrap_or_default();
            if let Some(cd) = n.content_document {
                next.push(cd);
            }
            next.extend(n.shadow_roots.clone().unwrap_or_default());
            stack.extend(next.into_iter().rev());
        }
        for c in order {
            let n = &self.nodes[c];
            if !(n.node_type == ELEMENT_NODE && (n.tag == "iframe" || n.tag == "frame")) {
                continue;
            }
            let Some(cd) = n.content_document else {
                continue;
            };
            let vh = n.snapshot.as_ref().and_then(|s| s.client_rects).map(|r| r.height).unwrap_or(0.0);
            let mut hidden = Vec::new();
            self.collect_hidden_elements(cd, vh, &mut hidden);
            hidden.sort_by(|a, b| {
                a.pages
                    .as_f64()
                    .partial_cmp(&b.pages.as_f64())
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            hidden.truncate(10);
            let any_hidden = hidden.is_empty() && self.has_any_hidden_content(cd);
            let n = &mut self.nodes[c];
            n.hidden_elements_info = hidden;
            if any_hidden {
                n.has_hidden_content = true;
            }
        }
    }
}

/// `DomService` configuration (browser-use profile defaults; the contract sets
/// `cross_origin_iframes` from `MECCHA_BROWSER_ENGINE_XORIGIN`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DomConfig {
    pub cross_origin_iframes: bool,
    pub paint_order_filtering: bool,
    pub max_iframes: usize,
    pub max_iframe_depth: usize,
    pub viewport_threshold: Option<f64>,
    /// Not in browser-use, which leaves disabled controls out of the index.
    pub list_disabled: bool,
}

impl Default for DomConfig {
    fn default() -> Self {
        DomConfig {
            cross_origin_iframes: true,
            paint_order_filtering: true,
            max_iframes: 100,
            max_iframe_depth: 5,
            viewport_threshold: Some(1000.0),
            list_disabled: false,
        }
    }
}

/// browser-use `_MIN_CROSS_ORIGIN_IFRAME_EDGE`.
pub const MIN_CROSS_ORIGIN_IFRAME_EDGE: f64 = 10.0;

/// A cross-origin iframe waiting for its target's tree (processed in the
/// order browser-use reaches them: post-order).
struct OopifCandidate {
    iframe: NodeIdx,
    total_frame_offset: DomRect,
}

/// One target's construction state (the closure scope of browser-use's
/// `_construct_enhanced_node`).
struct TargetBuild {
    target_id: String,
    session_id: Option<String>,
    ax_nodes: Vec<Value>,
    ax_lookup: HashMap<i64, usize>,
    snapshot_lookup: HashMap<i64, SnapshotNode>,
    js_ids: HashSet<i64>,
    memo: HashMap<i64, NodeIdx>,
    oopifs: Vec<OopifCandidate>,
    cfg: DomConfig,
    iframe_depth: usize,
}

fn is_truthy(v: Option<&Value>) -> Option<&Value> {
    v.filter(|x| pyfmt::truthy(x))
}

impl TargetBuild {
    /// browser-use `_construct_enhanced_node` (minus the cross-origin
    /// recursion, which [`get_dom_tree`] runs afterwards for each collected
    /// candidate, in the same order).
    fn construct(
        &mut self,
        tree: &mut DomTree,
        node: &Value,
        html_frames: &[NodeIdx],
        total_frame_offset: Option<DomRect>,
    ) -> Result<NodeIdx, String> {
        let mut tfo = total_frame_offset.unwrap_or_default();
        let node_id = node
            .get("nodeId")
            .and_then(Value::as_i64)
            .ok_or_else(|| "KeyError: 'nodeId'".to_string())?;
        if let Some(&i) = self.memo.get(&node_id) {
            return Ok(i);
        }
        let backend = node.get("backendNodeId").and_then(Value::as_i64).unwrap_or(0);
        let ax_node = self.ax_lookup.get(&backend).map(|&i| AxNode::from_cdp(&self.ax_nodes[i]));
        let mut attributes: IndexMap<String, String> = IndexMap::new();
        if let Some(list) = is_truthy(node.get("attributes")).and_then(Value::as_array) {
            for pair in list.chunks(2) {
                let k = pair.first().map(pyfmt::py_str).unwrap_or_default();
                let v = pair.get(1).map(pyfmt::py_str).unwrap_or_default();
                attributes.insert(k, v);
            }
        }
        let shadow_root_type = is_truthy(node.get("shadowRootType")).map(pyfmt::py_str);
        let snapshot = self.snapshot_lookup.get(&backend).cloned();
        let node_name = node.get("nodeName").and_then(Value::as_str).unwrap_or("").to_string();
        let upper = node_name.to_uppercase();
        if let Some(snap) = &snapshot {
            if upper == "INPUT" || upper == "TEXTAREA" {
                if let Some(v) = &snap.input_value {
                    attributes.insert("value".into(), v.clone());
                }
                match snap.input_checked {
                    Some(true) => {
                        attributes.insert("checked".into(), "true".into());
                    }
                    Some(false) => {
                        attributes.shift_remove("checked");
                    }
                    None => {}
                }
            }
        }
        let absolute_position = snapshot
            .as_ref()
            .and_then(|s| s.bounds)
            .map(|b| DomRect::new(b.x + tfo.x, b.y + tfo.y, b.width, b.height));
        let node_type = node.get("nodeType").and_then(Value::as_i64).unwrap_or(0);
        let frame_id = node.get("frameId").and_then(Value::as_str).map(str::to_string);
        let idx = tree.nodes.len();
        tree.nodes.push(DomNode {
            node_id,
            backend_node_id: backend,
            node_type,
            tag: node_name.to_lowercase(),
            node_name: node_name.clone(),
            node_value: node.get("nodeValue").and_then(Value::as_str).unwrap_or("").to_string(),
            attributes,
            is_scrollable: node.get("isScrollable").and_then(Value::as_bool),
            is_visible: None,
            absolute_position,
            target_id: self.target_id.clone(),
            frame_id: frame_id.clone(),
            session_id: self.session_id.clone(),
            content_document: None,
            shadow_root_type,
            shadow_roots: None,
            parent: None,
            children: None,
            ax_node,
            has_js_click_listener: self.js_ids.contains(&backend),
            snapshot: snapshot.clone(),
            hidden_elements_info: Vec::new(),
            has_hidden_content: false,
            compound_children: Vec::new(),
        });
        self.memo.insert(node_id, idx);
        if let Some(pid) = is_truthy(node.get("parentId")).and_then(Value::as_i64) {
            let p = *self
                .memo
                .get(&pid)
                .ok_or_else(|| format!("KeyError: {pid}"))?;
            tree.nodes[idx].parent = Some(p);
        }

        let mut updated_html_frames = html_frames.to_vec();
        if node_type == ELEMENT_NODE && node_name == "HTML" && frame_id.is_some() {
            updated_html_frames.push(idx);
            if let Some(sr) = snapshot.as_ref().and_then(|s| s.scroll_rects) {
                tfo.x -= sr.x;
                tfo.y -= sr.y;
            }
        }
        if upper == "IFRAME" || upper == "FRAME" {
            if let Some(b) = snapshot.as_ref().and_then(|s| s.bounds) {
                updated_html_frames.push(idx);
                tfo.x += b.x;
                tfo.y += b.y;
            }
        }

        if let Some(cd) = is_truthy(node.get("contentDocument")) {
            let c = self.construct(tree, cd, &updated_html_frames, Some(tfo))?;
            tree.nodes[idx].content_document = Some(c);
            tree.nodes[c].parent = Some(idx);
        }
        let mut shadow_ids = HashSet::new();
        if let Some(srs) = is_truthy(node.get("shadowRoots")).and_then(Value::as_array) {
            let mut roots = Vec::new();
            for sr in srs {
                if let Some(id) = sr.get("nodeId").and_then(Value::as_i64) {
                    shadow_ids.insert(id);
                }
                let s = self.construct(tree, sr, &updated_html_frames, Some(tfo))?;
                tree.nodes[s].parent = Some(idx);
                roots.push(s);
            }
            tree.nodes[idx].shadow_roots = Some(roots);
        }
        if let Some(children) = is_truthy(node.get("children")).and_then(Value::as_array) {
            let mut out = Vec::new();
            for child in children {
                if child
                    .get("nodeId")
                    .and_then(Value::as_i64)
                    .is_some_and(|id| shadow_ids.contains(&id))
                {
                    continue;
                }
                out.push(self.construct(tree, child, &updated_html_frames, Some(tfo))?);
            }
            tree.nodes[idx].children = Some(out);
        }

        let visible = is_element_visible_according_to_all_parents(
            tree,
            idx,
            &updated_html_frames,
            self.cfg.viewport_threshold,
        );
        tree.nodes[idx].is_visible = Some(visible);

        if self.cfg.cross_origin_iframes && upper == "IFRAME" && node.get("contentDocument").is_none_or(Value::is_null) {
            if self.iframe_depth >= self.cfg.max_iframe_depth {
                if visible {
                    let name = frame_name(&tree.nodes[idx]);
                    tree.unread.push((name, format!("it stands more than {} frames deep", self.cfg.max_iframe_depth)));
                }
            } else if visible {
                if let Some(b) = snapshot.as_ref().and_then(|s| s.bounds) {
                    if b.width >= MIN_CROSS_ORIGIN_IFRAME_EDGE && b.height >= MIN_CROSS_ORIGIN_IFRAME_EDGE {
                        self.oopifs.push(OopifCandidate {
                            iframe: idx,
                            total_frame_offset: tfo,
                        });
                    }
                }
            }
        }
        Ok(idx)
    }
}

/// What a frame is called where it could not be read.
fn frame_name(n: &DomNode) -> String {
    let src = n.attr_or_empty("src");
    let src: String = src.chars().take(200).collect();
    if src.is_empty() { "a frame without an address".into() } else { format!("the frame {src}") }
}

const NO_ANSWER: &str = "it does not answer";

/// The arguments of one `get_dom_tree` level that recursion passes down.
pub struct DomTreeRequest<'a> {
    pub inst: &'a Arc<BrowserInstance>,
    pub cfg: DomConfig,
    pub focus_target: Option<&'a str>,
}

/// browser-use `DomService.get_dom_tree(target_id, all_frames,
/// initial_html_frames, initial_total_frame_offset, iframe_depth,
/// visited_cross_origin_targets)`. Appends the target's nodes to `tree`
/// and returns its root (`#document`).
#[allow(clippy::too_many_arguments)] // the browser-use signature
pub fn get_dom_tree<'a>(
    req: &'a DomTreeRequest<'a>,
    tree: &'a mut DomTree,
    target_id: &'a str,
    all_frames: Option<&'a IndexMap<String, FrameInfo>>,
    initial_html_frames: Option<Vec<NodeIdx>>,
    initial_total_frame_offset: Option<DomRect>,
    iframe_depth: usize,
    visited: &'a mut IndexSet<String>,
) -> BoxFuture<'a, Result<NodeIdx, String>> {
    Box::pin(async move {
        let session_id = req.inst.session_for_target(target_id);
        let Some(sid) = session_id.clone() else {
            return Err(format!("ValueError: no CDP session for target {target_id}"));
        };
        let mut trees = get_all_trees(req.inst.cdp(), &sid, req.cfg.max_iframes)
            .await
            .map_err(|e| format!("TimeoutError: {e}"))?;
        let ax_nodes: Vec<Value> = match trees.ax_tree.get_mut("nodes").map(Value::take) {
            Some(Value::Array(a)) => a,
            _ => Vec::new(),
        };
        let mut ax_lookup = HashMap::new();
        for (i, ax) in ax_nodes.iter().enumerate() {
            if let Some(b) = ax.get("backendDOMNodeId").and_then(Value::as_i64) {
                ax_lookup.insert(b, i);
            }
        }
        let mut build = TargetBuild {
            target_id: target_id.to_string(),
            session_id,
            ax_nodes,
            ax_lookup,
            snapshot_lookup: build_snapshot_lookup(&trees.snapshot, trees.device_pixel_ratio),
            js_ids: std::mem::take(&mut trees.js_click_listener_backend_ids),
            memo: HashMap::new(),
            oopifs: Vec::new(),
            cfg: req.cfg,
            iframe_depth,
        };
        let root_json = trees
            .dom_tree
            .get("root")
            .ok_or_else(|| "KeyError: 'root'".to_string())?;
        let html_frames = initial_html_frames.unwrap_or_default();
        let root = build.construct(tree, root_json, &html_frames, initial_total_frame_offset)?;
        if trees.left_out > 0 {
            tree.unread.push((format!("{} frames of this page", trees.left_out), format!("more than {} are not read at once", req.cfg.max_iframes)));
        }
        drop(trees);

        for cand in std::mem::take(&mut build.oopifs) {
            let fetched;
            let frames: &IndexMap<String, FrameInfo> = match all_frames {
                Some(f) => f,
                None => {
                    fetched = get_all_frames(req.inst, req.focus_target, true).await;
                    &fetched
                }
            };
            let node = &tree.nodes[cand.iframe];
            let mut frame_id = node.frame_id.clone();
            if (frame_id.is_none() || !frames.contains_key(frame_id.as_deref().unwrap_or(""))) && !node.attributes.is_empty() {
                let src = node.attr_or_empty("src");
                if !src.is_empty() {
                    let src_base = src.split('?').next().unwrap_or("").trim_end_matches('/');
                    for (fid, info) in frames {
                        let url = info.url.split('?').next().unwrap_or("").trim_end_matches('/');
                        if !url.is_empty() && url == src_base {
                            frame_id = Some(fid.clone());
                            break;
                        }
                    }
                }
            }
            let name = frame_name(&tree.nodes[cand.iframe]);
            let Some(fid) = frame_id else {
                tree.unread.push((name, NO_ANSWER.into()));
                continue;
            };
            let Some(child_target_id) = frames
                .get(&fid)
                .map(|f| f.frame_target_id.clone())
                .filter(|t| !t.is_empty())
            else {
                tree.unread.push((name, NO_ANSWER.into()));
                continue;
            };
            if visited.contains(&child_target_id) {
                continue;
            }
            if visited.len() > req.cfg.max_iframes {
                tree.unread.push((name, format!("more than {} are not read at once", req.cfg.max_iframes)));
                continue;
            }
            visited.insert(child_target_id.clone());
            let child = get_dom_tree(
                req,
                &mut *tree,
                &child_target_id,
                Some(frames),
                None,
                Some(cand.total_frame_offset),
                iframe_depth + 1,
                &mut *visited,
            )
            .await;
            match child {
                Ok(cd) => {
                    tree.nodes[cand.iframe].content_document = Some(cd);
                    tree.nodes[cd].parent = Some(cand.iframe);
                }
                Err(e) => {
                    log::debug!("dom: cross-origin iframe {fid} skipped: {e}");
                    tree.unread.push((name, NO_ANSWER.into()));
                }
            }
        }
        Ok(root)
    })
}

/// browser-use `DomService.get_serialized_dom_tree`'s tree half: the
/// whole enhanced tree of the focused target (the top-level `get_dom_tree`
/// call plus `_count_hidden_elements_in_iframes`).
pub async fn build_enhanced_tree(
    inst: &Arc<BrowserInstance>,
    cfg: DomConfig,
    target_id: &str,
) -> Result<DomTree, String> {
    let req = DomTreeRequest {
        inst,
        cfg,
        focus_target: Some(target_id),
    };
    let mut tree = DomTree::default();
    let mut visited = IndexSet::new();
    visited.insert(target_id.to_string());
    let root = get_dom_tree(&req, &mut tree, target_id, None, None, None, 0, &mut visited).await?;
    tree.root = Some(root);
    tree.count_hidden_elements_in_iframes(root);
    Ok(tree)
}

/// Build a tree from already-collected CDP results (tests and offline
/// replays): one target, no cross-origin recursion.
#[allow(clippy::too_many_arguments)] // one argument per collected CDP result
pub fn tree_from_cdp(
    dom_tree: &Value,
    snapshot: &Value,
    ax_tree: &Value,
    dpr: f64,
    js_ids: HashSet<i64>,
    target_id: &str,
    session_id: Option<&str>,
    cfg: DomConfig,
) -> Result<DomTree, String> {
    let ax_nodes: Vec<Value> = ax_tree.get("nodes").and_then(Value::as_array).cloned().unwrap_or_default();
    let mut ax_lookup = HashMap::new();
    for (i, ax) in ax_nodes.iter().enumerate() {
        if let Some(b) = ax.get("backendDOMNodeId").and_then(Value::as_i64) {
            ax_lookup.insert(b, i);
        }
    }
    let mut build = TargetBuild {
        target_id: target_id.to_string(),
        session_id: session_id.map(str::to_string),
        ax_nodes,
        ax_lookup,
        snapshot_lookup: build_snapshot_lookup(snapshot, dpr),
        js_ids,
        memo: HashMap::new(),
        oopifs: Vec::new(),
        cfg: DomConfig {
            cross_origin_iframes: false,
            ..cfg
        },
        iframe_depth: 0,
    };
    let mut tree = DomTree::default();
    let root_json = dom_tree.get("root").ok_or_else(|| "KeyError: 'root'".to_string())?;
    let root = build.construct(&mut tree, root_json, &[], None)?;
    tree.root = Some(root);
    tree.count_hidden_elements_in_iframes(root);
    Ok(tree)
}
