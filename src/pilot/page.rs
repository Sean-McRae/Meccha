//! The page as the agent reads it: one line per control (`[12] button
//! "Save"`), text joined the way it is laid out, and what changed between
//! two such views.
//!
//! It renders the same capture the indexed DOM text comes from (the same
//! `[index]` numbers), but names each control the way the browser's
//! accessibility tree does, so a field carries its label, and states what an
//! agent acts on: the value, checked or not, disabled, the options.

use crate::browser::dom::clickable::is_interactive;
use crate::browser::dom::filter::{SimpIdx, SimplifiedTree};
use crate::browser::dom::selector_map::SelectorMap;
use crate::browser::dom::tree::{DomTree, NodeIdx, DOCUMENT_FRAGMENT_NODE, ELEMENT_NODE, TEXT_NODE};
use crate::browser::input::secret::is_secret;
use crate::browser::pyfmt::py_str;
use super::board::Placed;
use std::collections::HashMap;

/// Longest name or text printed for one control.
const NAME_CAP: usize = 120;
/// Longest single line of page text.
const TEXT_CAP: usize = 1_500;
/// Controls behind a cover that are listed.
const COVERED_SHOWN: usize = 20;
/// Options of a select printed in the page (dropdown_options has all).
const OPTIONS_SHOWN: usize = 12;
/// Characters of what is gone, in an answer.
const GONE: usize = 1_000;
/// Elements looked at to read one part of the page as a grid.
const GRID_SEARCH: usize = 1_500;
/// What a line that holds a whole grid calls itself.
const GRID: &str = "grid";
/// A changed grid longer than this shows only the rows that differ.
const GRID_WHOLE: usize = 1_500;
/// The value of a secret field that has one.
pub const FILLED: &str = "(filled)";

/// One line of the view.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Line {
    pub index: Option<u64>,
    pub depth: usize,
    /// Everything after the index: `button "Save" disabled`, or page text.
    pub text: String,
    /// What the control is (`button`, `textbox`, ...); empty for text.
    pub role: String,
    /// Its accessible name, or its text.
    pub name: String,
    /// Other words it can be recognised by: visible text, placeholder,
    /// title, id, name attribute.
    pub also: Vec<String>,
    /// It has the keyboard focus.
    pub focused: bool,
    /// What is typed into it is a secret.
    pub secret: bool,
    /// Row and column, for a control that is a cell of a grid.
    pub cell: Option<(usize, usize)>,
}

impl Line {
    fn plain(depth: usize, text: String) -> Line {
        Line { depth, text, ..Line::default() }
    }

    /// The line as printed.
    pub fn show(&self) -> String {
        let pad = "  ".repeat(self.depth);
        let focused = if self.focused { " focused" } else { "" };
        match self.index {
            Some(i) => format!("{pad}[{i}] {}{focused}", self.text),
            None => format!("{pad}{}", self.text.replace('\n', &format!("\n{pad}"))),
        }
    }

    /// Something to type into or choose from.
    pub fn is_field(&self) -> bool {
        matches!(
            self.role.as_str(),
            "textbox" | "searchbox" | "combobox" | "select" | "spinbutton" | "slider" | "file" | "date" | "time"
                | "datetime-local" | "month" | "week" | "color" | "password" | "checkbox" | "radio" | "switch" | "listbox"
        )
    }

    /// The same control in another render of the page.
    pub fn same_control(&self, o: &Line) -> bool {
        self.role == o.role && self.name == o.name && self.cell == o.cell
    }

    /// What it holds, as printed; nothing of a secret.
    pub fn value(&self) -> &str {
        let at = self.text.find(" = \"").map(|i| i + 4).filter(|_| !self.secret);
        at.and_then(|at| self.text[at..].rfind('"').map(|end| &self.text[at..at + end])).unwrap_or("")
    }

    /// Whatever the page shows of a secret now, its value is not repeated.
    pub fn conceal(&mut self) {
        self.secret = true;
        if let Some(at) = self.text.find(" = \"").map(|i| i + 4) {
            if let Some(end) = self.text[at..].rfind('"') {
                self.text.replace_range(at..at + end, FILLED);
            }
        }
    }
}

/// A capture, rendered.
#[derive(Debug, Clone, Default)]
pub struct View {
    pub url: String,
    pub title: String,
    /// The document this is (the main frame's loader), so a reload or a
    /// navigation is told from a change.
    pub document: String,
    /// What the server answered it with, where Chrome says so; 0 when nothing
    /// answered.
    pub status: Option<u16>,
    pub lines: Vec<Line>,
    pub pages_above: f64,
    pub pages_below: f64,
    /// The page itself listens to the keyboard.
    pub takes_keys: bool,
    /// Controls something opaque is painted over.
    pub covered: Vec<Line>,
    /// Controls that are cells of a grid: the grid's own line prints them.
    pub cells: Vec<Line>,
    /// There is a canvas or video: what it shows is not in the lines.
    pub pictures: bool,
    /// Where the largest of them are, as a click takes places.
    pub drawn: Vec<String>,
    /// What is on the page and not in the lines, each with why.
    pub unread: Vec<String>,
}

