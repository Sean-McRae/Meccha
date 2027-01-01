//! The serializer's tree passes before indexing (§7.3, §7.4,
//! §9.4; browser-use `DOMTreeSerializer._create_simplified_tree`,
//! `_add_compound_components`, `_extract_select_options`, `_optimize_tree`,
//! `_apply_bounding_box_filtering`).

use super::py;
use super::snapshot::DomRect;
use super::tree::{
    CompoundComponent, DomTree, NodeIdx, PyNum, DOCUMENT_FRAGMENT_NODE, DOCUMENT_NODE, ELEMENT_NODE, TEXT_NODE,
};

pub type SimpIdx = usize;

/// browser-use `SimplifiedNode`.
#[derive(Debug, Clone, PartialEq)]
pub struct SimplifiedNode {
    pub original: NodeIdx,
    pub children: Vec<SimpIdx>,
    /// Never set false anywhere in browser-use.
    pub should_display: bool,
    pub is_interactive: bool,
    pub selector_index: Option<u64>,
    pub is_new: bool,
    pub ignored_by_paint_order: bool,
    pub excluded_by_parent: bool,
    pub is_shadow_host: bool,
    pub is_compound_component: bool,
}

impl SimplifiedNode {
    pub fn new(original: NodeIdx) -> Self {
        SimplifiedNode {
            original,
            children: Vec::new(),
            should_display: true,
            is_interactive: false,
            selector_index: None,
            is_new: false,
            ignored_by_paint_order: false,
            excluded_by_parent: false,
            is_shadow_host: false,
            is_compound_component: false,
        }
    }
}

/// The simplified tree as an arena; nodes dropped by a pass stay in the
/// arena but leave their parent's `children`.
#[derive(Debug, Clone, Default)]
pub struct SimplifiedTree {
    pub nodes: Vec<SimplifiedNode>,
    pub root: Option<SimpIdx>,
}

impl SimplifiedTree {
    fn push(&mut self, n: SimplifiedNode) -> SimpIdx {
        self.nodes.push(n);
        self.nodes.len() - 1
    }
}

/// browser-use `DISABLED_ELEMENTS`.
pub const DISABLED_ELEMENTS: [&str; 6] = ["style", "script", "head", "meta", "link", "title"];

/// browser-use `SVG_ELEMENTS` (`clipPath` can never match a lower-cased
/// name, so `<clipPath>` is not skipped).
pub const SVG_ELEMENTS: [&str; 16] = [
    "path", "rect", "g", "circle", "ellipse", "line", "polyline", "polygon", "use", "defs", "clipPath", "mask",
    "pattern", "image", "text", "tspan",
];

/// browser-use `DOMTreeSerializer.PROPAGATING_ELEMENTS` as (tag, role).
pub const PROPAGATING_ELEMENTS: [(&str, Option<&str>); 8] = [
    ("a", None),
    ("button", None),
    ("div", Some("button")),
    ("div", Some("combobox")),
    ("span", Some("button")),
    ("span", Some("combobox")),
    ("input", Some("combobox")),
    ("input", Some("combobox")),
];

/// browser-use `DEFAULT_CONTAINMENT_THRESHOLD`.
pub const DEFAULT_CONTAINMENT_THRESHOLD: f64 = 0.99;

