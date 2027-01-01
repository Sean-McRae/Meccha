//! The interactivity heuristic (browser-use
//! `ClickableElementDetector.is_interactive`). The first matching rule wins.

use super::py;
use super::tree::{DomTree, NodeIdx, ELEMENT_NODE};

const SEARCH_INDICATORS: [&str; 10] = [
    "search",
    "magnify",
    "glass",
    "lookup",
    "find",
    "query",
    "search-icon",
    "search-btn",
    "search-button",
    "searchbox",
];

const INTERACTIVE_TAGS: [&str; 9] = [
    "button", "input", "select", "textarea", "a", "details", "summary", "option", "optgroup",
];

const INTERACTIVE_ATTRIBUTES: [&str; 6] = ["onclick", "onmousedown", "onmouseup", "onkeydown", "onkeyup", "tabindex"];

const INTERACTIVE_ROLES: [&str; 16] = [
    "button",
    "link",
    "menuitem",
    "option",
    "radio",
    "checkbox",
    "tab",
    "textbox",
    "combobox",
    "slider",
    "spinbutton",
    "search",
    "searchbox",
    "row",
    "cell",
    "gridcell",
];

const INTERACTIVE_AX_ROLES: [&str; 17] = [
    "button",
    "link",
    "menuitem",
    "option",
    "radio",
    "checkbox",
    "tab",
    "textbox",
    "combobox",
    "slider",
    "spinbutton",
    "listbox",
    "search",
    "searchbox",
    "row",
    "cell",
    "gridcell",
];

const ICON_ATTRIBUTES: [&str; 5] = ["class", "role", "onclick", "data-action", "aria-label"];

/// browser-use `has_form_control_descendant` (nested helper of
/// `is_interactive`): an `input`/`select`/`textarea`
/// among element children and shadow roots, `max_depth` levels down.
pub fn has_form_control_descendant(tree: &DomTree, i: NodeIdx, max_depth: usize) -> bool {
    if max_depth == 0 {
        return false;
    }
    for c in tree.children_and_shadow_roots(i) {
        let n = tree.node(c);
        if n.node_type != ELEMENT_NODE {
            continue;
        }
        if matches!(n.tag.as_str(), "input" | "select" | "textarea") {
            return true;
        }
        if has_form_control_descendant(tree, c, max_depth - 1) {
            return true;
        }
    }
    false
}

