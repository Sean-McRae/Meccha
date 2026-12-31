//! A window as it is read: one line per control (`[12] button "Save"`), text
//! as it stands between them, which control a description means, and what
//! changed between two such views.

use crate::{Can, Node, Rect, Tree};
use std::collections::HashMap;

/// Longest name or value printed for one control that is out of view.
const NAME: usize = 140;
/// What is in view is told whole: a text or a name longer than this does not
/// fit on a screen. What is cut says so, and `find` tells all of it.
const TEXT: usize = 4_000;
/// Of what is written in a field, which may go on far below what is seen.
const VALUE: usize = 1_200;
/// More lines than this, and the new view is easier to read than the changes.
const CHANGES: usize = 40;

/// One line of the view.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Line {
    pub index: Option<u32>,
    pub depth: usize,
    /// Everything after the index.
    pub text: String,
    pub role: String,
    pub name: String,
    /// Other words it can be recognised by.
    pub also: Vec<String>,
    /// The control it stands for.
    pub node: String,
    pub rect: Rect,
    pub disabled: bool,
    /// Something to type into or choose from.
    pub field: bool,
    pub away: bool,
    /// The words it stands with, those of its row, and the control that says
    /// the first of them.
    pub with: Vec<String>,
    pub head: String,
    /// Others in the window are called the same.
    pub alike: bool,
    /// All it says, where `text` has only a part of it.
    pub whole: Option<String>,
}

impl Line {
    pub fn show(&self) -> String {
        let pad = "  ".repeat(self.depth);
        match self.index {
            Some(i) => format!("{pad}[{i}] {}", self.text),
            None => format!("{pad}{}", self.text),
        }
    }

    /// The same control where the window was built anew.
    pub fn same(&self, o: &Line) -> bool {
        self.role == o.role && self.name == o.name && (!self.name.is_empty() || self.also == o.also)
    }
}

/// A window's controls, as they are read.
#[derive(Clone, Debug, Default)]
pub struct View {
    pub window: u64,
    pub lines: Vec<Line>,
    /// What is there but not in view.
    pub away: Vec<Line>,
    /// Not even all that is in view could be read in time.
    pub cut: bool,
    pub old: usize,
    /// So many more are there, at least, and were not read yet.
    pub rest: usize,
    /// What is in view moved while it was read.
    pub went: bool,
    /// So many are there that never said what they are.
    pub mute: usize,
    /// There is a page of which nothing is told: a browser names what it holds
    /// some time after it shows it.
    pub blank: bool,
}

/// What it is, whatever it can do: listed with an index.
pub(crate) const WORKS: &[&str] = &[
    "button", "split button", "toggle button", "checkbox", "switch", "radio button", "combo box", "text box", "password box", "link", "list item", "menu item", "slider", "spinner", "tab",
    "tree item", "row", "cell", "column header", "icon", "document", "calendar",
];
/// Fields: something to type into or choose from.
const FIELDS: &[&str] = &["checkbox", "switch", "radio button", "combo box", "text box", "password box", "slider", "spinner", "document"];
/// Nobody works in these by name: the window's own actions and scrolling do it.
const LEFT_OUT: &[&str] = &["scroll bar", "title bar", "separator", "thumb", "caret", "tooltip"];
const TEXTS: &[&str] = &["text", "label", "paragraph", "heading", "image", "static"];
/// What holds parts that are read as one line.
pub const ROWS: &[&str] = &["row", "list item", "tree item"];
/// Named, these say what the controls below them are about.
const PARTS: &[&str] = &["group", "tool bar", "list", "tree", "table", "menu", "menu bar", "tab list", "status bar", "window", "dialog", "progress bar"];