/// Step 1: browser-use `DOMTreeSerializer._create_simplified_tree`.
/// Also fills `_compound_children` on the original nodes (hence `&mut`).
pub fn create_simplified_tree(
    tree: &mut DomTree,
    simp: &mut SimplifiedTree,
    node: NodeIdx,
    session_id: Option<&str>,
) -> Option<SimpIdx> {
    let node_type = tree.node(node).node_type;
    if node_type == DOCUMENT_NODE {
        for c in tree.children_and_shadow_roots(node) {
            if let Some(s) = create_simplified_tree(tree, simp, c, session_id) {
                return Some(s);
            }
        }
        return None;
    }
    if node_type == DOCUMENT_FRAGMENT_NODE {
        let mut children = Vec::new();
        for c in tree.children_and_shadow_roots(node) {
            if let Some(s) = create_simplified_tree(tree, simp, c, session_id) {
                children.push(s);
            }
        }
        let mut n = SimplifiedNode::new(node);
        n.children = children;
        return Some(simp.push(n));
    }
    if node_type == ELEMENT_NODE {
        let n = tree.node(node);
        let lower = n.node_name.to_lowercase();
        if DISABLED_ELEMENTS.contains(&lower.as_str()) || SVG_ELEMENTS.contains(&lower.as_str()) {
            return None;
        }
        let mut exclude: Option<&str> = None;
        if let Some(sid) = session_id.filter(|s| !s.is_empty()) {
            exclude = n.attr(&format!("data-browser-use-exclude-{sid}")).filter(|v| !v.is_empty());
        }
        if exclude.is_none() {
            exclude = n.attr("data-browser-use-exclude");
        }
        if exclude.is_some_and(|v| v.to_lowercase() == "true") {
            return None;
        }
        if n.node_name == "IFRAME" || n.node_name == "FRAME" {
            if let Some(cd) = n.content_document {
                let mut children = Vec::new();
                for c in tree.children(cd).to_vec() {
                    if let Some(s) = create_simplified_tree(tree, simp, c, session_id) {
                        children.push(s);
                    }
                }
                let mut s = SimplifiedNode::new(node);
                s.children = children;
                return Some(simp.push(s));
            }
        }
        let n = tree.node(node);
        let mut is_visible = n.is_visible == Some(true);
        let is_scrollable = tree.is_actually_scrollable(node);
        let kids = tree.children_and_shadow_roots(node);
        let has_shadow_content = !kids.is_empty();
        let is_shadow_host = kids.iter().any(|&c| tree.node(c).node_type == DOCUMENT_FRAGMENT_NODE);
        if !is_visible && n.attributes.keys().any(|k| k.starts_with("aria-") || k.starts_with("pseudo")) {
            is_visible = true;
        }
        if !is_visible && n.is_file_input() {
            is_visible = true;
        }
        if is_visible || is_scrollable || has_shadow_content || is_shadow_host {
            let mut children = Vec::new();
            for c in kids {
                if let Some(s) = create_simplified_tree(tree, simp, c, session_id) {
                    children.push(s);
                }
            }
            let mut s = SimplifiedNode::new(node);
            s.is_shadow_host = is_shadow_host;
            s.children = children;
            add_compound_components(tree, &mut s, node);
            if is_shadow_host && !s.children.is_empty() {
                return Some(simp.push(s));
            }
            if is_visible || is_scrollable || !s.children.is_empty() {
                return Some(simp.push(s));
            }
        }
        return None;
    }
    if node_type == TEXT_NODE {
        let n = tree.node(node);
        let visible = n.snapshot.is_some() && n.is_visible == Some(true);
        // One character is noise to browser-use; to a reader it is a quantity
        // or a score. The engine's own text still leaves it out.
        let least = if tree.list_disabled { 1 } else { 2 };
        if visible && py::len(py::strip(&n.node_value)) >= least {
            return Some(simp.push(SimplifiedNode::new(node)));
        }
    }
    None
}

fn component(role: &str, name: &str) -> CompoundComponent {
    CompoundComponent {
        role: role.into(),
        name: name.into(),
        ..CompoundComponent::default()
    }
}