/// browser-use `ClickableElementDetector.is_interactive(node)`.
pub fn is_interactive(tree: &DomTree, i: NodeIdx) -> bool {
    let node = tree.node(i);
    if node.node_type != ELEMENT_NODE {
        return false;
    }
    let tag = node.tag.as_str();
    if tag == "html" || tag == "body" {
        return false;
    }
    if node.has_js_click_listener {
        return true;
    }
    let upper = tag.to_uppercase();
    if upper == "IFRAME" || upper == "FRAME" {
        if let Some(b) = node.bounds() {
            if b.width > 100.0 && b.height > 100.0 {
                return true;
            }
        }
    }
    if tag == "label" {
        if node.attr("for").is_some_and(|f| !f.is_empty()) {
            return false;
        }
        if has_form_control_descendant(tree, i, 2) {
            return true;
        }
    }
    if tag == "span" && has_form_control_descendant(tree, i, 2) {
        return true;
    }
    if !node.attributes.is_empty() {
        let class_list = py::split(&py::lower(node.attr_or_empty("class"))).join(" ");
        if SEARCH_INDICATORS.iter().any(|ind| class_list.contains(ind)) {
            return true;
        }
        let element_id = py::lower(node.attr_or_empty("id"));
        if SEARCH_INDICATORS.iter().any(|ind| element_id.contains(ind)) {
            return true;
        }
        for (name, value) in &node.attributes {
            if name.starts_with("data-") {
                let v = py::lower(value);
                if SEARCH_INDICATORS.iter().any(|ind| v.contains(ind)) {
                    return true;
                }
            }
        }
    }
    if let Some(props) = node.ax_node.as_ref().and_then(|a| a.properties.as_ref()) {
        for p in props {
            let truthy = py::truthy(&p.value);
            match p.name.as_str() {
                "disabled" if truthy => {
                    return tree.list_disabled
                        && (INTERACTIVE_TAGS.contains(&tag) || node.attr("role").is_some_and(|r| INTERACTIVE_ROLES.contains(&r)))
                }
                "hidden" if truthy => return false,
                "focusable" | "editable" | "settable" if truthy => return true,
                "checked" | "expanded" | "pressed" | "selected" => return true,
                "required" | "autocomplete" if truthy => return true,
                "keyshortcuts" if truthy => return true,
                _ => {}
            }
        }
    }
    if INTERACTIVE_TAGS.contains(&tag) {
        return true;
    }
    if !node.attributes.is_empty() {
        if INTERACTIVE_ATTRIBUTES.iter().any(|a| node.attributes.contains_key(*a)) {
            return true;
        }
        if let Some(role) = node.attr("role") {
            if INTERACTIVE_ROLES.contains(&role) {
                return true;
            }
        }
    }
    if let Some(role) = node.ax_node.as_ref().and_then(|a| a.role.as_deref()).filter(|r| !r.is_empty()) {
        if INTERACTIVE_AX_ROLES.contains(&role) {
            return true;
        }
    }
    if let Some(b) = node.bounds() {
        if (10.0..=50.0).contains(&b.width)
            && (10.0..=50.0).contains(&b.height)
            && !node.attributes.is_empty()
            && ICON_ATTRIBUTES.iter().any(|a| node.attributes.contains_key(*a))
        {
            return true;
        }
    }
    node.snapshot.as_ref().and_then(|s| s.cursor_style.as_deref()) == Some("pointer")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::snapshot::{DomRect, SnapshotNode};
    use crate::dom::tree::{AxNode, AxProperty, DomNode, TEXT_NODE};
    use serde_json::{json, Value};

    fn el(tag: &str, attrs: &[(&str, &str)]) -> DomNode {
        DomNode {
            node_type: ELEMENT_NODE,
            node_name: tag.to_uppercase(),
            tag: tag.into(),
            attributes: attrs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            ..DomNode::default()
        }
    }

    fn one(n: DomNode) -> bool {
        let t = DomTree {
            list_disabled: false,
            unread: Vec::new(),
            nodes: vec![n],
            root: Some(0),
        };
        is_interactive(&t, 0)
    }

    fn ax(props: &[(&str, Value)], role: Option<&str>) -> Option<AxNode> {
        Some(AxNode {
            role: role.map(str::to_string),
            properties: Some(
                props
                    .iter()
                    .map(|(n, v)| AxProperty {
                        name: n.to_string(),
                        value: v.clone(),
                    })
                    .collect(),
            ),
            ..AxNode::default()
        })
    }

    #[test]
    fn rules_in_order() {
        assert!(!one(el("body", &[("onclick", "x")])));
        let mut d = el("div", &[]);
        d.has_js_click_listener = true;
        assert!(one(d));
        // label with `for` is final even with a pointer cursor.
        let mut l = el("label", &[("for", "q")]);
        l.snapshot = Some(SnapshotNode {
            cursor_style: Some("pointer".into()),
            ..SnapshotNode::default()
        });
        assert!(!one(l));
        // search indicators are substrings.
        assert!(one(el("div", &[("class", "Findings  big")])));
        assert!(one(el("div", &[("data-x", "MagnifyIt")])));
        // AX disabled beats the interactive tag.
        let mut b = el("button", &[]);
        b.ax_node = ax(&[("disabled", json!(true))], None);
        assert!(!one(b));
        // 'checked' counts by presence alone.
        let mut c = el("div", &[]);
        c.ax_node = ax(&[("checked", json!(false))], None);
        assert!(one(c));
        // focusable false is not decisive; the tag decides.
        let mut a = el("a", &[]);
        a.ax_node = ax(&[("focusable", json!(false))], None);
        assert!(one(a));
        assert!(one(el("div", &[("tabindex", "-1")])));
        assert!(one(el("div", &[("role", "gridcell")])));
        assert!(!one(el("div", &[("role", "Button")])));
        let mut lb = el("div", &[]);
        lb.ax_node = ax(&[], Some("listbox"));
        assert!(one(lb));
        let mut icon = el("i", &[("class", "x")]);
        icon.snapshot = Some(SnapshotNode {
            bounds: Some(DomRect::new(0.0, 0.0, 20.0, 50.0)),
            ..SnapshotNode::default()
        });
        assert!(one(icon));
        let mut big = el("div", &[]);
        big.snapshot = Some(SnapshotNode {
            bounds: Some(DomRect::new(0.0, 0.0, 200.0, 200.0)),
            cursor_style: Some("pointer".into()),
            ..SnapshotNode::default()
        });
        assert!(one(big));
        let mut iframe = el("iframe", &[]);
        iframe.snapshot = Some(SnapshotNode {
            bounds: Some(DomRect::new(0.0, 0.0, 101.0, 101.0)),
            ..SnapshotNode::default()
        });
        assert!(one(iframe));
        let mut text = el("x", &[]);
        text.node_type = TEXT_NODE;
        assert!(!one(text));
    }

    #[test]
    fn span_with_nested_form_control() {
        let mut span = el("span", &[]);
        span.children = Some(vec![1]);
        let mut inner = el("b", &[]);
        inner.children = Some(vec![2]);
        let input = el("input", &[]);
        let t = DomTree {
            list_disabled: false,
            unread: Vec::new(),
            nodes: vec![span, inner, input],
            root: Some(0),
        };
        assert!(is_interactive(&t, 0));
    }
}