pub fn squash(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn cap(s: &str, most: usize) -> String {
    let n = s.chars().count();
    if n <= most {
        s.to_string()
    } else {
        format!("{}… ({n} characters)", s.chars().take(most).collect::<String>())
    }
}

/// Where a text is cut: how to get all of it.
const ALL: &str = ": find with words of it tells all)";

/// `"text"` on one line, line breaks visible.
fn quoted(s: &str, most: usize) -> String {
    let flat: String = s.trim_end_matches(['\r', '\n']).replace("\r\n", "\n").chars().map(|c| if c == '\n' || c == '\r' { '⏎' } else { c }).filter(|c| !c.is_control() && !matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')).collect();
    let n = flat.chars().count();
    if n <= most {
        return format!("\"{flat}\"");
    }
    // The end is where typing goes on.
    let (head, tail) = (most * 2 / 3, most / 3);
    format!("\"{}\" … \"{}\" ({n} characters{ALL}", flat.chars().take(head).collect::<String>(), flat.chars().skip(n - tail).collect::<String>())
}

fn state(n: &Node) -> String {
    let mut out = String::new();
    let mut say = |s: &str| {
        out.push(' ');
        out.push_str(s);
    };
    match (n.checked, n.mixed) {
        (_, true) => say("half checked"),
        (Some(true), _) => say("checked"),
        (Some(false), _) => say("not checked"),
        _ => {}
    }
    if n.selected == Some(true) {
        say("selected");
    }
    match n.open {
        Some(true) => say("open"),
        Some(false) => say("closed"),
        None => {}
    }
    if n.disabled {
        say("disabled");
    }
    if n.fixed && matches!(n.role.as_str(), "text box" | "document") {
        say("read-only");
    }
    if n.focused {
        say("focused");
    }
    out
}

/// How much of a name is told, and of what is written in it.
fn room(n: &Node) -> (usize, usize) {
    if n.away { (NAME, NAME) } else { (TEXT, VALUE) }
}

fn describe(n: &Node, name: &str, cells: &[String]) -> String {
    let mut out = n.role.clone();
    if n.secret {
        out = "password box".into();
    }
    if !name.is_empty() || !cells.is_empty() {
        let mut parts: Vec<String> = Vec::new();
        if !name.is_empty() {
            parts.push(name.to_string());
        }
        parts.extend(cells.iter().cloned());
        out.push(' ');
        out.push_str(&quoted(&parts.join(" | "), if cells.is_empty() { room(n).0 } else { room(n).0.max(NAME * 2) }));
    }
    if n.secret {
        out.push_str(if n.value.as_deref().unwrap_or("").is_empty() { "" } else { " (filled)" });
    } else if let Some(v) = n.value.as_deref().filter(|v| !v.is_empty() && squash(v) != name && !cells.iter().any(|c| c == v)) {
        out.push_str(" = ");
        out.push_str(&quoted(v, if n.focused { VALUE } else { room(n).1 }));
        if let Some((low, high)) = n.range.filter(|(l, h)| h > l) {
            out.push_str(&format!(" of {low} to {high}"));
        }
    } else if n.role == "text box" && !n.disabled {
        out.push_str(" empty");
    }
    out.push_str(&state(n));
    if !n.keys.is_empty() {
        out.push_str(&format!(" ({})", squash(&n.keys)));
    }
    out
}

/// Names a program gives its parts that say something: `closeButton`.
fn telling(own: &str) -> bool {
    own.chars().filter(|c| c.is_alphabetic()).count() >= 3 && !own.contains('-') && own.len() < 40 && !own.contains("Object") && !own.starts_with("Microsoft.")
}

/// The words of a node that only tells something.
pub fn says(n: &Node) -> String {
    let words = TEXTS.contains(&n.role.as_str());
    if words || n.role == "cell" || n.role == "text box" && n.fixed {
        squash(n.value.as_deref().filter(|v| !v.is_empty() && !words).unwrap_or(&n.name))
    } else if ROWS.contains(&n.role.as_str()) {
        squash(&n.name)
    } else {
        String::new()
    }
}

/// What stands around the controls of a window.
struct Around<'a> {
    nodes: &'a [Node],
    up: Vec<Option<usize>>,
    /// Where what a node holds ends.
    end: Vec<usize>,
    /// The words inside a button are its own.
    inside: Vec<bool>,
    texts: Vec<usize>,
}

impl<'a> Around<'a> {
    fn new(nodes: &'a [Node]) -> Around<'a> {
        let mut a = Around { nodes, up: vec![None; nodes.len()], end: vec![nodes.len(); nodes.len()], inside: vec![false; nodes.len()], texts: Vec::new() };
        let mut open: Vec<usize> = Vec::new();
        for (i, n) in nodes.iter().enumerate() {
            while let Some(&o) = open.last().filter(|&&o| nodes[o].depth >= n.depth) {
                a.end[o] = i;
                open.pop();
            }
            a.up[i] = open.last().copied();
            let own = |p: &Node| WORKS.contains(&p.role.as_str()) && !ROWS.contains(&p.role.as_str()) && p.role != "cell" && p.role != "document";
            a.inside[i] = a.up[i].is_some_and(|p| a.inside[p] || own(&nodes[p]));
            open.push(i);
            if !a.inside[i] && !n.away && !n.rect.empty() && TEXTS.contains(&n.role.as_str()) && !n.name.trim().is_empty() {
                a.texts.push(i);
            }
        }
        a
    }

    /// The words a control stands with, and the node of the first: those in
    /// the nearest place around it that has any and holds no other like it,
    /// else those on its line.
    fn with(&self, i: usize) -> (Vec<String>, String) {
        let me = &self.nodes[i];
        let own = squash(&me.name);
        let like = |j: usize| j != i && self.nodes[j].role == me.role && self.nodes[j].name == me.name;
        let gather = |all: &mut dyn Iterator<Item = usize>| {
            let mut out: (Vec<String>, String) = Default::default();
            for j in all {
                let said = says(&self.nodes[j]);
                if said.is_empty() || said == own || out.0.contains(&said) || out.0.len() >= 6 {
                    continue;
                }
                if out.0.is_empty() {
                    out.1.clone_from(&self.nodes[j].id);
                }
                out.0.push(said);
            }
            out
        };
        let mut up = self.up[i];
        while let Some(p) = up {
            let whole = ["window", "dialog", "document", "list", "table", "tree", "menu", "menu bar", "tool bar", "tab list", "status bar"];
            if whole.contains(&self.nodes[p].role.as_str()) || self.end[p] - p > 80 || (p + 1..self.end[p]).any(like) {
                break;
            }
            let mut found = gather(&mut (p + 1..self.end[p]).filter(|j| !(i..self.end[i]).contains(j) && !self.inside[*j]));
            if found.0.is_empty() {
                found = gather(&mut std::iter::once(p));
            }
            if !found.0.is_empty() {
                return found;
            }
            up = self.up[p];
        }
        if me.away || me.rect.empty() {
            return Default::default();
        }
        let level = |o: &Node| (o.rect.y * 2 + o.rect.h - me.rect.y * 2 - me.rect.h).abs() <= me.rect.h.max(o.rect.h);
        let mut on: Vec<usize> = self.texts.iter().copied().filter(|&j| level(&self.nodes[j]) && !(i..self.end[i]).contains(&j)).collect();
        if on.is_empty() {
            return Default::default();
        }
        // Between the others like it on the same line.
        let beside: Vec<Rect> = (0..self.nodes.len()).filter(|&j| like(j) && !self.nodes[j].rect.empty() && level(&self.nodes[j])).map(|j| self.nodes[j].rect).collect();
        let from = beside.iter().filter(|r| r.x < me.rect.x).map(|r| r.x + r.w).max().unwrap_or(i32::MIN);
        let to = beside.iter().filter(|r| r.x > me.rect.x).map(|r| r.x).min().unwrap_or(i32::MAX);
        on.retain(|&j| self.nodes[j].rect.x >= from && self.nodes[j].rect.x < to);
        on.sort_by_key(|&j| self.nodes[j].rect.x);
        // What is said before it is its own, what follows only where nothing is.
        if on.first().is_some_and(|&j| self.nodes[j].rect.x < me.rect.x) {
            on.retain(|&j| self.nodes[j].rect.x < me.rect.x);
        }
        gather(&mut on.into_iter())
    }
}

/// These are told by their own name, or are a window's only one.
const ALONE: &[&str] = &["menu item", "tab", "document", "column header", "calendar"];

impl View {
    /// `number` gives a control the index it had before, or a new one.
    pub fn of(window: u64, tree: &Tree, number: &mut dyn FnMut(&Node) -> u32) -> View {
        let nodes = &tree.nodes;
        let mut view = View { window, cut: tree.cut, old: tree.old, went: tree.went, mute: tree.mute, rest: tree.rest, ..View::default() };
        let around = Around::new(nodes);
        // (depth in the tree, depth as shown, its name)
        let mut above: Vec<(usize, usize, String)> = Vec::new();
        let mut said = vec![false; nodes.len()];
        let mut i = 0;
        while i < nodes.len() {
            let n = &nodes[i];
            let end = (i + 1..nodes.len()).find(|&j| nodes[j].depth <= n.depth).unwrap_or(nodes.len());
            let empty = |v: &str| v.trim().is_empty() || v.contains("://");
            view.blank |= n.role == "document" && !n.away && !n.can(Can::Set) && end == i + 1 && n.value.as_deref().is_none_or(empty);
            if LEFT_OUT.contains(&n.role.as_str()) {
                i = end;
                continue;
            }
            i += 1;
            if said[i - 1] {
                continue;
            }
            while above.last().is_some_and(|(d, _, _)| *d >= n.depth) {
                above.pop();
            }
            let depth = above.last().map_or(0, |(_, d, _)| d + 1);
            let mut name = squash(&n.name);
            let works = n.secret || WORKS.contains(&n.role.as_str()) || n.can(Can::Press) || n.can(Can::Toggle) || n.can(Can::Set) && !n.fixed;
            let text = TEXTS.contains(&n.role.as_str());
            if !works && (name.is_empty() || !text && !PARTS.contains(&n.role.as_str())) && n.value.as_deref().unwrap_or("").is_empty() {
                continue;
            }
            // The words inside a button or beside a list's item are its own.
            if text && !works && above.last().is_some_and(|(_, _, a)| a.contains(&name)) {
                continue;
            }
            let mut cells = Vec::new();
            if works {
                let row = ROWS.contains(&n.role.as_str());
                // What a page holds are lines of their own, unless all of its
                // text is told with it.
                let page = n.role == "document";
                let whole = n.value.as_deref().filter(|v| page && v.chars().count() <= room(n).1).map(squash).unwrap_or_default();
                for j in i..end {
                    let c = &nodes[j];
                    let words = TEXTS.contains(&c.role.as_str());
                    if !words && !(row && (c.role == "cell" || c.role == "text box" && c.fixed) && c.role != n.role) {
                        continue;
                    }
                    let own = squash(c.value.as_deref().filter(|v| !v.is_empty() && !words).unwrap_or(&c.name));
                    said[j] = !page || whole.contains(&own);
                    if page {
                        continue;
                    }
                    if !own.is_empty() && !name.contains(&own) && !cells.contains(&own) {
                        cells.push(own);
                    }
                }
                if name.is_empty() && cells.is_empty() {
                    name = if !n.help.trim().is_empty() { squash(&n.help) } else if telling(&n.own) { n.own.clone() } else { String::new() };
                }
                // A place that is only there to hold others.
                if name.is_empty() && cells.is_empty() && n.value.is_none() && !FIELDS.contains(&n.role.as_str()) && end > i && !n.focused {
                    continue;
                }
            }
            let (with, head) = if !works || ALONE.contains(&n.role.as_str()) {
                Default::default()
            } else if ROWS.contains(&n.role.as_str()) {
                (cells.clone(), String::new())
            } else {
                around.with(i - 1)
            };
            let line = Line {
                index: works.then(|| number(n)),
                depth,
                text: if works || !text { describe(n, &name, &cells) } else { quoted(&name, room(n).0.max(NAME * 4)).trim_matches('"').to_string() },
                whole: None,
                role: if n.secret { "password box".into() } else { n.role.clone() },
                also: [n.help.as_str(), n.own.as_str()].iter().map(|s| squash(s)).chain(cells.iter().cloned()).chain((!cells.is_empty()).then(|| cells.join(" "))).filter(|s| !s.is_empty() && *s != name).collect(),
                name: name.clone(),
                node: n.id.clone(),
                rect: n.rect,
                disabled: n.disabled,
                field: n.secret || FIELDS.contains(&n.role.as_str()),
                away: n.away,
                with,
                head,
                alike: false,
            };
            let long = line.text.ends_with(ALL) || line.text.contains(&format!("{ALL} "));
            let line = Line { whole: (long && !n.secret).then(|| std::iter::once(name.clone()).chain(cells.iter().cloned()).chain(n.value.clone()).filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n")), ..line };
            if n.away {
                view.away.push(Line { depth: 0, ..line });
                continue;
            }
            above.push((n.depth, depth, std::iter::once(name).chain(cells).collect::<Vec<_>>().join(" ")));
            view.lines.push(line);
        }
        let mut count: HashMap<(String, String), u32> = HashMap::new();
        let mut all: Vec<&mut Line> = view.lines.iter_mut().chain(&mut view.away).filter(|l| l.index.is_some()).collect();
        for l in &all {
            *count.entry((l.role.clone(), l.name.clone())).or_default() += 1;
        }
        for l in &mut all {
            l.alike = count.get(&(l.role.clone(), l.name.clone())).is_some_and(|n| *n > 1);
        }
        view
    }

    pub fn line(&self, index: u32) -> Option<&Line> {
        self.lines.iter().chain(&self.away).find(|l| l.index == Some(index))
    }

    /// The lines as text, from line `from` on, up to about `budget` characters.
    pub fn show(&self, from: usize, budget: usize) -> String {
        let mut out = String::new();
        for (i, l) in self.lines.iter().enumerate().skip(from) {
            let line = l.show();
            if out.len() + line.len() > budget && i > from {
                out.push_str(&format!("… {} more lines: state{{\"from\":{i}}}, or find{{\"query\":…}}\n", self.lines.len() - i));
                break;
            }
            out.push_str(&line);
            out.push('\n');
        }
        let hidden = self.away.iter().filter(|l| l.index.is_some()).count();
        let texts = self.away.len() - hidden;
        if hidden > 0 && texts == 0 {
            out.push_str(&format!("({hidden} more controls are out of view: find names them, and acting on one brings it into view)\n"));
        } else if texts > 0 {
            let controls = if hidden > 0 { format!("{hidden} more controls and ") } else { String::new() };
            out.push_str(&format!("({controls}{texts} more texts are out of view: find looks through them, scroll shows them, and acting on a control brings it into view)\n"));
        }
        out.push_str(&self.lacks());
        if self.rest > 0 {
            out.push_str(&format!("(at least {} more are out of view and being read: find looks through all of them)\n", self.rest));
        }
        if self.lines.is_empty() && hidden == 0 && self.rest == 0 && !self.cut {
            out.push_str("(this window names no controls: look with screenshot and act by point)\n");
        }
        out
    }

    pub fn mutes(&self) -> String {
        format!("({} controls are there that do not say what they are: their program did not answer for them. Look with screenshot)\n", self.mute)
    }

    /// What may be wrong with this view, in a line each.
    fn lacks(&self) -> String {
        let mut out = String::new();
        if self.old > 0 {
            out.push_str(&format!("({} of these are from the look before: this program answers slowly. Acting on one asks it anew first)\n", self.old));
        }
        if self.cut {
            out.push_str("(some of what is in view may be missing here: this program answers slowly. Look with screenshot, or state again in a moment)\n");
        } else if self.went {
            out.push_str("(this was changing while it was read: what came or moved meanwhile may be missing here. state reads it anew)\n");
        }
        if self.mute > 0 {
            out.push_str(&self.mutes());
        }
        if self.blank {
            out.push_str("(the page in it does not say yet what it holds: look with screenshot, or state again in a moment)\n");
        }
        out
    }

    /// What is different from `before`, as lines; `None` when nothing is.
    pub fn since(&self, before: &View, budget: usize) -> Option<String> {
        let key = |l: &Line| l.index.map_or_else(|| format!("\"{}", l.text), |i| i.to_string());
        let mut old: HashMap<String, (usize, &Line)> = HashMap::new();
        for l in &before.lines {
            old.entry(key(l)).or_insert((0, l)).0 += 1;
        }
        let mut out = Vec::new();
        for l in &self.lines {
            match old.get_mut(&key(l)) {
                Some((n, was)) if *n > 0 => {
                    *n -= 1;
                    if was.text != l.text {
                        out.push(format!("~ {}", Line { depth: 0, ..l.clone() }.show()));
                    }
                }
                _ => out.push(format!("+ {}", Line { depth: 0, ..l.clone() }.show())),
            }
        }
        // What a look may have missed is not said to be gone.
        for l in before.lines.iter().filter(|_| !self.cut) {
            if let Some((n, _)) = old.get_mut(&key(l)).filter(|(n, _)| *n > 0) {
                *n -= 1;
                out.push(format!("- {}", Line { depth: 0, ..l.clone() }.show()));
            }
        }
        if out.is_empty() {
            return (self.cut || self.blank && !before.blank).then(|| self.lacks());
        }
        if out.len() > CHANGES && out.len() * 2 > self.lines.len() {
            return Some(format!("The window as it now is:\n{}", self.show(0, budget * 2)));
        }
        let mut text = String::new();
        for (i, l) in out.iter().enumerate() {
            if text.len() + l.len() > budget {
                text.push_str(&format!("… {} more changes: state shows all\n", out.len() - i));
                break;
            }
            text.push_str(l);
            text.push('\n');
        }
        Some(text + &self.lacks())
    }
}

/// What kind of control would do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Want {
    Any,
    /// To type into.
    Field,
    /// To set: also what is only on or off.
    Set,
}

#[derive(Debug, PartialEq)]
pub enum Picked<'a> {
    One(&'a Line),
    Many(Vec<&'a Line>),
    None,
}

/// Words people put around a name, and what they mean by them.
const ROLE_WORDS: &[(&str, &[&str])] = &[
    ("button", &["button", "split button", "toggle button", "menu item"]),
    ("link", &["link"]),
    ("field", &["text box", "combo box", "spinner", "document", "password box"]),
    ("input", &["text box", "combo box", "spinner", "document"]),
    ("textbox", &["text box", "document"]),
    ("box", &["text box", "checkbox", "combo box"]),
    ("checkbox", &["checkbox", "switch"]),
    ("radio", &["radio button"]),
    ("switch", &["switch", "checkbox", "toggle button"]),
    ("toggle", &["switch", "checkbox", "toggle button", "button"]),
    ("dropdown", &["combo box", "split button", "button"]),
    ("combobox", &["combo box"]),
    ("list", &["combo box", "list"]),
    ("slider", &["slider"]),
    ("tab", &["tab"]),
    ("menu", &["menu item", "button"]),
    ("menuitem", &["menu item"]),
    ("item", &["list item", "tree item", "menu item", "row"]),
    ("row", &["row", "list item"]),
    ("cell", &["cell"]),
    ("file", &["list item", "row", "icon"]),
    ("folder", &["list item", "tree item", "row", "icon"]),
    ("icon", &["icon", "button", "list item", "image"]),
    ("option", &["list item", "radio button", "menu item"]),
];

const ROLE_PHRASES: &[(&str, &str)] = &[
    ("radio button", "radio"),
    ("check box", "checkbox"),
    ("combo box", "combobox"),
    ("text box", "field"),
    ("text field", "field"),
    ("password box", "field"),
    ("input field", "field"),
    ("drop down", "dropdown"),
    ("dropdown menu", "dropdown"),
    ("menu item", "menuitem"),
    ("list item", "item"),
    ("tree item", "item"),
    ("split button", "button"),
    ("toggle button", "toggle"),
];

/// A description, taken apart.
struct Wanted {
    full: String,
    bare: String,
    roles: &'static [&'static str],
}

/// As names are compared: no case, no dots or access marks at the end.
fn low(s: &str) -> String {
    squash(&s.replace('&', "")).to_lowercase().trim_end_matches(['…', '.', ':', '*']).trim_end().to_string()
}

fn wanted(q: &str) -> Wanted {
    let q = squash(q);
    // `button "Save"`, as the view prints it.
    if let Some((role, rest)) = q.split_once(" \"") {
        if let Some((name, _)) = rest.split_once('"') {
            let said = ROLE_PHRASES.iter().find(|(p, _)| p.eq_ignore_ascii_case(role)).map_or(role.to_lowercase(), |(_, w)| w.to_string());
            if let Some((_, roles)) = ROLE_WORDS.iter().find(|(w, _)| *w == said) {
                return Wanted { full: low(name), bare: low(name), roles };
            }
        }
    }
    let full = low(q.trim_matches(['"', '\'', '“', '”', '„']));
    let mut said = full.clone();
    for (two, one) in ROLE_PHRASES {
        if let Some(rest) = full.strip_suffix(two).filter(|r| r.ends_with(' ')) {
            said = format!("{rest}{one}");
        } else if let Some(rest) = full.strip_prefix(two).filter(|r| r.starts_with(' ')) {
            said = format!("{one}{rest}");
        }
    }
    let words: Vec<&str> = said.split(' ').collect();
    let word = |w: &str| ROLE_WORDS.iter().find(|(r, _)| *r == w);
    let (mut bare, mut roles) = (full.clone(), &[][..]);
    if words.len() > 1 {
        if let Some((_, r)) = word(words[words.len() - 1]) {
            (bare, roles) = (words[..words.len() - 1].join(" "), r);
        } else if let Some((_, r)) = word(words[0]) {
            (bare, roles) = (words[1..].join(" "), r);
        }
        bare = bare.strip_prefix("the ").unwrap_or(&bare).trim_matches(['"', '\'', '“', '”', '„']).to_string();
    }
    Wanted { full, bare, roles }
}

/// `near` is the last text above the control; `label` the same when nothing
/// stands between them.
fn score(l: &Line, near: &str, label: &str, w: &Wanted) -> Option<u8> {
    let name = low(&l.name);
    // A field without a name goes by its label.
    if name.is_empty() && l.field && !label.is_empty() {
        if label == w.full {
            return Some(0);
        }
        if label == w.bare {
            return Some(2);
        }
    }
    let also: Vec<String> = l.also.iter().map(|a| low(a)).collect();
    if !name.is_empty() && name == w.full {
        return Some(0);
    }
    if also.contains(&w.full) {
        return Some(1);
    }
    if !name.is_empty() && name == w.bare || also.contains(&w.bare) {
        return Some(2);
    }
    // One that is called something else, as a list by what is chosen in it.
    if l.field && !label.is_empty() && (label == w.full || label == w.bare) {
        return Some(3);
    }
    let any = |f: &dyn Fn(&str) -> bool| f(&name) || also.iter().any(|a| f(a));
    for q in [&w.full, &w.bare] {
        if any(&|n| n.starts_with(q.as_str())) {
            return Some(4);
        }
    }
    for q in [&w.full, &w.bare] {
        if any(&|n| n.contains(q.as_str())) {
            return Some(5);
        }
    }
    // `Delete Invoice 47`: the control's own word and what stands beside it.
    let words: Vec<&str> = w.bare.split(' ').filter(|x| !x.is_empty()).collect();
    if words.len() > 1 {
        let own = format!("{name} {}", also.join(" "));
        let has = |text: &str, x: &str| text.split(|c: char| !c.is_alphanumeric() && c != '.' && c != '-').any(|t| t == x);
        let mine = words.iter().filter(|x| has(&own, x)).count();
        if mine > 0 && words.iter().all(|x| has(&own, x) || has(near, x)) {
            return Some(6);
        }
    }
    None
}

impl<'a> Picked<'a> {
    /// None where one that was not read yet could fit better: it is called
    /// just so, and this one only begins like that or has it somewhere.
    pub fn sure(self, view: &View, q: &str) -> Picked<'a> {
        let part = |l: &Line| {
            let (w, name) = (wanted(q), low(&l.name));
            let is = |s: &str| s == w.full || s == w.bare;
            // Several words, each of them said by it or beside it.
            let all = || w.bare.contains(' ') && !name.contains(&w.bare) && !l.also.iter().any(|a| low(a).contains(&w.bare));
            l.away || !(is(&name) || l.also.iter().any(|a| is(&low(a))) || l.field && name.is_empty() || all())
        };
        let open = view.rest > 0
            && match &self {
                Picked::One(l) => part(l),
                Picked::Many(ls) => ls.iter().any(|l| part(l)),
                Picked::None => false,
            };
        if open { Picked::None } else { self }
    }
}

impl View {
    /// The control `q` describes: one in view before one that is not, a
    /// control before mere text.
    pub fn pick(&self, q: &str, want: Want) -> Picked<'_> {
        let w = wanted(q);
        if w.full.is_empty() {
            return Picked::None;
        }
        let (mut near, mut label) = (String::new(), String::new());
        let mut best: Vec<(u8, &Line)> = Vec::new();
        for l in self.lines.iter().chain(&self.away) {
            if let Some(s) = score(l, &near, &label, &w).filter(|_| want == Want::Any || l.field || want == Want::Set && matches!(l.role.as_str(), "toggle button" | "menu item")) {
                // Mere text only when nothing that works fits as well.
                best.push((s * 4 + if l.away { 2 } else { 0 } + u8::from(l.index.is_none()), l));
            }
            label = if l.index.is_none() { low(&l.text) } else { String::new() };
            if l.index.is_none() {
                near.clone_from(&label);
            }
        }
        let Some(top) = best.iter().map(|(s, _)| *s).min() else { return Picked::None };
        let mut hits: Vec<&Line> = best.iter().filter(|(s, _)| *s == top).map(|(_, l)| *l).collect();
        let mut narrow = |f: &dyn Fn(&Line) -> bool| {
            if hits.len() > 1 && hits.iter().any(|l| f(l)) {
                hits.retain(|l| f(l));
            }
        };
        narrow(&|l| w.roles.contains(&l.role.as_str()));
        narrow(&|l| l.role != "image");
        narrow(&|l| !l.disabled);
        // A list inside a list repeats the item: the innermost is meant.
        if let [a, b] = hits.as_slice() {
            if a.name == b.name && a.role == b.role && b.depth > a.depth && a.rect.meet(&b.rect) == b.rect && !b.rect.empty() {
                return Picked::One(b);
            }
        }
        match hits.as_slice() {
            [l] => Picked::One(l),
            _ => Picked::Many(hits),
        }
    }

    /// Everything that has to do with `q`, best first.
    pub fn find(&self, q: &str) -> Vec<&Line> {
        let w = wanted(q);
        let (mut near, mut label) = (String::new(), String::new());
        let mut hits: Vec<(u8, usize, &Line)> = Vec::new();
        for (at, l) in self.lines.iter().chain(&self.away).enumerate() {
            let found = score(l, &near, &label, &w).or_else(|| (!w.bare.is_empty() && low(l.whole.as_ref().unwrap_or(&l.text)).contains(&w.bare)).then_some(7)).or_else(|| (w.roles.contains(&l.role.as_str()) && w.bare == w.full).then_some(8));
            if let Some(s) = found {
                hits.push((s, at, l));
            }
            label = if l.index.is_none() { low(&l.text) } else { String::new() };
            if l.index.is_none() {
                near.clone_from(&label);
            }
        }
        // `button`, `text box`: all of a kind.
        if hits.is_empty() {
            let kind = ROLE_PHRASES.iter().find(|(p, _)| *p == w.full).map_or(w.full.as_str(), |(_, k)| k);
            if let Some((_, roles)) = ROLE_WORDS.iter().find(|(r, _)| *r == kind.trim_end_matches('s')) {
                hits = self.lines.iter().chain(&self.away).enumerate().filter(|(_, l)| roles.contains(&l.role.as_str())).map(|(at, l)| (9, at, l)).collect();
            }
        }
        hits.sort_by_key(|(s, at, _)| (*s, *at));
        hits.into_iter().map(|(_, _, l)| l).collect()
    }

    /// Whether the window says this somewhere.
    pub fn says(&self, text: &str) -> bool {
        let t = squash(text).to_lowercase();
        self.lines.iter().any(|l| squash(l.whole.as_ref().unwrap_or(&l.text)).to_lowercase().contains(&t) || l.also.iter().any(|a| a.to_lowercase().contains(&t)))
    }

    /// The text before a control: what tells it from others of its name.
    pub fn before(&self, line: &Line) -> String {
        let mut near = "";
        for l in &self.lines {
            if std::ptr::eq(l, line) {
                break;
            }
            if l.index.is_none() {
                near = &l.text;
            }
        }
        cap(near, 60)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn node(depth: usize, role: &str, name: &str) -> Node {
        Node { id: format!("{role}:{name}:{depth}"), depth, role: role.into(), name: name.into(), rect: Rect::new(10, 10, 50, 20), ..Node::default() }
    }

    fn view(nodes: Vec<Node>) -> View {
        let mut seen: Vec<String> = Vec::new();
        let mut number = |n: &Node| {
            if let Some(at) = seen.iter().position(|s| *s == n.id) {
                return at as u32 + 1;
            }
            seen.push(n.id.clone());
            seen.len() as u32
        };
        View::of(1, &Tree { nodes, ..Tree::default() }, &mut number)
    }

    fn dialog() -> Vec<Node> {
        vec![
            node(0, "window", "Save as"),
            node(1, "title bar", "Save as"),
            node(2, "button", "Close"),
            node(1, "pane", ""),
            node(2, "label", "File name:"),
            Node { value: Some("a.txt".into()), focused: true, can: vec![Can::Set], ..node(2, "text box", "") },
            Node { checked: Some(false), ..node(2, "checkbox", "Wrap lines") },
            Node { can: vec![Can::Press], keys: "Alt+S".into(), ..node(2, "button", "&Save") },
            node(3, "text", "Save"),
            Node { disabled: true, ..node(2, "button", "Save all") },
            Node { away: true, ..node(2, "button", "Help") },
        ]
    }

    #[test]
    fn a_window_reads_as_short_lines() {
        let v = view(dialog());
        assert_eq!(
            v.show(0, 5_000),
            "window \"Save as\"\n  File name:\n  [1] text box = \"a.txt\" focused\n  [2] checkbox \"Wrap lines\" not checked\n  [3] button \"&Save\" (Alt+S)\n  [4] button \"Save all\" disabled\n(1 more controls are out of view: find names them, and acting on one brings it into view)\n"
        );
        assert!(v.show(0, 60).contains("more lines: state{\"from\":"), "{}", v.show(0, 60));
    }

    #[test]
    fn rows_are_one_line_with_their_cells() {
        let v = view(vec![
            node(0, "list", "Items"),
            Node { selected: Some(true), ..node(1, "list item", "Report.docx") },
            Node { value: Some("Report.docx".into()), fixed: true, ..node(2, "text box", "Name") },
            Node { value: Some("12 KB".into()), fixed: true, ..node(2, "text box", "Size") },
            node(2, "button", "Share"),
        ]);
        assert_eq!(v.show(0, 5_000), "list \"Items\"\n  [1] list item \"Report.docx | 12 KB\" selected\n    [2] button \"Share\"\n");
    }

    #[test]
    fn a_control_is_told_by_what_it_stands_with() {
        let at = |mut n: Node, id: &str, x: i32, y: i32| {
            (n.id, n.rect) = (id.into(), Rect::new(x, y, 80, 20));
            n
        };
        // Each row in a pane of its own.
        let row = |i: i32| [at(node(1, "pane", ""), &format!("p{i}"), 0, i * 30), at(node(2, "text", &format!("Request {i}")), &format!("t{i}"), 0, i * 30), at(node(2, "button", "Accept"), &format!("b{i}"), 200, i * 30), at(node(3, "text", "Accept"), &format!("c{i}"), 200, i * 30)];
        let v = view([vec![node(0, "window", "Requests")], row(1).to_vec(), row(2).to_vec()].concat());
        let told: Vec<_> = v.lines.iter().filter(|l| l.role == "button").map(|l| (l.with.join("|"), l.head.as_str(), l.alike)).collect();
        assert_eq!(told, [("Request 1".to_string(), "t1", true), ("Request 2".to_string(), "t2", true)]);
        // All side by side in the window, two to a line.
        let flat = |i: i32, x: i32, y: i32| [at(node(1, "label", &format!("Request {i}")), &format!("t{i}"), x, y), at(node(1, "button", "Accept"), &format!("b{i}"), x + 100, y + 3)];
        let v = view([vec![node(0, "window", "Requests")], flat(1, 0, 30).to_vec(), flat(2, 300, 30).to_vec(), flat(3, 0, 60).to_vec()].concat());
        assert_eq!(v.lines.iter().filter(|l| l.role == "button").map(|l| l.with.join("|")).collect::<Vec<_>>(), ["Request 1", "Request 2", "Request 3"]);
    }

    #[test]
    fn a_secret_is_never_shown() {
        let v = view(vec![Node { secret: true, value: Some("hunter2".into()), ..node(0, "text box", "Password") }]);
        assert_eq!(v.show(0, 500), "[1] password box \"Password\" (filled)\n");
    }

    #[test]
    fn a_description_finds_its_control() {
        let v = view(dialog());
        let one = |q: &str| match v.pick(q, Want::Any) {
            Picked::One(l) => l.index,
            other => panic!("{q}: {other:?}"),
        };
        assert_eq!(one("Save"), Some(3));
        assert_eq!(one("save button"), Some(3));
        assert_eq!(one("button \"Save all\""), Some(4));
        assert_eq!(one("wrap lines checkbox"), Some(2));
        assert_eq!(one("File name field"), Some(1), "by the label before it");
        assert_eq!(one("Help"), Some(5), "also when it is out of view");
        assert_eq!(v.pick("Nonsense", Want::Any), Picked::None);
        assert_eq!(v.find("button").len(), 3);
        let twins = view(vec![node(0, "button", "Edit"), Node { id: "2".into(), ..node(0, "button", "Edit") }]);
        assert!(matches!(twins.pick("Edit", Want::Any), Picked::Many(l) if l.len() == 2));
    }

    #[test]
    fn what_changed_is_told_in_few_lines() {
        let before = view(dialog());
        assert_eq!(before.since(&before, 1_000), None);
        let mut nodes = dialog();
        nodes[6].checked = Some(true);
        nodes.remove(9);
        nodes.push(node(2, "text", "Saved"));
        // The indexes of controls that stay do not move.
        let mut after = view(nodes);
        after.lines.iter_mut().for_each(|l| l.index = l.index.map(|i| if i == 4 { 5 } else { i }));
        assert_eq!(after.since(&before, 1_000).unwrap(), "~ [2] checkbox \"Wrap lines\" checked\n+ Saved\n- [4] button \"Save all\" disabled\n");
        assert!(after.says("saved") && !before.says("saved"));
    }

    #[test]
    fn a_page_tells_every_text_it_holds() {
        let mut all = vec![Node { value: Some("file:///list.html".into()), ..node(0, "document", "List") }];
        for i in 0..30 {
            all.push(node(1, "text", &format!("Request {i}")));
            all.push(node(1, "button", "Accept"));
        }
        let shown = view(all).show(0, 16_000);
        for i in 0..30 {
            assert!(shown.lines().any(|l| l.trim() == format!("Request {i}")), "{i}: {shown}");
        }
        // A paragraph is told whole, one out of view is counted.
        let long = "Some words of an article. ".repeat(60);
        let v = view(vec![node(0, "document", "Paper"), node(1, "text", &long), Node { away: true, ..node(1, "text", "Below") }]);
        assert!(v.show(0, 16_000).contains(long.trim()) && v.show(0, 16_000).contains("(1 more texts are out of view: find"), "{}", v.show(0, 16_000));
        // Where a page's own text is cut, what is in view is not cut with it.
        let v = view(vec![Node { value: Some(long.clone() + "Now."), ..node(0, "document", "Paper") }, node(1, "text", "Now.")]);
        assert_eq!(v.lines.len(), 2);
        // One that names nothing yet is not taken for empty.
        let v = view(vec![node(0, "window", "News"), node(1, "document", "")]);
        assert!(v.show(0, 5_000).contains("does not say yet what it holds"), "{}", v.show(0, 5_000));
        // One that is written in tells its text itself, and once.
        let v = view(vec![Node { value: Some("Dear Ada, all is well".into()), ..node(0, "document", "Letter") }, node(1, "text", "Dear Ada, all is well")]);
        assert_eq!(v.lines.len(), 1);
    }

    #[test]
    fn a_look_that_may_lack_something_says_so() {
        let before = view(dialog());
        let mut fewer = dialog();
        fewer.remove(9);
        let cut = View { cut: true, ..view(fewer.clone()) };
        let told = cut.since(&before, 1_000).unwrap();
        assert!(!told.contains("- [") && told.contains("may be missing here"), "{told}");
        let went = View { went: true, ..view(fewer) };
        assert!(went.show(0, 5_000).contains("changing while it was read"));
        let told = went.since(&before, 1_000).unwrap();
        assert!(told.contains("- [4]") && told.contains("changing while it was read"), "{told}");
    }

    #[test]
    fn long_text_keeps_its_end() {
        let long = "x".repeat(3_000) + "END";
        let v = view(vec![Node { value: Some(long), ..node(0, "document", "Text") }]);
        let shown = v.show(0, 9_000);
        assert!(shown.contains("END\" (3003 characters: find") && shown.len() < 1_400, "{shown}");
        // Cut or not, all of it can be found and told.
        assert_eq!(v.find("xxEND")[0].whole.as_ref().map(|w| w.len()), Some(3_008));
    }
}