/// browser-use `DOMTreeSerializer._add_compound_components`.
pub fn add_compound_components(tree: &mut DomTree, simplified: &mut SimplifiedNode, node: NodeIdx) {
    let n = tree.node(node);
    let tag = n.tag.as_str();
    if !matches!(tag, "input" | "select" | "details" | "audio" | "video") {
        return;
    }
    if tag == "input" {
        let t = n.attr("type");
        if n.attributes.is_empty()
            || !matches!(
                t,
                Some("date" | "time" | "datetime-local" | "month" | "week" | "range" | "number" | "color" | "file")
            )
        {
            return;
        }
    } else if n.ax_node.as_ref().and_then(|a| a.child_ids.as_ref()).is_none_or(|c| c.is_empty()) {
        return;
    }
    let input_type = n.attr_or_empty("type").to_string();
    let mut comps: Vec<CompoundComponent> = Vec::new();
    match tag {
        "input" => match input_type.as_str() {
            "date" | "time" | "datetime-local" | "month" | "week" => return,
            "range" => {
                let min = n.attr("min").unwrap_or("0");
                let max = n.attr("max").unwrap_or("100");
                comps.push(CompoundComponent {
                    valuemin: Some(PyNum::Float(py::float(min).unwrap_or(0.0))),
                    valuemax: Some(PyNum::Float(py::float(max).unwrap_or(100.0))),
                    ..component("slider", "Value")
                });
            }
            "number" => {
                let opt = |v: Option<&str>| v.filter(|s| !s.is_empty()).and_then(py::float).map(PyNum::Float);
                comps.push(component("button", "Increment"));
                comps.push(component("button", "Decrement"));
                comps.push(CompoundComponent {
                    valuemin: opt(n.attr("min")),
                    valuemax: opt(n.attr("max")),
                    ..component("textbox", "Value")
                });
            }
            "color" => {
                comps.push(component("textbox", "Hex Value"));
                comps.push(component("button", "Color Picker"));
            }
            "file" => {
                let multiple = n.attributes.contains_key("multiple");
                let mut current = "None".to_string();
                if let Some(props) = n.ax_node.as_ref().and_then(|a| a.properties.as_ref()) {
                    for p in props {
                        if p.name == "valuetext" && py::truthy(&p.value) {
                            let v = py::strip(&py::str_of(&p.value)).to_string();
                            let low = v.to_lowercase();
                            if !v.is_empty() && !matches!(low.as_str(), "" | "no file chosen" | "no file selected") {
                                current = v;
                            }
                            break;
                        } else if p.name == "value" && py::truthy(&p.value) {
                            let v = py::strip(&py::str_of(&p.value)).to_string();
                            if !v.is_empty() {
                                current = if v.contains('\\') {
                                    v.rsplit('\\').next().unwrap_or("").to_string()
                                } else if v.contains('/') {
                                    v.rsplit('/').next().unwrap_or("").to_string()
                                } else {
                                    v
                                };
                                break;
                            }
                        }
                    }
                }
                comps.push(component("button", "Browse Files"));
                comps.push(CompoundComponent {
                    valuenow: Some(current),
                    ..component("textbox", if multiple { "Files Selected" } else { "File Selected" })
                });
            }
            _ => return,
        },
        "select" => {
            comps.push(component("button", "Dropdown Toggle"));
            match extract_select_options(tree, node) {
                Some(info) => comps.push(CompoundComponent {
                    options_count: Some(info.count),
                    first_options: Some(info.first_options),
                    format_hint: info.format_hint,
                    ..component("listbox", "Options")
                }),
                None => comps.push(component("listbox", "Options")),
            }
        }
        "details" => {
            comps.push(component("button", "Toggle Disclosure"));
            comps.push(component("region", "Content Area"));
        }
        "audio" | "video" => {
            let slider = |name: &str| CompoundComponent {
                valuemin: Some(PyNum::Int(0)),
                valuemax: Some(PyNum::Int(100)),
                ..component("slider", name)
            };
            comps.push(component("button", "Play/Pause"));
            comps.push(slider("Progress"));
            comps.push(component("button", "Mute"));
            comps.push(slider("Volume"));
            if tag == "video" {
                comps.push(component("button", "Fullscreen"));
            }
        }
        _ => return,
    }
    tree.nodes[node].compound_children.extend(comps);
    simplified.is_compound_component = true;
}

/// The result of `_extract_select_options`.
#[derive(Debug, Clone, PartialEq)]
pub struct SelectOptions {
    pub count: usize,
    pub first_options: Vec<String>,
    pub format_hint: Option<String>,
}

/// browser-use `DOMTreeSerializer._extract_select_options`.
pub fn extract_select_options(tree: &DomTree, select: NodeIdx) -> Option<SelectOptions> {
    if tree.children(select).is_empty() {
        return None;
    }
    let mut options: Vec<(String, String)> = Vec::new();
    let mut values: Vec<String> = Vec::new();
    fn walk(tree: &DomTree, i: NodeIdx, options: &mut Vec<(String, String)>, values: &mut Vec<String>) {
        let n = tree.node(i);
        if n.tag == "option" {
            let mut value = n.attr("value").map(|v| py::strip(v).to_string()).unwrap_or_default();
            let mut text = String::new();
            for &c in tree.children(i) {
                let cn = tree.node(c);
                if cn.node_type == TEXT_NODE && !cn.node_value.is_empty() {
                    text.push_str(py::strip(&cn.node_value));
                    text.push(' ');
                }
            }
            let text = py::strip(&text).to_string();
            if value.is_empty() && !text.is_empty() {
                value = text.clone();
            }
            if !text.is_empty() || !value.is_empty() {
                values.push(value.clone());
                options.push((text, value));
            }
        } else {
            for &c in tree.children(i) {
                walk(tree, c, options, values);
            }
        }
    }
    for &c in tree.children(select) {
        walk(tree, c, &mut options, &mut values);
    }
    if options.is_empty() {
        return None;
    }
    let mut first_options = Vec::new();
    for (text, value) in options.iter().take(4) {
        let display = if !text.is_empty() { text } else { value };
        if !display.is_empty() {
            let mut t = py::head(display, 30);
            if py::len(display) > 30 {
                t.push_str("...");
            }
            first_options.push(t);
        }
    }
    if options.len() > 4 {
        first_options.push(format!("... {} more options...", options.len() - 4));
    }
    let mut format_hint = None;
    if values.len() >= 2 {
        let head: Vec<&String> = values.iter().take(5).filter(|v| !v.is_empty()).collect();
        if head.iter().all(|v| py::isdigit(v)) {
            format_hint = Some("numeric");
        } else if head.iter().all(|v| py::len(v) == 2 && py::isupper(v)) {
            format_hint = Some("country/state codes");
        } else if head.iter().all(|v| v.contains('/') || v.contains('-')) {
            format_hint = Some("date/path format");
        } else if head.iter().any(|v| v.contains('@')) {
            format_hint = Some("email addresses");
        }
    }
    Some(SelectOptions {
        count: options.len(),
        first_options,
        format_hint: format_hint.map(str::to_string),
    })
}