pub fn squash(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn cap(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        return s.to_string();
    }
    format!("{}…", s.chars().take(n).collect::<String>())
}

struct Render<'a> {
    tree: &'a DomTree,
    simp: &'a SimplifiedTree,
    out: Vec<Line>,
    /// Text not yet printed, and whether a cell boundary was crossed.
    run: String,
    covered: Vec<Line>,
    cells: Vec<Line>,
    pictures: bool,
}

impl Render<'_> {
    fn flush(&mut self, depth: usize, prefix: &str) {
        let t = squash(self.run.trim_matches(['|', ' ']));
        self.run.clear();
        // A lone separator or bullet says nothing; a lone digit does.
        let mut c = t.chars();
        if matches!((c.next(), c.next()), (None, _)) || matches!((t.chars().next(), t.chars().nth(1)), (Some(x), None) if !x.is_alphanumeric()) {
            return;
        }
        let whole = if t.chars().count() > TEXT_CAP { " (cut: read shows it whole)" } else { "" };
        self.out.push(Line::plain(depth, format!("{prefix}{}{whole}", cap(&t, TEXT_CAP))));
    }

    fn shown_text(&self, s: SimpIdx) -> Option<&str> {
        let sn = &self.simp.nodes[s];
        let n = self.tree.node(sn.original);
        let visible = n.snapshot.is_some() && n.is_visible == Some(true) && !sn.ignored_by_paint_order;
        (n.node_type == TEXT_NODE && visible).then(|| n.node_value.trim()).filter(|t| !t.is_empty())
    }

    /// The visible text under a control, without that of controls inside it.
    fn own_text(&self, s: SimpIdx, out: &mut String) {
        for &c in &self.simp.nodes[s].children {
            if let Some(t) = self.shown_text(c) {
                out.push(' ');
                out.push_str(t);
            } else if self.simp.nodes[c].selector_index.is_none() || self.merges(c) || self.layout(c) {
                let n = self.tree.node(self.simp.nodes[c].original);
                if n.tag == "img" {
                    if let Some(alt) = n.attr("alt").filter(|a| !a.is_empty()) {
                        out.push(' ');
                        out.push_str(alt);
                    }
                }
                self.own_text(c, out);
            }
        }
    }

    /// A listed wrapper that stands for the control inside it (a label
    /// around its checkbox): the control is printed, the wrapper is not.
    fn wraps_control(&self, s: SimpIdx) -> bool {
        let tag = self.tree.node(self.simp.nodes[s].original).tag.as_str();
        if tag != "label" && tag != "span" {
            return false;
        }
        fn listed(r: &Render, s: SimpIdx) -> usize {
            r.simp.nodes[s]
                .children
                .iter()
                .map(|&c| {
                    let own = r.simp.nodes[c].selector_index.is_some()
                        && matches!(r.tree.node(r.simp.nodes[c].original).tag.as_str(), "input" | "select" | "textarea");
                    usize::from(own) + listed(r, c)
                })
                .sum()
        }
        listed(self, s) == 1
    }

    /// Listed, but no more than its parent's text: a plain inline child with
    /// nothing of its own (a pointer cursor inherited from the parent).
    fn merges(&self, s: SimpIdx) -> bool {
        let n = self.tree.node(self.simp.nodes[s].original);
        matches!(n.tag.as_str(), "span" | "b" | "strong" | "em" | "i" | "small" | "svg" | "img" | "p" | "div")
            && !n.has_js_click_listener
            && n.attr("onclick").is_none()
            && n.attr("role").is_none()
            && n.attr("tabindex").is_none()
            && n.attr("contenteditable").is_none()
            && n.attr("title").is_none()
            && n.attr("aria-label").is_none()
    }

    /// Whether two controls in it are called the same, as those of rows are.
    fn holds_rows(&self, s: SimpIdx) -> bool {
        let mut seen = std::collections::HashSet::new();
        let mut left: Vec<SimpIdx> = self.simp.nodes[s].children.clone();
        while let Some(c) = left.pop() {
            let sn = &self.simp.nodes[c];
            let n = self.tree.node(sn.original);
            if sn.selector_index.is_some() && matches!(n.tag.as_str(), "button" | "a" | "input" | "select" | "textarea") {
                let name = n.ax_node.as_ref().and_then(|a| a.name.as_deref()).map(squash).unwrap_or_default();
                if !name.is_empty() && !seen.insert((n.tag.clone(), name)) {
                    return true;
                }
            }
            left.extend(sn.children.iter().copied());
        }
        false
    }

    /// Listed for its place in a table or list, or because it scrolls, and
    /// nothing an agent would click: shown as the content it is.
    fn layout(&self, s: SimpIdx) -> bool {
        let i = self.simp.nodes[s].original;
        let n = self.tree.node(i);
        let role = self.role(i);
        let holder = matches!(
            role.as_str(),
            "row" | "cell" | "gridcell" | "table" | "grid" | "rowgroup" | "columnheader" | "rowheader" | "list" | "listitem" | "clickable" | "label"
                | "main" | "region" | "group" | "form" | "article" | "paragraph" | "heading" | "navigation" | "search" | "toolbar" | "tablist" | "menu" | "tree"
        );
        // A list that listens for its rows is their list still: their texts tell
        // one row from the next.
        let handler = (n.has_js_click_listener || n.attr("onclick").is_some()) && !(holder && self.holds_rows(s))
            || n.attr("tabindex").is_some_and(|t| t.trim() != "-1")
            || n.attr("contenteditable").is_some_and(|v| v != "false")
            || n.snapshot.as_ref().is_some_and(|s| s.cursor_style.as_deref() == Some("pointer"));
        holder && !handler && !matches!(n.tag.as_str(), "a" | "button" | "input" | "select" | "textarea" | "summary" | "iframe" | "frame" | "canvas")
    }

    fn prop(&self, i: NodeIdx, name: &str) -> Option<String> {
        self.tree.node(i).ax_node.as_ref()?.property(name).filter(|v| !v.is_null()).map(py_str)
    }

    fn role(&self, i: NodeIdx) -> String {
        let n = self.tree.node(i);
        let ax = n.ax_node.as_ref().and_then(|a| a.role.as_deref()).unwrap_or("");
        let ty = n.attr("type").unwrap_or("").to_lowercase();
        if n.tag == "select" {
            return "select".into();
        }
        if n.tag == "input"
            && matches!(ty.as_str(), "file" | "date" | "time" | "datetime-local" | "month" | "week" | "color" | "password")
        {
            return ty;
        }
        if n.attr("contenteditable").is_some_and(|v| v != "false") && !matches!(ax, "textbox" | "searchbox" | "combobox") {
            return "textbox".into();
        }
        match ax {
            "" | "none" | "generic" | "presentation" | "ignored" => match n.tag.as_str() {
                "a" => "link".into(),
                "button" | "textarea" | "input" if ax.is_empty() => {
                    (if n.tag == "button" { "button" } else { "textbox" }).to_string()
                }
                "label" => "label".into(),
                "iframe" | "frame" => "iframe".into(),
                "canvas" => "canvas".into(),
                _ => "clickable".into(),
            },
            "LabelText" => "label".into(),
            "Iframe" | "IframePresentational" => "iframe".into(),
            "Canvas" => "canvas".into(),
            "DisclosureTriangle" => "summary".into(),
            "image" | "img" => "image".into(),
            // What the AX tree calls a container that is listed because it
            // can be clicked.
            r if r.chars().next().is_some_and(char::is_uppercase) => "clickable".into(),
            r => r.to_string(),
        }
    }

    fn control(&self, s: SimpIdx, depth: usize) -> Line {
        let sn = &self.simp.nodes[s];
        let i = sn.original;
        let n = self.tree.node(i);
        let role = self.role(i);
        let attr = |k: &str| n.attr(k).map(squash).filter(|v| !v.is_empty());
        let ax_name = n.ax_node.as_ref().and_then(|a| a.name.as_deref()).map(squash).unwrap_or_default();
        let mut own = String::new();
        let editable = role == "textbox" && !matches!(n.tag.as_str(), "input" | "textarea");
        self.own_text(s, &mut own);
        let own = squash(&own);
        let label = attr("aria-label");
        let fallback = || {
            [
                (!editable).then(|| own.clone()).filter(|t| !t.is_empty()),
                attr("alt"),
                attr("title"),
                attr("placeholder"),
                attr("name"),
                attr("id"),
                attr("data-testid"),
            ]
            .into_iter()
            .flatten()
            .next()
            .unwrap_or_default()
        };
        let title = attr("title");
        // A glyph for a name says less than its tooltip.
        let glyph = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).count() < 2;
        let ax_name = match &title {
            Some(t) if glyph(&ax_name) && !glyph(t) => t.clone(),
            _ => ax_name,
        };
        let mut name = if !ax_name.is_empty() { ax_name } else { label.clone().unwrap_or_else(fallback) };
        // A container's computed name is all its text; its own text (less
        // the controls inside it) is what tells it apart.
        if name.chars().count() > NAME_CAP && !own.is_empty() && own.chars().count() < name.chars().count() {
            name = own.clone();
        }
        let mut t = role.clone();
        if !name.is_empty() {
            t.push_str(&format!(" \"{}\"", cap(&name, NAME_CAP)));
        }
        let mut also: Vec<String> = Vec::new();
        let differs = |a: &str, b: &str| !a.is_empty() && !b.to_lowercase().contains(&a.to_lowercase());
        if !editable && differs(&own, &name) && n.tag != "select" && n.tag != "textarea" {
            t.push_str(&format!(" text \"{}\"", cap(&own, NAME_CAP)));
            also.push(own.clone());
        }
        let snap = n.snapshot.as_ref();
        let secret = is_secret(n.attr("type"), n.attr("autocomplete")) && matches!(n.tag.as_str(), "input" | "textarea");
        let value = if secret {
            let has = |v: Option<&String>| v.is_some_and(|v| !v.is_empty());
            let filled = has(n.ax_node.as_ref().and_then(|a| a.value.as_ref())) || has(snap.and_then(|s| s.input_value.as_ref()));
            filled.then(|| FILLED.to_string())
        } else if editable {
            Some(own.clone())
        } else if n.tag == "select" {
            n.ax_node.as_ref().and_then(|a| a.value.clone())
        } else if n.tag == "input" && matches!(role.as_str(), "checkbox" | "radio" | "button" | "switch" | "file") {
            None
        } else if matches!(n.tag.as_str(), "input" | "textarea") {
            snap.and_then(|s| s.input_value.clone()).or_else(|| attr("value"))
        } else {
            self.prop(i, "valuetext").or_else(|| attr("aria-valuenow"))
        };
        if let Some(v) = value.map(|v| squash(&v)).filter(|v| !v.is_empty()) {
            t.push_str(&format!(" = \"{}\"", cap(&v, 200)));
        } else if let Some(p) = attr("placeholder").filter(|p| *p != name) {
            t.push_str(&format!(" placeholder \"{}\"", cap(&p, 60)));
        }
        if let Some(p) = attr("placeholder") {
            also.push(p);
        }
        let on = |k: &str| self.prop(i, k).is_some_and(|v| v.eq_ignore_ascii_case("true"));
        if matches!(role.as_str(), "checkbox" | "radio" | "switch" | "menuitemcheckbox" | "menuitemradio") {
            let v = snap
                .and_then(|s| s.input_checked)
                .map(|b| b.to_string())
                .or_else(|| self.prop(i, "checked"))
                .or_else(|| attr("aria-checked"))
                .unwrap_or_default();
            t.push_str(match v.as_str() {
                "true" => " checked",
                "mixed" => " partly checked",
                _ => " unchecked",
            });
        }
        if n.tag != "select" {
            match self.prop(i, "expanded").as_deref() {
                Some("true" | "True") => t.push_str(" expanded"),
                Some("false" | "False") => t.push_str(" collapsed"),
                _ => {}
            }
        }
        if attr("aria-selected").as_deref() == Some("true") {
            t.push_str(" selected");
        }
        if attr("aria-current").is_some_and(|v| v != "false") {
            t.push_str(" current");
        }
        if self.prop(i, "pressed").is_some_and(|v| v.eq_ignore_ascii_case("true")) {
            t.push_str(" pressed");
        }
        for (k, word) in [("disabled", " disabled"), ("readonly", " readonly"), ("required", " required")] {
            if on(k) {
                t.push_str(word);
            }
        }
        if self.prop(i, "invalid").is_some_and(|v| !v.eq_ignore_ascii_case("false")) {
            t.push_str(" invalid");
        }
        if self.prop(i, "busy").is_some_and(|v| v.eq_ignore_ascii_case("true")) {
            t.push_str(" busy");
        }
        match role.as_str() {
            "date" => t.push_str(" (YYYY-MM-DD)"),
            "time" => t.push_str(" (HH:MM)"),
            "datetime-local" => t.push_str(" (YYYY-MM-DDTHH:MM)"),
            "month" => t.push_str(" (YYYY-MM)"),
            "week" => t.push_str(" (YYYY-W##)"),
            _ => {}
        }
        if matches!(role.as_str(), "spinbutton" | "slider" | "date" | "time" | "datetime-local" | "month") {
            for (k, aria) in [("min", "aria-valuemin"), ("max", "aria-valuemax"), ("step", "")] {
                if let Some(v) = attr(k).or_else(|| attr(aria)) {
                    t.push_str(&format!(" {k} {v}"));
                }
            }
        }
        if n.tag == "select" {
            let mut opts = Vec::new();
            self.options(i, &mut opts);
            if !opts.is_empty() {
                let more = opts.len().saturating_sub(OPTIONS_SHOWN);
                let shown: Vec<String> = opts.iter().take(OPTIONS_SHOWN).map(|o| cap(o, 40)).collect();
                t.push_str(&format!(" options {}", shown.join(" | ")));
                if more > 0 {
                    t.push_str(&format!(" | … {more} more (dropdown_options shows them)"));
                }
            }
        }
        if self.tree.should_show_scroll_info(i) && role != "iframe" {
            if let Some(info) = self.tree.scroll_info(i).filter(|f| f.pages_below > 0.0 || f.pages_above > 0.0) {
                t.push_str(&format!(" scrolls ({:.1} pages above, {:.1} below)", info.pages_above, info.pages_below));
            }
        }
        for k in ["title", "alt", "name", "id"] {
            if let Some(v) = attr(k).filter(|v| *v != name) {
                also.push(v);
            }
        }
        if let Some(l) = label.filter(|l| *l != name) {
            also.push(l);
        }
        Line { index: sn.selector_index, depth, text: t, role, name, also, focused: on("focused"), secret, cell: None }
    }

    fn options(&self, i: NodeIdx, out: &mut Vec<String>) {
        for &c in self.tree.children(i) {
            let n = self.tree.node(c);
            if n.tag == "option" {
                let t = squash(&self.tree.get_all_children_text(c));
                let t = if t.is_empty() { n.attr("label").unwrap_or("").to_string() } else { t };
                if !t.is_empty() {
                    out.push(t);
                }
            } else if n.node_type == ELEMENT_NODE {
                self.options(c, out);
            }
        }
    }

    /// A control as a cell of a board: a square, a key, a day. Not a field,
    /// which needs its own line, nor one with controls inside.
    fn cell(&self, s: SimpIdx) -> Option<(Placed, Line)> {
        let bounds = self.tree.node(self.simp.nodes[s].original).snapshot.as_ref()?.bounds?;
        let l = self.control(s, 0);
        if l.is_field() || l.role == "iframe" || self.holds_control(s) {
            return None;
        }
        let mut own = String::new();
        self.own_text(s, &mut own);
        let own = squash(&own);
        let fits = |t: &&str| t.chars().count() <= super::board::CELL_CAP;
        let mut text = Some(l.name.as_str()).filter(fits).or(Some(own.as_str()).filter(|t| !t.is_empty()).filter(fits))?.to_string();
        for state in l.text.rsplit('"').next().unwrap_or("").split(' ') {
            if matches!(state, "disabled" | "pressed" | "selected" | "current" | "expanded") {
                text = format!("{text} {state}").trim_start().to_string();
            }
        }
        Some((Placed { at: bounds, text, index: l.index }, l))
    }

    fn holds_control(&self, s: SimpIdx) -> bool {
        self.simp.nodes[s].children.iter().any(|&c| {
            self.simp.nodes[c].selector_index.is_some() && !self.merges(c) && !self.layout(c) || self.holds_control(c)
        })
    }

    /// The texts and plain controls under `s` with where they stand, or
    /// `None` when it holds anything that cannot be a cell.
    fn placed(&self, s: SimpIdx, out: &mut Vec<Placed>, cells: &mut Vec<Line>) -> Option<()> {
        for &c in &self.simp.nodes[s].children {
            if let Some(t) = self.shown_text(c) {
                let text = squash(t);
                // Prose: no need to look any further.
                if text.chars().count() > super::board::CELL_CAP {
                    return None;
                }
                let n = self.tree.node(self.simp.nodes[c].original);
                out.push(Placed { at: n.snapshot.as_ref()?.bounds?, text, index: None });
                continue;
            }
            let i = self.simp.nodes[c].original;
            if self.simp.nodes[c].selector_index.is_some() && !self.merges(c) && !self.layout(c) {
                let (at, line) = self.cell(c)?;
                // A board's squares are all of one kind.
                if cells.first().is_some_and(|l| l.role != line.role) {
                    return None;
                }
                out.push(at);
                cells.push(line);
                continue;
            }
            if matches!(self.tree.node(i).tag.as_str(), "iframe" | "frame") {
                return None;
            }
            self.placed(c, out, cells)?;
        }
        Some(())
    }

    /// What `s` holds, read as a grid, when it is laid out as one, and the
    /// controls that are its cells.
    fn grid(&self, s: SimpIdx) -> Option<(String, Vec<Line>)> {
        if self.simp.nodes[s].children.is_empty() {
            return None;
        }
        let (mut texts, mut cells) = (Vec::new(), Vec::new());
        self.placed(s, &mut texts, &mut cells)?;
        let (mut boxes, mut todo) = (Vec::new(), vec![self.simp.nodes[s].original]);
        let mut seen = 0;
        while let Some(i) = todo.pop() {
            seen += 1;
            if seen > GRID_SEARCH {
                return None;
            }
            // The empty ones too, which the simplified tree leaves out.
            for &c in self.tree.children(i).iter().rev() {
                todo.push(c);
            }
            let n = self.tree.node(i);
            if n.node_type == ELEMENT_NODE && n.is_visible == Some(true) {
                boxes.extend(n.snapshot.as_ref().and_then(|s| s.bounds));
            }
        }
        let board = super::board::read(&boxes, &texts)?;
        // Of two controls in one place, the one on top is the cell.
        cells.retain_mut(|l| {
            l.cell = board.cells.iter().find(|(i, _, _)| Some(*i) == l.index).map(|(_, r, c)| (*r, *c));
            l.also.extend(l.cell.map(|(r, c)| format!("row {r} column {c}")));
            l.cell.is_some()
        });
        let what = cells.first().map_or_else(String::new, |l| format!("[n] {}, ", l.role));
        Some((format!("grid of {} rows, {} columns ({what}· is empty):\n{}", board.rows, board.columns, board.text), cells))
    }

    fn children(&mut self, s: SimpIdx, depth: usize, prefix: &str) {
        for c in self.simp.nodes[s].children.clone() {
            self.node(c, depth, prefix);
        }
    }

    /// Print only the controls nested under a control (its text is in its
    /// own line already).
    fn nested(&mut self, s: SimpIdx, depth: usize) {
        for c in self.simp.nodes[s].children.clone() {
            let listed = self.simp.nodes[c].selector_index.is_some() && !self.merges(c) && !self.layout(c);
            let tag = self.tree.node(self.simp.nodes[c].original).tag.clone();
            if listed || tag == "iframe" || tag == "frame" {
                self.node(c, depth, "");
            } else {
                self.nested(c, depth);
            }
        }
    }

    fn node(&mut self, s: SimpIdx, depth: usize, prefix: &str) {
        let sn = &self.simp.nodes[s];
        let i = sn.original;
        let n = self.tree.node(i);
        if n.node_type == TEXT_NODE {
            if let Some(t) = self.shown_text(s) {
                let t = t.to_string();
                self.run.push(' ');
                self.run.push_str(&t);
            }
            return;
        }
        if n.node_type == DOCUMENT_FRAGMENT_NODE {
            self.children(s, depth, prefix);
            return;
        }
        if n.node_type != ELEMENT_NODE || sn.excluded_by_parent {
            self.children(s, depth, prefix);
            return;
        }
        if matches!(n.tag.as_str(), "canvas" | "video") {
            self.pictures = true;
        }
        if sn.ignored_by_paint_order && sn.selector_index.is_none() && n.is_visible == Some(true) && is_interactive(self.tree, i) {
            let l = self.control(s, 1);
            if !l.name.is_empty() && !self.layout(s) && l.role != "clickable" && l.role != "label" {
                // Its node number serves as its index: a click on it waits
                // for the cover to go, then says what it is.
                self.covered.push(Line { index: u64::try_from(n.backend_node_id).ok(), ..l });
            }
        }
        if sn.selector_index.is_some() && !self.wraps_control(s) && !self.layout(s) {
            self.flush(depth, prefix);
            let line = self.control(s, depth);
            let frame = line.role == "iframe";
            self.out.push(line);
            if frame {
                self.children(s, depth + 1, "");
                self.flush(depth + 1, "");
            } else {
                self.nested(s, depth + 1);
            }
            return;
        }
        let ax = n.ax_node.as_ref().and_then(|a| a.role.as_deref()).unwrap_or("");
        let role = n.attr("role").unwrap_or(ax);
        let region = match (role, n.tag.as_str()) {
            (_, "iframe" | "frame") => Some("iframe"),
            ("dialog" | "alertdialog", _) | (_, "dialog") => Some("dialog"),
            ("alert", _) => Some("alert"),
            ("menu" | "listbox" | "tree" | "tooltip", _) => Some(match role {
                "menu" => "menu",
                "listbox" => "listbox",
                "tree" => "tree",
                _ => "tooltip",
            }),
            _ => None,
        };
        if let Some(what) = region {
            self.flush(depth, prefix);
            let name = n
                .ax_node
                .as_ref()
                .and_then(|a| a.name.as_deref())
                .or_else(|| n.attr("aria-label"))
                .or_else(|| n.attr("title"))
                .map(squash)
                .unwrap_or_default();
            let at = self.out.len();
            self.children(s, depth + 1, "");
            self.flush(depth + 1, "");
            if self.out.len() > at || what == "iframe" {
                let name = if name.is_empty() { String::new() } else { format!(" \"{}\"", cap(&name, NAME_CAP)) };
                // One sentence stands beside what it is.
                if let (true, [one]) = (what != "iframe", &mut self.out[at..]) {
                    if one.index.is_none() && one.role.is_empty() && !one.text.contains('\n') {
                        *one = Line::plain(depth, format!("{what}{name}: {}", one.text));
                        return;
                    }
                }
                self.out.insert(at, Line::plain(depth, format!("{what}{name}:")));
            }
            return;
        }
        let heading = match n.tag.as_str() {
            "h1" => "# ",
            "h2" => "## ",
            "h3" => "### ",
            "h4" | "h5" | "h6" => "#### ",
            _ => "",
        };
        let display = n.snapshot.as_ref().and_then(|s| s.style("display")).unwrap_or("block").to_string();
        if n.tag == "img" {
            if let Some(alt) = n.attr("alt").map(squash).filter(|a| !a.is_empty()) {
                self.run.push_str(&format!(" (image: {})", cap(&alt, 80)));
            }
        }
        if display.starts_with("inline") || display == "contents" {
            self.children(s, depth, prefix);
            return;
        }
        if display == "table-cell" {
            if !self.run.trim().is_empty() {
                self.run.push_str(" |");
            }
            self.children(s, depth, prefix);
            return;
        }
        self.flush(depth, prefix);
        if let Some((text, cells)) = heading.is_empty().then(|| self.grid(s)).flatten() {
            self.cells.extend(cells);
            self.out.push(Line { depth, text, role: GRID.into(), ..Line::default() });
            return;
        }
        self.children(s, depth, heading);
        self.flush(depth, heading);
        if self.tree.should_show_scroll_info(i) && !matches!(n.tag.as_str(), "html" | "body") {
            if let Some(f) = self.tree.scroll_info(i).filter(|f| f.pages_below > 0.05 || f.pages_above > 0.05) {
                let text = format!("scroll area: {:.1} pages above, {:.1} below", f.pages_above, f.pages_below);
                let index = self.simp.nodes[s].selector_index;
                self.out.push(Line { index, depth, text, role: "scroll area".into(), ..Line::default() });
            }
        }
    }
}

