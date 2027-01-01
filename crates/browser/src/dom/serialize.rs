//! The text format of the indexed DOM (browser-use
//! `DOMTreeSerializer.serialize_tree`, `_build_attributes_string`,
//! `_get_child_image_context`; `SerializedDOMState.llm_representation`).

use super::filter::{SimpIdx, SimplifiedTree};
use super::py;
use super::tree::{DomTree, NodeIdx, DOCUMENT_FRAGMENT_NODE, ELEMENT_NODE, TEXT_NODE};
use indexmap::IndexMap;

/// browser-use `DEFAULT_INCLUDE_ATTRIBUTES` (verbatim, `checked` twice).
pub const DEFAULT_INCLUDE_ATTRIBUTES: [&str; 55] = [
    "title",
    "type",
    "checked",
    "id",
    "name",
    "role",
    "value",
    "placeholder",
    "data-date-format",
    "alt",
    "aria-label",
    "aria-expanded",
    "data-state",
    "aria-checked",
    "aria-valuemin",
    "aria-valuemax",
    "aria-valuenow",
    "aria-placeholder",
    "pattern",
    "min",
    "max",
    "minlength",
    "maxlength",
    "step",
    "accept",
    "multiple",
    "inputmode",
    "autocomplete",
    "aria-autocomplete",
    "list",
    "data-mask",
    "data-inputmask",
    "data-datepicker",
    "format",
    "expected_format",
    "contenteditable",
    "pseudo",
    "checked",
    "selected",
    "expanded",
    "pressed",
    "disabled",
    "invalid",
    "valuemin",
    "valuemax",
    "valuenow",
    "keyshortcuts",
    "haspopup",
    "multiselectable",
    "required",
    "valuetext",
    "level",
    "busy",
    "live",
    "ax_name",
];

/// The `llm_representation()` text when there is no tree.
pub const EMPTY_DOM_TEXT: &str = "Empty DOM tree (you might have to wait for the page to load)";

/// browser-use `MAX_CHILD_IMAGE_CONTEXTS`, `MAX_CHILD_IMAGE_DESCENDANTS`,
/// `MAX_IMAGE_CONTEXT_ATTRIBUTE_LENGTH`.
pub const MAX_CHILD_IMAGE_CONTEXTS: usize = 3;
pub const MAX_CHILD_IMAGE_DESCENDANTS: usize = 100;
pub const MAX_IMAGE_CONTEXT_ATTRIBUTE_LENGTH: usize = 4096;

/// browser-use `cap_text_length(text, max_length)`.
pub fn cap_text_length(text: &str, max_length: usize) -> String {
    if py::len(text) <= max_length {
        return text.to_string();
    }
    format!("{}...", py::head(text, max_length))
}