/// Step 3: browser-use `DOMTreeSerializer._optimize_tree` (post-order).
pub fn optimize_tree(tree: &DomTree, simp: &mut SimplifiedTree, node: Option<SimpIdx>) -> Option<SimpIdx> {
    let s = node?;
    let children = std::mem::take(&mut simp.nodes[s].children);
    let mut kept = Vec::new();
    for c in children {
        if let Some(k) = optimize_tree(tree, simp, Some(c)) {
            kept.push(k);
        }
    }
    simp.nodes[s].children = kept;
    let o = simp.nodes[s].original;
    let n = tree.node(o);
    let is_visible = n.snapshot.is_some() && n.is_visible == Some(true);
    if is_visible
        || tree.is_actually_scrollable(o)
        || n.node_type == TEXT_NODE
        || !simp.nodes[s].children.is_empty()
        || n.is_file_input()
    {
        return Some(s);
    }
    None
}

/// browser-use `DOMTreeSerializer._is_propagating_element`.
pub fn is_propagating_element(tag: &str, role: Option<&str>) -> bool {
    PROPAGATING_ELEMENTS
        .iter()
        .any(|(t, r)| *t == tag && (r.is_none() || *r == role))
}

/// browser-use `DOMTreeSerializer._is_contained`.
pub fn is_contained(child: &DomRect, parent: &DomRect, threshold: f64) -> bool {
    let x_overlap = (child.x + child.width).min(parent.x + parent.width) - child.x.max(parent.x);
    let y_overlap = (child.y + child.height).min(parent.y + parent.height) - child.y.max(parent.y);
    let x_overlap = if x_overlap > 0.0 { x_overlap } else { 0.0 };
    let y_overlap = if y_overlap > 0.0 { y_overlap } else { 0.0 };
    let area = child.width * child.height;
    if area == 0.0 {
        return false;
    }
    x_overlap * y_overlap / area >= threshold
}

/// browser-use `DOMTreeSerializer._should_exclude_child`.
pub fn should_exclude_child(tree: &DomTree, original: NodeIdx, active: &DomRect, threshold: f64) -> bool {
    let n = tree.node(original);
    if n.node_type == TEXT_NODE {
        return false;
    }
    let Some(b) = n.bounds() else {
        return false;
    };
    if !is_contained(&b, active, threshold) {
        return false;
    }
    let tag = n.tag.as_str();
    if matches!(tag, "input" | "select" | "textarea" | "label") {
        return false;
    }
    if is_propagating_element(tag, n.attr("role")) {
        return false;
    }
    if n.attributes.contains_key("onclick") {
        return false;
    }
    if n.attr("aria-label").is_some_and(|l| !py::strip(l).is_empty()) {
        return false;
    }
    if n
        .attr("role")
        .is_some_and(|r| matches!(r, "button" | "link" | "checkbox" | "radio" | "tab" | "menuitem" | "option"))
    {
        return false;
    }
    true
}