impl View {
    /// Render a capture. `tail` is what the page's own index misses:
    /// frames it could not enter and elements clickable only by cursor, as
    /// `/state` lists them.
    pub fn of(map: &SelectorMap, tail: &str) -> View {
        let mut r = Render {
            tree: &map.tree,
            simp: &map.simp,
            out: Vec::new(),
            run: String::new(),
            covered: Vec::new(),
            cells: Vec::new(),
            pictures: false,
        };
        if let Some(root) = map.simp.root {
            r.node(root, 0, "");
            r.flush(0, "");
        }
        let (mut lines, covered, cells, mut pictures) = (without_labels(r.out), r.covered, r.cells, r.pictures);
        lines.extend(tail_lines(tail));
        // The simplified tree leaves out what has no text or control.
        pictures = pictures || map.tree.nodes.iter().any(|n| matches!(n.tag.as_str(), "canvas" | "video") && n.is_visible == Some(true));
        View {
            lines,
            covered,
            cells,
            pictures,
            unread: map.tree.unread.iter().map(|(name, why)| format!("{name} ({why})")).collect(),
            ..View::default()
        }
    }

    /// What is only drawn, and how it is seen.
    pub fn drawings(&self) -> String {
        let what = if self.drawn.is_empty() { "there is a canvas or video".to_string() } else { self.drawn.join("; ") };
        format!("({what}: shot shows it, and \"shot\":true in the params of an action shows with its answer what it drew)")
    }