/// browser-use `DOMTreeSerializer._build_attributes_string(node,
/// include_attributes, text)`.
pub fn build_attributes_string(tree: &DomTree, i: NodeIdx, include: &[&str], text: &str) -> String {
    let node = tree.node(i);
    let mut out: IndexMap<String, String> = IndexMap::new();
    for (k, v) in &node.attributes {
        let v = py::strip(v);
        if include.contains(&k.as_str()) && !v.is_empty() {
            out.insert(k.clone(), v.to_string());
        }
    }
    if node.tag == "input" && !node.attributes.is_empty() {
        let itype = node.attr_or_empty("type").to_lowercase();
        let format_of = |t: &str| match t {
            "date" => Some("YYYY-MM-DD"),
            "time" => Some("HH:MM"),
            "datetime-local" => Some("YYYY-MM-DDTHH:MM"),
            "month" => Some("YYYY-MM"),
            "week" => Some("YYYY-W##"),
            _ => None,
        };
        if let Some(f) = format_of(&itype) {
            out.insert("format".into(), f.into());
        }
        if include.contains(&"placeholder") && !out.contains_key("placeholder") {
            if let Some(f) = format_of(&itype) {
                out.insert("placeholder".into(), f.into());
            } else if itype == "tel" && !out.contains_key("pattern") {
                out.insert("placeholder".into(), "123-456-7890".into());
            } else if itype == "text" || itype.is_empty() {
                let class_attr = node.attr_or_empty("class").to_lowercase();
                if node.attributes.contains_key("uib-datepicker-popup") {
                    let f = node.attr_or_empty("uib-datepicker-popup");
                    if !f.is_empty() {
                        out.insert("expected_format".into(), f.into());
                        out.insert("format".into(), f.into());
                    }
                } else if ["datepicker", "datetimepicker", "daterangepicker"]
                    .iter()
                    .any(|ind| class_attr.contains(ind))
                    || node.attributes.contains_key("data-datepicker")
                {
                    let f = node.attr_or_empty("data-date-format");
                    let f = if f.is_empty() { "mm/dd/yyyy" } else { f };
                    out.insert("placeholder".into(), f.into());
                    out.insert("format".into(), f.into());
                }
            }
        }
    }
    let is_password = node.tag == "input"
        && !node.attributes.is_empty()
        && crate::input::secret::is_secret(node.attr("type"), node.attr("autocomplete"));
    if let Some(props) = node.ax_node.as_ref().and_then(|a| a.properties.as_ref()) {
        for p in props {
            if !include.contains(&p.name.as_str()) || p.value.is_null() {
                continue;
            }
            if is_password && (p.name == "value" || p.name == "valuetext") {
                continue;
            }
            if let Some(b) = p.value.as_bool() {
                out.insert(p.name.clone(), if b { "true" } else { "false" }.into());
            } else {
                let s = py::strip(&py::str_of(&p.value)).to_string();
                if !s.is_empty() {
                    out.insert(p.name.clone(), s);
                }
            }
        }
    }
    if matches!(node.tag.as_str(), "input" | "textarea" | "select") {
        if is_password {
            out.shift_remove("value");
        } else if let Some(props) = node.ax_node.as_ref().and_then(|a| a.properties.as_ref()) {
            for p in props {
                if (p.name == "valuetext" || p.name == "value") && py::truthy(&p.value) {
                    let s = py::strip(&py::str_of(&p.value)).to_string();
                    if !s.is_empty() {
                        out.insert("value".into(), s);
                        break;
                    }
                }
            }
        }
    }
    if out.is_empty() {
        return String::new();
    }
    let ordered: Vec<&str> = include.iter().copied().filter(|k| out.contains_key(*k)).collect();
    if ordered.len() > 1 {
        let protected = ["format", "expected_format", "placeholder", "value", "aria-label", "title"];
        let mut remove: Vec<String> = Vec::new();
        let mut seen: std::collections::HashMap<String, String> = std::collections::HashMap::new();
        for k in ordered {
            let v = out[k].clone();
            if py::len(&v) > 5 {
                if seen.contains_key(&v) && !protected.contains(&k) {
                    remove.push(k.to_string());
                } else {
                    seen.insert(v, k.to_string());
                }
            }
        }
        for k in remove {
            out.shift_remove(&k);
        }
    }
    if let Some(role) = node.ax_node.as_ref().and_then(|a| a.role.as_deref()).filter(|r| !r.is_empty()) {
        if node.node_name == role {
            out.shift_remove("role");
        }
    }
    if out.get("type").is_some_and(|t| t.to_lowercase() == node.node_name.to_lowercase()) {
        out.shift_remove("type");
    }
    if out.get("invalid").is_some_and(|v| v.to_lowercase() == "false") {
        out.shift_remove("invalid");
    }
    if out
        .get("required")
        .is_some_and(|v| matches!(v.to_lowercase().as_str(), "false" | "0" | "no"))
    {
        out.shift_remove("required");
    }
    if out.contains_key("expanded") && out.contains_key("aria-expanded") {
        out.shift_remove("aria-expanded");
    }
    let text_l = py::strip(text).to_lowercase();
    for a in ["aria-label", "placeholder", "title"] {
        if out
            .get(a)
            .is_some_and(|v| !v.is_empty() && py::strip(v).to_lowercase() == text_l)
        {
            out.shift_remove(a);
        }
    }
    out.iter()
        .map(|(k, v)| {
            let capped = cap_text_length(v, 100);
            if capped.is_empty() {
                format!("{k}=''")
            } else {
                format!("{k}={capped}")
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The `normalize_src` helper of `_get_child_image_context`.
fn normalize_src(src: &str) -> String {
    if py::len(src) > MAX_IMAGE_CONTEXT_ATTRIBUTE_LENGTH {
        return String::new();
    }
    let clean: String = src
        .trim_matches(|c: char| (c as u32) <= 0x20)
        .chars()
        .filter(|c| !matches!(c, '\t' | '\n' | '\r'))
        .collect();
    if clean.to_lowercase().starts_with("data:") {
        return String::new();
    }
    let path = clean.split('?').next().unwrap_or("");
    let path = path.split('#').next().unwrap_or("").trim_end_matches('/');
    path.rsplit('/').next().unwrap_or("").to_string()
}

fn add_image_context(tree: &DomTree, i: NodeIdx, out: &mut Vec<String>) {
    let n = tree.node(i);
    if n.node_type != ELEMENT_NODE || n.tag != "img" {
        return;
    }
    let mut parts = Vec::new();
    for (attr, name) in [("alt", "image_alt"), ("title", "image_title"), ("aria-label", "image_label")] {
        let raw = n.attr_or_empty(attr);
        if py::len(raw) > MAX_IMAGE_CONTEXT_ATTRIBUTE_LENGTH {
            continue;
        }
        let v = py::strip(raw);
        if !v.is_empty() {
            parts.push(format!("{name}={}", cap_text_length(v, 100)));
        }
    }
    let src = normalize_src(n.attr_or_empty("src"));
    if !src.is_empty() {
        parts.push(format!("image_src={}", cap_text_length(&src, 100)));
    }
    if !parts.is_empty() {
        out.push(parts.join(" "));
    }
}

/// browser-use `DOMTreeSerializer._get_child_image_context(node)`.
pub fn get_child_image_context(tree: &DomTree, simp: &SimplifiedTree, s: SimpIdx) -> String {
    let mut ctx = Vec::new();
    add_image_context(tree, simp.nodes[s].original, &mut ctx);
    // Iterative pre-order DFS over simplified descendants.
    let mut iters: Vec<std::slice::Iter<'_, SimpIdx>> = vec![simp.nodes[s].children.iter()];
    let mut visited = 0usize;
    while !iters.is_empty() && visited < MAX_CHILD_IMAGE_DESCENDANTS && ctx.len() < MAX_CHILD_IMAGE_CONTEXTS {
        let Some(&cur) = iters.last_mut().and_then(|it| it.next()) else {
            iters.pop();
            continue;
        };
        visited += 1;
        add_image_context(tree, simp.nodes[cur].original, &mut ctx);
        if !simp.nodes[cur].children.is_empty() {
            iters.push(simp.nodes[cur].children.iter());
        }
    }
    ctx.join(" ")
}

fn shadow_prefix(tree: &DomTree, simp: &SimplifiedTree, s: SimpIdx) -> &'static str {
    if !simp.nodes[s].is_shadow_host {
        return "";
    }
    let closed = simp.nodes[s].children.iter().any(|&c| {
        let o = tree.node(simp.nodes[c].original);
        o.node_type == DOCUMENT_FRAGMENT_NODE
            && o.shadow_root_type.as_deref().is_some_and(|t| t.to_lowercase() == "closed")
    });
    if closed {
        "|SHADOW(closed)|"
    } else {
        "|SHADOW(open)|"
    }
}

fn compound_text(tree: &DomTree, i: NodeIdx) -> Option<String> {
    let comps = &tree.node(i).compound_children;
    if comps.is_empty() {
        return None;
    }
    let mut info = Vec::new();
    for c in comps {
        let mut parts = Vec::new();
        if !c.name.is_empty() {
            parts.push(format!("name={}", c.name));
        }
        if !c.role.is_empty() {
            parts.push(format!("role={}", c.role));
        }
        if let Some(v) = &c.valuemin {
            parts.push(format!("min={}", v.py_str()));
        }
        if let Some(v) = &c.valuemax {
            parts.push(format!("max={}", v.py_str()));
        }
        if let Some(v) = &c.valuenow {
            parts.push(format!("current={v}"));
        }
        if let Some(n) = c.options_count {
            parts.push(format!("count={n}"));
        }
        if let Some(opts) = c.first_options.as_ref().filter(|o| !o.is_empty()) {
            let shown: Vec<&str> = opts.iter().take(4).map(String::as_str).collect();
            parts.push(format!("options={}", shown.join("|")));
        }
        if let Some(h) = c.format_hint.as_ref().filter(|h| !h.is_empty()) {
            parts.push(format!("format={h}"));
        }
        if !parts.is_empty() {
            info.push(format!("({})", parts.join(",")));
        }
    }
    if info.is_empty() {
        None
    } else {
        Some(format!("compound_components={}", info.join(",")))
    }
}

fn join_nonempty(parts: Vec<String>) -> String {
    parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("\n")
}

/// browser-use `DOMTreeSerializer.serialize_tree(node,
/// include_attributes, depth)`.
pub fn serialize_tree(tree: &DomTree, simp: &SimplifiedTree, node: Option<SimpIdx>, include: &[&str], depth: usize) -> String {
    let Some(s) = node else {
        return String::new();
    };
    let sn = &simp.nodes[s];
    if sn.excluded_by_parent {
        return join_nonempty(
            sn.children
                .iter()
                .map(|&c| serialize_tree(tree, simp, Some(c), include, depth))
                .collect(),
        );
    }
    let o = sn.original;
    let orig = tree.node(o);
    let depth_str = "\t".repeat(depth);
    let mut next_depth = depth;
    let mut out: Vec<String> = Vec::new();
    if orig.node_type == ELEMENT_NODE {
        if !sn.should_display {
            return join_nonempty(
                sn.children
                    .iter()
                    .map(|&c| serialize_tree(tree, simp, Some(c), include, depth))
                    .collect(),
            );
        }
        if orig.tag == "svg" {
            let mut line = format!("{depth_str}{}", shadow_prefix(tree, simp, s));
            if sn.is_interactive {
                line.push_str(if sn.is_new { "*" } else { "" });
                line.push_str(&format!("[{}]", sn.selector_index.unwrap_or(0)));
            }
            line.push_str("<svg");
            let attrs = build_attributes_string(tree, o, include, "");
            if !attrs.is_empty() {
                line.push(' ');
                line.push_str(&attrs);
            }
            line.push_str(" /> <!-- SVG content collapsed -->");
            return line;
        }
        let is_any_scrollable = tree.is_any_scrollable(o);
        let show_scroll = tree.should_show_scroll_info(o);
        let upper = orig.tag.to_uppercase();
        if sn.is_interactive || is_any_scrollable || upper == "IFRAME" || upper == "FRAME" {
            next_depth += 1;
            let mut attrs = build_attributes_string(tree, o, include, "");
            if sn.is_interactive {
                let ctx = get_child_image_context(tree, simp, s);
                if !ctx.is_empty() {
                    if attrs.is_empty() {
                        attrs = ctx;
                    } else {
                        attrs = format!("{attrs} {ctx}");
                    }
                }
            }
            if let Some(c) = compound_text(tree, o) {
                if attrs.is_empty() {
                    attrs = c;
                } else {
                    attrs = format!("{attrs} {c}");
                }
            }
            let sp = shadow_prefix(tree, simp, s);
            let tag = &orig.tag;
            let mut line = if show_scroll && !sn.is_interactive {
                format!("{depth_str}{sp}|scroll element|<{tag}")
            } else if sn.is_interactive {
                let new_prefix = if sn.is_new { "*" } else { "" };
                let scroll_prefix = if show_scroll { "|scroll element[" } else { "[" };
                format!(
                    "{depth_str}{sp}{new_prefix}{scroll_prefix}{}]<{tag}",
                    sn.selector_index.unwrap_or(0)
                )
            } else if upper == "IFRAME" {
                format!("{depth_str}{sp}|IFRAME|<{tag}")
            } else if upper == "FRAME" {
                format!("{depth_str}{sp}|FRAME|<{tag}")
            } else {
                format!("{depth_str}{sp}<{tag}")
            };
            if !attrs.is_empty() {
                line.push(' ');
                line.push_str(&attrs);
            }
            line.push_str(" />");
            if show_scroll {
                let t = tree.get_scroll_info_text(o);
                if !t.is_empty() {
                    line.push_str(&format!(" ({t})"));
                }
            }
            out.push(line);
        }
    } else if orig.node_type == DOCUMENT_FRAGMENT_NODE {
        let closed = orig.shadow_root_type.as_deref().is_some_and(|t| t.to_lowercase() == "closed");
        out.push(format!("{depth_str}{}", if closed { "Closed Shadow" } else { "Open Shadow" }));
        next_depth += 1;
        for &c in &sn.children {
            let t = serialize_tree(tree, simp, Some(c), include, next_depth);
            if !t.is_empty() {
                out.push(t);
            }
        }
        if !sn.children.is_empty() {
            out.push(format!("{depth_str}Shadow End"));
        }
    } else if orig.node_type == TEXT_NODE {
        let visible = orig.snapshot.is_some() && orig.is_visible == Some(true);
        let clean = py::strip(&orig.node_value);
        if visible && !sn.ignored_by_paint_order && py::len(clean) > 1 {
            out.push(format!("{depth_str}{clean}"));
        }
    }
    if orig.node_type != DOCUMENT_FRAGMENT_NODE {
        for &c in &sn.children {
            let t = serialize_tree(tree, simp, Some(c), include, next_depth);
            if !t.is_empty() {
                out.push(t);
            }
        }
        if orig.node_type == ELEMENT_NODE && matches!(orig.tag.to_uppercase().as_str(), "IFRAME" | "FRAME") {
            if !orig.hidden_elements_info.is_empty() {
                let h = &orig.hidden_elements_info;
                out.push(format!("{depth_str}... ({} more elements below - scroll to reveal):", h.len()));
                for e in h {
                    out.push(format!(
                        "{depth_str}    <{}> \"{}\" ~{} pages down",
                        e.tag,
                        e.text,
                        e.pages.py_str()
                    ));
                }
            } else if orig.has_hidden_content {
                out.push(format!("{depth_str}... (more content below viewport - scroll to reveal)"));
            }
        }
    }
    out.join("\n")
}

/// browser-use `SerializedDOMState.llm_representation()` with the
/// default include list.
pub fn llm_representation(tree: &DomTree, simp: &SimplifiedTree) -> String {
    if simp.root.is_none() {
        return EMPTY_DOM_TEXT.to_string();
    }
    serialize_tree(tree, simp, simp.root, &DEFAULT_INCLUDE_ATTRIBUTES, 0)
}

#[cfg(test)]
mod tests {
    //! Golden serializer tests on hand-built enhanced trees (the full
    //! simplify -> optimize -> bbox -> index -> serialize pipeline).
    use super::*;
    use crate::dom::selector_map::serialize_accessible_elements;
    use crate::dom::snapshot::{DomRect, SnapshotNode};
    use crate::dom::tree::{AxNode, AxProperty, DomNode, HiddenElement, PyNum, DOCUMENT_NODE};
    use serde_json::json;
    use std::collections::HashSet;

    /// Builds a tree; nodes get distinct backend ids and boxes that never
    /// contain one another unless asked.
    struct B {
        nodes: Vec<DomNode>,
    }

    impl B {
        fn new() -> Self {
            let doc = DomNode {
                node_type: DOCUMENT_NODE,
                node_name: "#document".into(),
                tag: "#document".into(),
                backend_node_id: 1,
                session_id: Some("S".into()),
                children: Some(vec![]),
                ..DomNode::default()
            };
            B { nodes: vec![doc] }
        }

        fn add(&mut self, parent: NodeIdx, mut n: DomNode) -> NodeIdx {
            let i = self.nodes.len();
            n.backend_node_id = i as i64 + 1;
            n.session_id = Some("S".into());
            n.parent = Some(parent);
            self.nodes.push(n);
            if self.nodes[parent].node_type == DOCUMENT_FRAGMENT_NODE || self.nodes[i].node_type != DOCUMENT_FRAGMENT_NODE {
                self.nodes[parent].children.get_or_insert_with(Vec::new).push(i);
            } else {
                self.nodes[parent].shadow_roots.get_or_insert_with(Vec::new).push(i);
            }
            i
        }

        fn el(&mut self, parent: NodeIdx, tag: &str, attrs: &[(&str, &str)], rect: (f64, f64, f64, f64)) -> NodeIdx {
            let (x, y, w, h) = rect;
            self.add(
                parent,
                DomNode {
                    node_type: ELEMENT_NODE,
                    node_name: tag.to_uppercase(),
                    tag: tag.into(),
                    attributes: attrs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
                    is_visible: Some(true),
                    snapshot: Some(SnapshotNode {
                        bounds: Some(DomRect::new(x, y, w, h)),
                        ..SnapshotNode::default()
                    }),
                    children: Some(vec![]),
                    ..DomNode::default()
                },
            )
        }

        fn text(&mut self, parent: NodeIdx, t: &str) -> NodeIdx {
            self.add(
                parent,
                DomNode {
                    node_type: TEXT_NODE,
                    node_name: "#text".into(),
                    tag: "#text".into(),
                    node_value: t.into(),
                    is_visible: Some(true),
                    snapshot: Some(SnapshotNode::default()),
                    ..DomNode::default()
                },
            )
        }

        fn shadow(&mut self, host: NodeIdx, kind: &str) -> NodeIdx {
            self.add(
                host,
                DomNode {
                    node_type: DOCUMENT_FRAGMENT_NODE,
                    node_name: "#document-fragment".into(),
                    tag: "#document-fragment".into(),
                    shadow_root_type: Some(kind.into()),
                    children: Some(vec![]),
                    ..DomNode::default()
                },
            )
        }

        fn html(&mut self) -> NodeIdx {
            self.el(0, "html", &[], (0.0, 0.0, 1280.0, 800.0))
        }

        fn render(self) -> String {
            let tree = DomTree {
                list_disabled: false,
                unread: Vec::new(),
                nodes: self.nodes,
                root: Some(0),
            };
            serialize_accessible_elements(tree, &HashSet::new(), false, None).llm_representation()
        }
    }

    fn row(i: usize) -> (f64, f64, f64, f64) {
        (10.0, 10.0 + 70.0 * i as f64, 200.0, 50.0)
    }

    #[test]
    fn empty_tree_text() {
        let s = serialize_accessible_elements(DomTree::default(), &HashSet::new(), true, None);
        assert_eq!(s.llm_representation(), EMPTY_DOM_TEXT);
    }

    #[test]
    fn attribute_rules() {
        let mut b = B::new();
        let html = b.html();
        let pw = b.el(html, "input", &[("type", "password"), ("value", "secret"), ("name", "pw")], row(0));
        b.nodes[pw].ax_node = Some(AxNode {
            properties: Some(vec![AxProperty {
                name: "value".into(),
                value: json!("secret"),
            }]),
            ..AxNode::default()
        });
        // role kept: the AX role "button" never equals node_name "BUTTON".
        b.el(html, "button", &[("type", "submit"), ("role", "button")], row(1));
        // type equal to the tag is dropped; aria-label/title are protected.
        b.el(
            html,
            "button",
            &[("type", "BUTTON"), ("aria-label", "Close dialog"), ("title", "Close dialog")],
            row(2),
        );
        // Dedupe: the longer duplicate of a non-protected key goes.
        b.el(html, "input", &[("name", "username"), ("id", "username")], row(3));
        b.el(html, "input", &[("type", "date")], row(4));
        b.el(html, "input", &[("type", "tel")], row(5));
        b.el(html, "input", &[("class", "js-DatePicker"), ("data-date-format", "dd.mm.yy")], row(6));
        let v = b.el(html, "textarea", &[("value", "draft"), ("required", "false")], row(7));
        b.nodes[v].ax_node = Some(AxNode {
            properties: Some(vec![
                AxProperty {
                    name: "invalid".into(),
                    value: json!("false"),
                },
                AxProperty {
                    name: "required".into(),
                    value: json!(false),
                },
                AxProperty {
                    name: "valuetext".into(),
                    value: json!(" typed "),
                },
            ]),
            ..AxNode::default()
        });
        let long = "x".repeat(120);
        b.el(html, "a", &[("title", &long)], row(8));
        b.el(html, "input", &[("placeholder", "")], row(9));
        let out = b.render();
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines[0], "[3]<input type=password name=pw />");
        assert_eq!(lines[1], "[4]<button type=submit role=button />");
        assert_eq!(lines[2], "[5]<button aria-label=Close dialog title=Close dialog />");
        assert_eq!(lines[3], "[6]<input id=username />");
        assert_eq!(lines[4], "[7]<input type=date format=YYYY-MM-DD placeholder=YYYY-MM-DD />");
        assert_eq!(lines[5], "[8]<input type=tel placeholder=123-456-7890 />");
        assert_eq!(lines[6], "[9]<input placeholder=dd.mm.yy format=dd.mm.yy />");
        assert_eq!(lines[7], "[10]<textarea value=typed valuetext=typed />");
        assert_eq!(lines[8], format!("[11]<a title={}... />", "x".repeat(100)));
        assert_eq!(lines[9], "[12]<input />");
        assert_eq!(lines.len(), 10, "{out}");
    }

    #[test]
    fn svg_shadow_and_text_lines() {
        let mut b = B::new();
        let html = b.html();
        let div = b.el(html, "div", &[], row(0));
        let svg = b.el(div, "svg", &[("role", "img"), ("aria-label", "logo")], (300.0, 10.0, 60.0, 60.0));
        b.el(svg, "path", &[], (300.0, 10.0, 20.0, 20.0));
        b.text(div, "  Hello  world ");
        b.text(div, "x");
        let host = b.el(html, "div", &[("id", "host")], row(1));
        let sr = b.shadow(host, "open");
        b.el(sr, "button", &[], (10.0, 200.0, 100.0, 30.0));
        let host2 = b.el(html, "button", &[("id", "h2")], row(4));
        let sr2 = b.shadow(host2, "closed");
        b.text(sr2, "inside");
        let out = b.render();
        assert_eq!(
            out,
            "<svg role=img aria-label=logo /> <!-- SVG content collapsed -->\n\
             Hello  world\n\
             Open Shadow\n\
             \t[10]<button />\n\
             Shadow End\n\
             |SHADOW(closed)|[11]<button id=h2 />\n\
             \tClosed Shadow\n\
             \t\tinside\n\
             \tShadow End"
        );
    }

    #[test]
    fn compound_scroll_and_iframe_hints() {
        let mut b = B::new();
        let html = b.html();
        b.el(html, "input", &[("type", "range")], row(0));
        b.el(html, "input", &[("type", "number"), ("min", "1")], row(1));
        let list = b.el(html, "div", &[("id", "list")], row(2));
        b.nodes[list].snapshot.as_mut().unwrap().scroll_rects = Some(DomRect::new(0.0, 100.0, 200.0, 600.0));
        b.nodes[list].snapshot.as_mut().unwrap().client_rects = Some(DomRect::new(0.0, 0.0, 200.0, 200.0));
        b.text(list, "Item one");
        let frame = b.el(html, "iframe", &[], (10.0, 400.0, 50.0, 50.0));
        b.nodes[frame].hidden_elements_info = vec![
            HiddenElement {
                tag: "button".into(),
                text: "Buy".into(),
                pages: PyNum::Float(2.3),
            },
            HiddenElement {
                tag: "a".into(),
                text: "(no label)".into(),
                pages: PyNum::Int(0),
            },
        ];
        let frame2 = b.el(html, "frame", &[], (100.0, 400.0, 50.0, 50.0));
        b.nodes[frame2].has_hidden_content = true;
        let out = b.render();
        assert_eq!(
            out,
            "*[3]<input type=range compound_components=(name=Value,role=slider,min=0.0,max=100.0) />\n\
             *[4]<input type=number min=1 compound_components=(name=Increment,role=button),(name=Decrement,role=button),(name=Value,role=textbox,min=1.0) />\n\
             |scroll element[5]<div id=list /> (0.5 pages above, 1.5 pages below)\n\
             \tItem one\n\
             |scroll element|<iframe /> (scroll)\n\
             ... (2 more elements below - scroll to reveal):\n    <button> \"Buy\" ~2.3 pages down\n    <a> \"(no label)\" ~0 pages down\n\
             |FRAME|<frame />\n\
             ... (more content below viewport - scroll to reveal)"
        );
    }

    #[test]
    fn image_context_and_containment() {
        let mut b = B::new();
        let html = b.html();
        let a = b.el(html, "a", &[("href", "/"), ("id", "logo")], (10.0, 10.0, 100.0, 40.0));
        let img = b.el(
            a,
            "img",
            &[("src", " https://cdn.x.com/img/logo.png?v=2#f "), ("alt", "Acme")],
            (11.0, 11.0, 98.0, 38.0),
        );
        b.nodes[img].snapshot.as_mut().unwrap().cursor_style = Some("pointer".into());
        let btn = b.el(html, "button", &[], (10.0, 100.0, 100.0, 40.0));
        b.el(btn, "img", &[("src", "data:image/png;base64,xx"), ("title", "t")], (300.0, 300.0, 10.0, 10.0));
        let out = b.render();
        assert_eq!(
            out,
            "[3]<a id=logo image_alt=Acme image_src=logo.png />\n[5]<button image_title=t />"
        );
    }
}