/// Step 4: browser-use `DOMTreeSerializer._apply_bounding_box_filtering`
/// / `_filter_tree_recursive` (pre-order bounds propagation).
pub fn apply_bounding_box_filtering(tree: &DomTree, simp: &mut SimplifiedTree, root: Option<SimpIdx>, threshold: f64) {
    let Some(root) = root else {
        return;
    };
    let mut stack: Vec<(SimpIdx, Option<DomRect>)> = vec![(root, None)];
    while let Some((s, active)) = stack.pop() {
        let o = simp.nodes[s].original;
        if let Some(a) = &active {
            if should_exclude_child(tree, o, a, threshold) {
                simp.nodes[s].excluded_by_parent = true;
            }
        }
        let n = tree.node(o);
        let mut new_bounds = None;
        if is_propagating_element(&n.tag, n.attr("role")) {
            new_bounds = n.bounds();
        }
        let propagate = new_bounds.or(active);
        for &c in simp.nodes[s].children.iter().rev() {
            stack.push((c, propagate));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::tree::{AxNode, DomNode};

    fn el(tag: &str, attrs: &[(&str, &str)], children: Vec<NodeIdx>) -> DomNode {
        DomNode {
            node_type: ELEMENT_NODE,
            node_name: tag.to_uppercase(),
            tag: tag.into(),
            attributes: attrs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            children: Some(children),
            ..DomNode::default()
        }
    }

    fn text(t: &str) -> DomNode {
        DomNode {
            node_type: TEXT_NODE,
            node_name: "#text".into(),
            tag: "#text".into(),
            node_value: t.into(),
            ..DomNode::default()
        }
    }

    #[test]
    fn select_options_and_hints() {
        let mut nodes = vec![el("select", &[], vec![1, 3, 5])];
        nodes.push(el("option", &[("value", "US")], vec![2]));
        nodes.push(text(" United States "));
        nodes.push(el("option", &[("value", "CA")], vec![4]));
        nodes.push(text("Canada"));
        nodes.push(el("option", &[], vec![6]));
        nodes.push(text("MX"));
        let t = DomTree {
            list_disabled: false,
            unread: Vec::new(),
            nodes,
            root: Some(0),
        };
        let o = extract_select_options(&t, 0).unwrap();
        assert_eq!(o.count, 3);
        assert_eq!(o.first_options, vec!["United States", "Canada", "MX"]);
        assert_eq!(o.format_hint.as_deref(), Some("country/state codes"));
    }

    #[test]
    fn long_option_lists_get_a_tail_entry() {
        let mut nodes = vec![el("select", &[], (1..=6).collect())];
        for i in 0..6 {
            nodes.push(el("option", &[("value", &format!("{i}"))], vec![]));
        }
        let t = DomTree {
            list_disabled: false,
            unread: Vec::new(),
            nodes,
            root: Some(0),
        };
        let o = extract_select_options(&t, 0).unwrap();
        assert_eq!(o.first_options.len(), 5);
        assert_eq!(o.first_options[4], "... 2 more options...");
        assert_eq!(o.format_hint.as_deref(), Some("numeric"));
    }

    #[test]
    fn compound_components_follow_types() {
        let mut t = DomTree {
            list_disabled: false,
            unread: Vec::new(),
            nodes: vec![el("input", &[("type", "range"), ("min", "x")], vec![])],
            root: Some(0),
        };
        let mut s = SimplifiedNode::new(0);
        add_compound_components(&mut t, &mut s, 0);
        assert!(s.is_compound_component);
        assert_eq!(t.nodes[0].compound_children[0].valuemin, Some(PyNum::Float(0.0)));
        // date types add nothing and set no flag.
        let mut t = DomTree {
            list_disabled: false,
            unread: Vec::new(),
            nodes: vec![el("input", &[("type", "date")], vec![])],
            root: Some(0),
        };
        let mut s = SimplifiedNode::new(0);
        add_compound_components(&mut t, &mut s, 0);
        assert!(!s.is_compound_component);
        // select needs AX children.
        let mut t = DomTree {
            list_disabled: false,
            unread: Vec::new(),
            nodes: vec![el("select", &[], vec![])],
            root: Some(0),
        };
        let mut s = SimplifiedNode::new(0);
        add_compound_components(&mut t, &mut s, 0);
        assert!(!s.is_compound_component);
        t.nodes[0].ax_node = Some(AxNode {
            child_ids: Some(vec!["1".into()]),
            ..AxNode::default()
        });
        add_compound_components(&mut t, &mut s, 0);
        assert!(s.is_compound_component);
        assert_eq!(t.nodes[0].compound_children.len(), 2);
    }

    #[test]
    fn containment() {
        let p = DomRect::new(0.0, 0.0, 100.0, 100.0);
        assert!(is_contained(&DomRect::new(1.0, 1.0, 98.0, 98.0), &p, 0.99));
        assert!(!is_contained(&DomRect::new(50.0, 50.0, 100.0, 100.0), &p, 0.99));
        assert!(!is_contained(&DomRect::new(1.0, 1.0, 0.0, 10.0), &p, 0.99));
        assert!(is_propagating_element("a", None));
        assert!(is_propagating_element("a", Some("x")));
        assert!(!is_propagating_element("div", None));
        assert!(is_propagating_element("div", Some("button")));
    }
}