    pub fn line(&self, index: u64) -> Option<&Line> {
        self.controls().find(|l| l.index == Some(index))
    }

    /// Every line, and the controls that are not lines of their own.
    pub fn controls(&self) -> impl Iterator<Item = &Line> {
        self.lines.iter().chain(&self.covered).chain(&self.cells)
    }

    /// The words of the page in its order, without what is the agent's: the
    /// numbers, kinds and states of its controls.
    pub fn words(&self) -> String {
        let lines = self.lines.iter().map(|l| if l.index.is_some() { [l.name.as_str(), l.value()].join(" ") } else { l.text.clone() });
        std::iter::once(self.title.clone()).chain(lines).collect::<Vec<_>>().join("\n")
    }

    /// The whole view within `budget` characters, and the call that shows the
    /// rest.
    pub fn show(&self, budget: usize) -> String {
        self.show_from(1, budget)
    }

    /// The same from its `from`th line on. What is hidden behind something
    /// comes after the lines of the page, and is counted on.
    pub fn show_from(&self, from: usize, budget: usize) -> String {
        let (first, all) = (from.max(1) - 1, self.lines.len());
        let mut out = String::new();
        let mut next = first.min(all);
        while let Some(s) = self.lines.get(next).map(Line::show).filter(|s| out.is_empty() || out.len() + s.len() < budget) {
            out.push_str(&s);
            out.push('\n');
            next += 1;
        }
        let more = |out: &mut String, left: usize, next: usize| {
            if left > 0 {
                out.push_str(&format!("… {left} more lines (state{{from:{}}} shows them)\n", next + 1));
            }
        };
        more(&mut out, all - next, next);
        if self.takes_keys {
            out.push_str("(the page takes the keyboard: send_keys)\n");
        }
        if self.pages_above > 0.05 || self.pages_below > 0.05 {
            out.push_str(&format!("({:.1} pages above, {:.1} below)\n", self.pages_above, self.pages_below));
        }
        // Asked for what comes after the page's own lines, all that fits.
        let begin = first.saturating_sub(all);
        let shown = if first == 0 { COVERED_SHOWN } else if next < all { 0 } else { usize::MAX };
        if shown > 0 && begin < self.covered.len() {
            out.push_str("behind what is on top of the page:\n");
            let mut at = begin;
            while let Some(s) = self.covered.get(at).map(Line::show).filter(|s| at - begin < shown && (first == 0 || at == begin || out.len() + s.len() < budget)) {
                out.push_str(&s);
                out.push('\n');
                at += 1;
            }
            more(&mut out, self.covered.len() - at, all + at);
        }
        if first > 0 && first >= all + self.covered.len() {
            out.push_str(&format!("(the page has {} lines now)\n", all + self.covered.len()));
        }
        out.trim_end().to_string()
    }
}

/// A field's line has its label: the label's own text beside it goes.
fn without_labels(lines: Vec<Line>) -> Vec<Line> {
    let bare = |s: &str| squash(s).trim_end_matches([':', '*', ' ']).to_lowercase();
    let is_label = |l: &Line, f: Option<&Line>| l.index.is_none() && f.is_some_and(|f| f.is_field() && !f.name.is_empty() && bare(&f.name) == bare(&l.text));
    let keep: Vec<bool> = (0..lines.len())
        .map(|i| !(is_label(&lines[i], lines.get(i + 1)) || i > 0 && is_label(&lines[i], lines.get(i - 1))))
        .collect();
    lines.into_iter().zip(keep).filter_map(|(l, k)| k.then_some(l)).collect()
}

/// `/state`'s extra sections as lines.
fn tail_lines(tail: &str) -> Vec<Line> {
    use std::sync::OnceLock;
    static FRAME: OnceLock<regex::Regex> = OnceLock::new();
    static ITEM: OnceLock<regex::Regex> = OnceLock::new();
    let frame = FRAME.get_or_init(|| regex::Regex::new(r#"^<cross-origin-frame url="(.*)">$"#).unwrap());
    let item = ITEM.get_or_init(|| {
        regex::Regex::new(r"^(\t?)\[(\d+)\]<([a-z0-9-]+)((?: (?:id|role|via|box)=[^\s>]*)*)\s*>?\s*(.*?)\s*(?:/?>)?$").unwrap()
    });
    let mut out = Vec::new();
    for l in tail.lines() {
        if l.starts_with("… ") {
            out.push(Line::plain(0, l.to_string()));
        } else if let Some(c) = frame.captures(l) {
            out.push(Line::plain(0, format!("iframe {}:", cap(&c[1], 100))));
        } else if let Some(c) = item.captures(l) {
            let attrs: HashMap<&str, &str> = c[4].split(' ').filter_map(|a| a.split_once('=')).collect();
            let role = match (attrs.get("role").copied(), &c[3]) {
                (Some(r), _) => r,
                (_, "a") => "link",
                (_, "input" | "textarea") => "textbox",
                (_, t @ ("button" | "select" | "summary" | "canvas")) => t,
                _ => "clickable",
            };
            let name = squash(&c[5]);
            out.push(Line {
                index: c[2].parse().ok(),
                depth: c[1].len(),
                text: if name.is_empty() { format!("{role} {}", attrs.get("id").unwrap_or(&"")) } else { format!("{role} \"{name}\"") },
                role: role.into(),
                name,
                also: attrs.get("id").map(|i| i.to_string()).into_iter().collect(),
                ..Line::default()
            });
        }
    }
    out
}

/// What is different in `new`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Change {
    /// Lines to show, in reading order.
    pub lines: Vec<Line>,
    /// Lines that were there and are gone.
    pub gone: Vec<String>,
    /// Lines of the new view that are neither new nor changed.
    pub kept: usize,
}

/// The rows of a large grid that differ from `old`, the same grid before.
fn rows_changed(old: &Line, new: &Line) -> Option<String> {
    if old.role != GRID || new.role != GRID || new.text.len() <= GRID_WHOLE {
        return None;
    }
    let (head, body) = new.text.split_once(":\n")?;
    let (was_head, was) = old.text.split_once(":\n")?;
    if head != was_head {
        return None;
    }
    let rows: Vec<String> =
        body.lines().zip(was.lines()).enumerate().filter(|(_, (a, b))| a != b).map(|(i, (a, _))| format!("row {}: {a}", i + 1)).collect();
    Some(format!("{head}, changed rows:\n{}", rows.join("\n")))
}

impl Change {
    pub fn between(old: &View, new: &View) -> Change {
        let key = |l: &Line| (l.index, l.text.clone());
        let mut had: HashMap<(Option<u64>, String), usize> = HashMap::new();
        for l in &old.lines {
            *had.entry(key(l)).or_default() += 1;
        }
        let mut out = Change::default();
        for l in &new.lines {
            match had.get_mut(&key(l)) {
                Some(n) if *n > 0 => {
                    *n -= 1;
                    out.kept += 1;
                }
                _ => out.lines.push(match old.lines.iter().find_map(|o| rows_changed(o, l)) {
                    Some(text) => Line { text, ..l.clone() },
                    None => l.clone(),
                }),
            }
        }
        // A control that is still there with another state is not gone, nor
        // is one a re-render gave a new number.
        let still: std::collections::HashSet<u64> = new.lines.iter().filter_map(|l| l.index).collect();
        let mut again: HashMap<&str, usize> = HashMap::new();
        for l in &out.lines {
            *again.entry(l.text.as_str()).or_default() += 1;
        }
        // A grid is shown whole as it now is, which says what left it.
        let grid = out.lines.iter().any(|l| l.role == GRID);
        for l in &old.lines {
            if grid && l.role == GRID {
                continue;
            }
            let Some(n) = had.get_mut(&key(l)).filter(|n| **n > 0) else { continue };
            *n -= 1;
            if l.index.is_some_and(|i| still.contains(&i)) {
                continue;
            }
            if let Some(n) = again.get_mut(l.text.as_str()).filter(|n| **n > 0) {
                *n -= 1;
                continue;
            }
            out.gone.push(l.text.clone());
        }
        out
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty() && self.gone.is_empty()
    }

    pub fn show(&self, budget: usize) -> String {
        let mut out = String::new();
        let mut left = 0;
        for l in &self.lines {
            let s = Line { depth: 0, ..l.clone() }.show();
            if left > 0 || out.len() + s.len() > budget {
                left += 1;
                continue;
            }
            out.push_str(&s);
            out.push('\n');
        }
        if left > 0 {
            out.push_str(&format!("… {left} more changed lines (state shows the page)\n"));
        }
        if !self.gone.is_empty() {
            let (mut shown, mut n) = (String::new(), 0);
            while let Some(g) = self.gone.get(n).map(|g| cap(g, 120)).filter(|g| n == 0 || shown.len() + g.len() < GONE) {
                shown.push_str(if n > 0 { "; " } else { "" });
                shown.push_str(&g);
                n += 1;
            }
            if n < self.gone.len() {
                shown.push_str(&format!("; … {} more lines that stood there before", self.gone.len() - n));
            }
            out.push_str(&format!("gone: {shown}\n"));
        }
        out.trim_end().to_string()
    }
}

