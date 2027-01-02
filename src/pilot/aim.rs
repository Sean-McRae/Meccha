//! Which element a call means: by `[index]`, or by description.
//!
//! An index the agent read stays good while its element lives and still
//! stands with what it stood with, wherever the page has scrolled to. When the
//! page has rendered it anew, or put it to another use, the one control with
//! the same role and name beside the same texts takes its place, and the reply
//! says so. A description (`target: "Save"`, `target: "Email field"`,
//! `target: "Delete Invoice 47"`) is matched against the controls' names on
//! the page view first and the whole document after that. More than one
//! equally good match is never guessed between: the candidates come back.

use super::page::{cap, squash, Line, View};
use super::{Drive, Outcome};
use crate::browser::dom::collect::FRAME_ANSWERS;
use crate::browser::input::dialogs::tab_of;
use crate::browser::input::heard::{fits, Fits, Meant, MOVED};
use crate::browser::input::targeting::node_connected;
use crate::browser::session::Page;
use crate::browser::traits::{EnhancedNode, IndexSource};
use crate::tools::browser::Call;
use futures_util::future::join_all;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::time::{Duration, Instant};

/// What the last search found stays known until the next one, also where the
/// page has drawn it anew since.
const FOUND: &str = "meccha-found";

/// `find.js` with what it takes from `who.js`.
fn find_js() -> &'static str {
    static ALL: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    ALL.get_or_init(|| include_str!("find.js").replacen("WHO", crate::browser::input::heard::who_js(), 1))
}
/// How long a described target is waited for.
const APPEAR: Duration = Duration::from_millis(2_500);

/// What kind of element would do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Want {
    Any,
    /// Something to type into or choose from.
    Field,
    File,
}

/// Role words people put around a name, and the roles they mean.
const ROLE_WORDS: &[(&str, &[&str])] = &[
    ("button", &["button", "summary", "submit"]),
    ("link", &["link"]),
    ("field", &["textbox", "searchbox", "combobox", "spinbutton", "password", "date", "select"]),
    ("input", &["textbox", "searchbox", "combobox", "spinbutton", "password", "date"]),
    ("textbox", &["textbox", "searchbox"]),
    ("box", &["textbox", "searchbox", "checkbox", "combobox"]),
    ("checkbox", &["checkbox", "switch"]),
    ("radio", &["radio"]),
    ("switch", &["switch", "checkbox"]),
    ("toggle", &["switch", "checkbox", "button"]),
    ("dropdown", &["select", "combobox", "listbox", "button"]),
    ("select", &["select", "combobox"]),
    ("combobox", &["combobox", "select"]),
    ("slider", &["slider"]),
    ("tab", &["tab"]),
    ("menu", &["button", "menuitem"]),
    ("menuitem", &["menuitem"]),
    ("option", &["option"]),
    ("icon", &["button", "link", "image"]),
    ("image", &["image"]),
    ("column", &[]),
    ("area", &[]),
    ("section", &[]),
];

/// The same in two words.
const ROLE_PHRASES: &[(&str, &str)] = &[
    ("radio button", "radio"),
    ("check box", "checkbox"),
    ("combo box", "combobox"),
    ("text box", "field"),
    ("text field", "field"),
    ("text area", "field"),
    ("input field", "field"),
    ("input box", "field"),
    ("drop down", "dropdown"),
    ("dropdown menu", "dropdown"),
    ("dropdown list", "dropdown"),
    ("menu item", "menuitem"),
    ("toggle switch", "switch"),
];

impl Want {
    fn takes(self, n: &EnhancedNode) -> bool {
        match self {
            Want::Any => true,
            Want::Field => is_field(n),
            Want::File => n.attr("type").is_some_and(|t| t.eq_ignore_ascii_case("file")),
        }
    }
}

#[derive(Debug, PartialEq)]
pub enum Picked {
    One(u64),
    Many(Vec<Line>),
    None,
}

/// A description, taken apart.
struct Wanted {
    full: String,
    /// Without the role words around it, when something is left.
    bare: String,
    roles: &'static [&'static str],
}

fn low(s: &str) -> String {
    squash(s).to_lowercase()
}

fn wanted(q: &str) -> Wanted {
    let q = squash(q);
    // `button "Save"`, as the view prints it.
    if let Some((role, rest)) = q.split_once(" \"") {
        if let Some((name, _)) = rest.split_once('"') {
            let roles = ROLE_WORDS.iter().find(|(w, _)| *w == role.to_lowercase()).map_or(&[][..], |(_, r)| r);
            if !role.contains(' ') {
                return Wanted { full: low(name), bare: low(name), roles };
            }
        }
    }
    let full = low(q.trim_matches(['"', '\'', '“', '”']));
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
        bare = bare.strip_prefix("the ").unwrap_or(&bare).to_string();
    }
    Wanted { full, bare, roles }
}

fn score(l: &Line, near: &str, w: &Wanted) -> Option<u8> {
    let name = low(&l.name);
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
    // A drawing seldom has a name that says what it is.
    if l.role == "canvas" && (w.full == "canvas" || w.bare == "canvas") {
        return Some(2);
    }
    let all = |f: &dyn Fn(&str) -> bool| f(&name) || also.iter().any(|a| f(a));
    for q in [&w.full, &w.bare] {
        if all(&|n: &str| n.starts_with(q.as_str())) {
            return Some(3);
        }
    }
    for q in [&w.full, &w.bare] {
        if all(&|n: &str| n.contains(q.as_str())) {
            return Some(4);
        }
    }
    // `Delete Invoice 47`: the control's own word and the row it is in.
    let words: Vec<&str> = w.bare.split(' ').filter(|x| !x.is_empty()).collect();
    if words.len() > 1 {
        let own = format!("{name} {}", also.join(" "));
        let has = |text: &str, x: &str| text.split(|c: char| !c.is_alphanumeric() && c != '.' && c != '-').any(|t| t == x);
        let mine = words.iter().filter(|x| has(&own, x)).count();
        if mine > 0 && words.iter().all(|x| has(&own, x) || has(near, x)) {
            return Some(5);
        }
    }
    None
}

impl View {
    /// The control `q` describes.
    pub fn pick(&self, q: &str, want: Want) -> Picked {
        let w = wanted(q);
        if w.full.is_empty() {
            return Picked::None;
        }
        // The last lines of text above a control: its row, its label.
        let mut near = String::new();
        let mut best: Vec<(u8, &Line)> = Vec::new();
        for l in self.controls() {
            if l.index.is_none() {
                near = low(&l.text);
                continue;
            }
            let fits = match want {
                Want::Any => true,
                Want::Field => l.is_field(),
                Want::File => l.role == "file",
            };
            if fits {
                if let Some(s) = score(l, &near, &w) {
                    best.push((s, l));
                }
            }
        }
        let Some(top) = best.iter().map(|(s, _)| *s).min() else { return Picked::None };
        let mut hits: Vec<&Line> = best.iter().filter(|(s, _)| *s == top).map(|(_, l)| *l).collect();
        // Of equals: the kind that was asked for, a real control over a
        // wrapper, one that can be used.
        let mut narrow = |f: &dyn Fn(&Line) -> bool| {
            if hits.len() > 1 && hits.iter().any(|l| f(l)) {
                hits.retain(|l| f(l));
            }
        };
        narrow(&|l| w.roles.contains(&l.role.as_str()));
        narrow(&|l| !matches!(l.role.as_str(), "clickable" | "label" | "image" | "iframe"));
        narrow(&|l| !l.text.contains(" disabled"));
        match hits.as_slice() {
            [l] => Picked::One(l.index.unwrap_or(0)),
            many => Picked::Many(many.iter().map(|l| (*l).clone()).collect()),
        }
    }

    /// The texts each control stands with: the last ones before it, texts and
    /// links, up to another of the same role and name.
    pub(super) fn company(&self) -> BTreeMap<u64, String> {
        const NEAR: usize = 4;
        let mut out = BTreeMap::new();
        for (at, l) in self.lines.iter().enumerate() {
            let Some(index) = l.index else { continue };
            let before = self.lines[..at].iter().rev().take(40).take_while(|b| b.index.is_none() || !b.same_control(l));
            let mut texts: Vec<&str> = before.filter_map(|b| match b.index {
                None => Some(b.text.as_str()),
                Some(_) => Some(b.name.as_str()).filter(|n| b.role == "link" && !n.is_empty()),
            }).take(NEAR).collect();
            texts.reverse();
            out.insert(index, texts.join("\n"));
        }
        out
    }

    /// The text above a control that says which one it is.
    fn beside(&self, index: u64) -> String {
        if let Some((r, c)) = self.line(index).and_then(|l| l.cell) {
            return format!("row {r} column {c}");
        }
        let mut near = "";
        for l in &self.lines {
            if l.index == Some(index) {
                break;
            }
            if l.index.is_none() {
                near = &l.text;
            }
        }
        cap(near, 60)
    }
}

/// A control as a view had it, and the texts it stood with.
#[derive(Debug, Clone, Default)]
pub(super) struct Seen {
    line: Option<Line>,
    with: String,
}

/// Something [`find_js`] found.
#[derive(Debug, Clone)]
pub struct Hit {
    pub rank: i64,
    pub control: bool,
    pub about: String,
    pub node: EnhancedNode,
    /// What it was when it was found, as the listener keeps it.
    pub is: Value,
    /// The address of the frame it stands in, where that is another site's.
    pub frame: Option<String>,
}

impl Drive<'_> {
    /// Turn the call's description of its target into an index and make
    /// sure its indices still stand for something.
    pub(super) async fn aim(&self, call: &mut Call, notes: &mut Vec<String>) -> Result<(), String> {
        let a = call.action.clone();
        if a == "upload_file" && !call.params.contains_key("target") && !call.params.contains_key("index") {
            let index = self.asking().await?;
            call.params.insert("index".into(), json!(index));
            return Ok(());
        }
        let drag = matches!(a.as_str(), "mouse_drag" | "drag_native");
        let slots: &[(&str, &str)] = match a.as_str() {
            _ if drag => &[("target", "index1"), ("from", "index1"), ("to", "index2")],
            "shot" | "decode" => &[("target", "clip_index")],
            _ => &[("target", "index")],
        };
        let want = match a.as_str() {
            "input" | "select_dropdown" | "dropdown_options" => Want::Field,
            "upload_file" => Want::File,
            _ => Want::Any,
        };
        self.state.ext::<Meant>().clear();
        let mut found: Vec<&str> = Vec::new();
        for (word, slot) in slots {
            let Some(v) = call.params.shift_remove(*word) else { continue };
            if call.params.get(*slot).and_then(as_index).is_some_and(|i| self.says_it_twice(i, &v, want)) {
                continue;
            }
            let index = self.now(&v, want).await?;
            if as_index(&v).is_none() {
                found.push(slot);
            }
            call.params.insert((*slot).into(), json!(index));
        }
        for slot in ["index", "index1", "index2", "clip_index"] {
            if found.contains(&slot) {
                continue;
            }
            let Some(i) = call.params.get(slot).and_then(as_index) else { continue };
            if i > 0 {
                call.params.insert(slot.into(), json!(self.sure(i, notes).await?));
            }
        }
        Ok(())
    }

    /// Whether the words beside an index only say once more which control it
    /// is: they hold its name, and no other fits them better.
    fn says_it_twice(&self, index: u64, words: &Value, want: Want) -> bool {
        let (Some(q), Some(line)) = (words.as_str(), self.seen(index).line) else { return false };
        let parts = |s: &str| -> Vec<String> { low(s).split(|c: char| !c.is_alphanumeric()).filter(|p| !p.is_empty()).map(str::to_string).collect() };
        let (name, said) = (parts(&line.name), parts(q));
        let latest = self.inst.focused_target().and_then(|t| self.tab(&t).latest);
        let another = latest.is_some_and(|v| matches!(v.pick(q, want), Picked::One(i) if i != index));
        !another && !name.is_empty() && name.iter().all(|p| said.contains(p))
    }

    /// [`Self::meant`], and a description holds for the page as it is now, not
    /// only for the view it was found in.
    pub(super) async fn now(&self, v: &Value, want: Want) -> Result<u64, String> {
        let mut index = self.meant(v, want).await?;
        if as_index(v).is_some() {
            return Ok(index);
        }
        for nth in 0..5 {
            let seen = self.seen(index);
            if nth > 0 {
                if let Some(index) = self.live(v.as_str().unwrap_or(""), want, &seen).await {
                    // It was drawn anew twice within this one call.
                    self.at_once(true);
                    return Ok(index);
                }
            }
            // One behind something, or scrolled out, is in no list yet.
            if !self.dom().is_synthetic(index) && self.dom().engine_node(index).is_err() {
                index = self.known(index, &seen).await?.unwrap_or(index);
            }
            if let Some(index) = self.still(index, &seen, nth > 0).await {
                return Ok(index);
            }
            self.look().await?;
            index = self.meant(v, want).await?;
        }
        Err(format!("{MOVED}done: it draws itself anew all the time. A script of yours in the page (js) can wait for the right moment"))
    }

    /// The one thing `q` describes on the page as it is at this moment. It is
    /// found and looked at in one step in the page, and what it is goes along:
    /// by that the action finds it again and compares it in the same step in
    /// which it acts, however often the page has drawn itself anew by then.
    /// `was`: what a view called it. None where two would do, and for a field
    /// that needs its place in the tree.
    async fn live(&self, q: &str, want: Want, was: &Seen) -> Option<u64> {
        let q = q.trim();
        let w = wanted(q);
        for words in [&w.full, &w.bare] {
            let words = if q.starts_with(['#', '.', '[']) { q } else { words };
            let hits = self.search(words, 12).await.ok()?.hits;
            let mut hits = hits.into_iter().filter(|h| want.takes(&h.node)).peekable();
            let Some(top) = hits.peek().map(|h| (h.rank, h.control)) else { continue };
            let mut best = hits.filter(|h| (h.rank, h.control) == top);
            let (Some(one), None) = (best.next(), best.next()) else { return None };
            let name = was.line.as_ref().map(|l| low(&l.name)).unwrap_or_default();
            let named = low(&one.about).contains(&name.chars().take(80).collect::<String>());
            if !named || one.frame.is_some() || !one.is.is_object() || is_field(&one.node) && !written_in(&one.node) {
                return None;
            }
            let id = one.node.backend_node_id;
            self.state.ext::<Meant>().put(id, one.is);
            self.goes_on(id as u64, one.node, was);
            return Some(id as u64);
        }
        None
    }

    /// Gives a node its number as the index of what a view had as `was`.
    fn goes_on(&self, index: u64, node: EnhancedNode, was: &Seen) {
        self.dom().adopt(index, node.clone());
        self.found.lock().unwrap().push((index, node));
        if let (Some(line), Some(t)) = (was.line.clone(), self.inst.focused_target()) {
            let line = Line { index: Some(index), ..line };
            self.update(&t, |tab| {
                std::sync::Arc::make_mut(&mut tab.seen).insert(index, line);
                std::sync::Arc::make_mut(&mut tab.with).insert(index, was.with.clone());
            });
        }
    }

    /// Gives a live element that is in no list its index.
    async fn known(&self, index: u64, seen: &Seen) -> Result<Option<u64>, String> {
        let page = self.focused().await?;
        if !node_connected(self.inst.cdp(), page.session_id(), index as i64).await {
            return Ok(None);
        }
        let about = seen.line.as_ref().map(|l| l.name.clone()).unwrap_or_default();
        let node = self.node(&page, page.session_id(), json!({"backendNodeId": index}), &about).await?;
        self.adopt(&Hit { rank: 0, control: true, about, node, is: Value::Null, frame: None }).await.map(Some)
    }

    /// An index as the last view has it.
    fn seen(&self, index: u64) -> Seen {
        let tab = self.inst.focused_target().map(|t| self.tab(&t)).unwrap_or_default();
        Seen { line: tab.seen.get(&index).cloned(), with: tab.with.get(&index).cloned().unwrap_or_default() }
    }

    /// The file field meant when none is named: the one the page has asked
    /// for a file with, or the only one it shows.
    async fn asking(&self) -> Result<u64, String> {
        let page = self.focused().await?;
        for wait in [0, 50, 100, 200] {
            tokio::time::sleep(Duration::from_millis(wait)).await;
            self.asks_for_a_file();
            let Some(asked) = self.tab(page.target_id()).asks else { continue };
            // Often a field that was never put into the page.
            if let Ok(mut node) = self.node(&page, &asked.session, json!({"backendNodeId": asked.node}), "").await {
                node.frame_id = Some(asked.frame);
                self.dom().adopt(asked.node as u64, node);
                return Ok(asked.node as u64);
            }
            self.update(page.target_id(), |t| t.asks = None);
        }
        let view = self.look().await?.0;
        let fields: Vec<&Line> = view.lines.iter().filter(|l| l.role == "file" && l.index.is_some()).collect();
        match fields.as_slice() {
            [one] => Ok(one.index.unwrap_or(0)),
            [] => Err("the page has not asked for a file: click its upload button first, then upload_file{path}".into()),
            many => {
                let list: Vec<String> = many.iter().map(|l| Line { depth: 0, ..(*l).clone() }.show()).collect();
                Err(format!("{} fields take a file; say which with index or target:\n{}", many.len(), first(&list, 8, list.len(), "state")))
            }
        }
    }

    /// The index a value names: `12`, `"[12]"` or a description.
    pub(super) async fn meant(&self, v: &Value, want: Want) -> Result<u64, String> {
        if let Some(i) = as_index(v) {
            return Ok(i);
        }
        match v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
            Some(q) => self.described(q, want).await,
            None => Err("target must be an [index] or a description of the element".into()),
        }
    }

    async fn described(&self, q: &str, want: Want) -> Result<u64, String> {
        let t0 = Instant::now();
        // What the agent last saw may be behind the page.
        let mut view = match self.view().await {
            Ok(v) => match v.pick(q, want) {
                Picked::One(i) => {
                    if self.alive(i).await {
                        return Ok(i);
                    }
                    if let Some(i) = self.live(q, want, &self.seen(i)).await {
                        return Ok(i);
                    }
                    self.look().await?.0
                }
                // Not on screen when last seen: the search below covers the
                // whole live page, without another capture.
                Picked::None => v,
                _ => self.look().await?.0,
            },
            Err(_) => self.look().await?.0,
        };
        loop {
            match view.pick(q, want) {
                Picked::One(i) => return Ok(i),
                Picked::Many(ls) => {
                    let list: Vec<String> = ls
                        .iter()
                        .map(|l| {
                            let near = view.beside(l.index.unwrap_or(0));
                            let near = match (near.is_empty(), l.cell) {
                                (true, _) => String::new(),
                                (_, Some(_)) => format!(" ({near})"),
                                _ => format!(" (after \"{near}\")"),
                            };
                            format!("{}{near}", Line { depth: 0, ..l.clone() }.show())
                        })
                        .collect();
                    return Err(format!("{} elements match \"{q}\"; nothing done. Use one's index, or add a word from beside it:\n{}", ls.len(), first(&list, 8, list.len(), "state")));
                }
                Picked::None => {}
            }
            let w = wanted(q);
            let (mut unread, mut total) = (Vec::new(), 0);
            for words in [&w.full, &w.bare] {
                let words = if q.starts_with(['#', '.', '[']) { q } else { words };
                let hits = match self.search(words, 12).await {
                    Ok(found) => {
                        (unread, total) = (found.unread, found.total);
                        found.hits
                    }
                    Err(e) => {
                        unread = vec![format!("the whole page ({e})")];
                        Vec::new()
                    }
                };
                // Those behind the last one shown may be as good.
                let behind = total.saturating_sub(hits.len());
                let mut hits: Vec<&Hit> = hits.iter().filter(|h| want.takes(&h.node)).collect();
                let Some(top) = hits.first().map(|h| (h.rank, h.control)) else { continue };
                let few = hits.len();
                hits.retain(|h| (h.rank, h.control) == top);
                let all = hits.len() + if hits.len() == few { behind } else { 0 };
                if let [one] = hits.as_slice() {
                    return self.adopt(one).await;
                }
                // Several texts: none of them is plainly meant.
                let mut list = Vec::new();
                for h in hits.iter().take(8) {
                    list.push(self.label(h, 160));
                }
                let call = format!("find{}", json!({"query": words, "limit": all}));
                return Err(format!("{all} elements match \"{q}\"; nothing done. Use one's index, or add a word from beside it:\n{}", first(&list, 8, all, &call)));
            }
            if t0.elapsed() >= APPEAR {
                return Err(format!("{}{}{}", self.nothing(q, &view, want), self.more_below(q).await, unseen(&unread, view.pictures)));
            }
            let page = self.focused().await?;
            if super::watch::change_within(&page, Duration::from_millis(400)).await.is_none() {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            view = self.look().await?.0;
        }
    }

    fn nothing(&self, q: &str, view: &View, want: Want) -> String {
        let w = wanted(q);
        let words: Vec<&str> = w.bare.split(' ').filter(|x| x.chars().count() > 2).collect();
        let controls = || view.lines.iter().chain(&view.cells).filter(|l| l.index.is_some() && !l.name.is_empty() && (want == Want::Any || l.is_field()));
        let mut near: Vec<String> = controls()
            .filter(|l| words.iter().any(|x| low(&format!("{} {}", l.name, l.also.join(" "))).contains(x)))
            .map(|l| Line { depth: 0, ..l.clone() }.show())
            .collect();
        if near.is_empty() {
            near = controls().map(|l| Line { depth: 0, ..l.clone() }.show()).collect();
        }
        let near = if near.is_empty() { String::new() } else { format!(". Closest here:\n{}", first(&near, 12, near.len(), "state")) };
        format!("nothing on the page matches \"{q}\"{near}")
    }

    /// Whether an index still stands for a live element.
    async fn alive(&self, index: u64) -> bool {
        let dom = self.dom();
        if dom.is_synthetic(index) {
            return dom.synthetic(index).is_some();
        }
        let Ok(node) = dom.engine_node(index) else { return false };
        let Ok(page) = self.focused().await else { return false };
        let sid = node
            .session_id
            .clone()
            .filter(|s| self.inst.registry().by_session(s).is_some())
            .unwrap_or_else(|| page.session_id().to_string());
        node_connected(self.inst.cdp(), &sid, node.backend_node_id).await
    }

    /// Whether an index stands for the same thing as it did, beside the same
    /// texts: a page may use an element again for its next row. What it is
    /// goes along to the press. `follow`: also where the page has drawn it
    /// anew by now, as one does that never rests; the action follows it there.
    /// The index it has: another, where the page has thrown the element away.
    async fn still(&self, index: u64, was: &Seen, follow: bool) -> Option<u64> {
        let dom = self.dom();
        if dom.is_synthetic(index) {
            return dom.synthetic(index).map(|_| index);
        }
        let (Ok(node), Ok(page)) = (dom.engine_node(index), self.focused().await) else { return None };
        let sid = crate::browser::input::targeting::session_for_node(&page, &node).await;
        // One that was just found is compared with what it was then.
        let found = self.state.ext::<Meant>().take(node.backend_node_id);
        let want = match (&was.line, found) {
            (_, Some(is)) => json!({"is": is}),
            (Some(l), None) => {
                let lines: Vec<&str> = was.with.lines().collect();
                json!({"name": l.name, "lines": lines[lines.len().saturating_sub(3)..]})
            }
            (None, None) => Value::Null,
        };
        let follow = follow || want["is"].is_object();
        let is = match fits(self.inst.cdp(), &self.inst, &sid, &node, &want, follow).await {
            Fits::Yes(is, None) => is,
            Fits::Yes(is, Some(now)) => {
                self.state.ext::<Meant>().put(now, is);
                self.goes_on(now as u64, EnhancedNode { backend_node_id: now, ..node }, was);
                self.at_once(true);
                return Some(now as u64);
            }
            Fits::Gone => return None,
            Fits::Unsaid => return self.alive(index).await.then_some(index),
            // In other words than the view has, or another thing: the view
            // itself tells.
            Fits::No(is) => {
                if self.look().await.is_err() {
                    return None;
                }
                let now = self.seen(index);
                let same = matches!((&was.line, &now.line), (Some(a), Some(b)) if a.same_control(b)) && was.with == now.with;
                if !same || !self.alive(index).await {
                    return None;
                }
                is
            }
        };
        self.state.ext::<Meant>().put(node.backend_node_id, is);
        Some(index)
    }

    /// The index to act on for one the agent gave.
    async fn sure(&self, index: u64, notes: &mut Vec<String>) -> Result<u64, String> {
        let page = self.focused().await?;
        let tab = self.tab(page.target_id());
        let seen = self.seen(index);
        let judged = self.judged.lock().unwrap().entry(index).or_insert(seen).clone();
        if self.still(index, &judged, false).await.is_some() {
            return Ok(index);
        }
        let known = judged.line.clone();
        // Alive, but scrolled out of the last capture (or found by `find`).
        if let Some(i) = self.known(index, &judged).await? {
            if self.still(i, &judged, false).await.is_some() {
                return Ok(i);
            }
        }
        let view = self.look().await?.0;
        let Some(was) = known else {
            if self.still(index, &judged, false).await.is_some() {
                return Ok(index);
            }
            return Err(format!("[{index}] is not an element of this page; the page is as state shows it"));
        };
        // What has the same name on another page is another thing.
        if tab.latest.is_some_and(|l| l.document != view.document && l.url != view.url) {
            return Err(format!("[{index}] {} was on the page before this one; nothing done", cap(&was.text, 100)));
        }
        let mut now: Vec<&Line> = view.lines.iter().chain(&view.cells).filter(|l| l.index.is_some() && l.same_control(&was)).collect();
        // The one that shares most of the texts it stood with, if any.
        if let Some(texts) = Some(&judged.with).filter(|t| !t.is_empty()) {
            let with = view.company();
            let shared = |l: &Line| {
                let now = l.index.and_then(|i| with.get(&i)).map(String::as_str).unwrap_or("");
                let both: Vec<usize> = texts.lines().enumerate().filter(|(_, t)| now.lines().any(|n| n == *t)).map(|(at, _)| at + 1).collect();
                // Of as many, the nearer one counts more.
                (both.len(), both.last().copied().unwrap_or(0))
            };
            let most = now.iter().map(|l| shared(l)).max().unwrap_or_default();
            if most.0 == 0 && !now.is_empty() {
                let list: Vec<String> = now.iter().map(|l| { let b = view.beside(l.index.unwrap_or(0)); format!("{} (after \"{b}\")", Line { depth: 0, ..(*l).clone() }.show()) }).collect();
                return Err(format!("[{index}] {} stood with \"{}\", and none does now; nothing done. If one of these is meant, name it:\n{}", cap(&was.text, 100), cap(texts.lines().last().unwrap_or(""), 60), first(&list, 8, list.len(), "state")));
            }
            now.retain(|l| shared(l) == most);
        }
        match now.as_slice() {
            [l] => {
                let i = l.index.unwrap_or(0);
                let Some(i) = self.still(i, &self.seen(i), true).await else {
                    return Err(format!("{MOVED}done: {} is not where it was. Look at the page as it is now", cap(&was.text, 100)));
                };
                if i == index {
                    return Ok(i);
                }
                notes.push(format!("[{index}] was rendered anew: used [{i}] {}", cap(&l.text, 100)));
                Ok(i)
            }
            [] => Err(format!("[{index}] {} is no longer on the page; nothing done{}", cap(&was.text, 100), unseen(&view.unread, false))),
            many => {
                let list: Vec<String> = many.iter().map(|l| Line { depth: 0, ..(*l).clone() }.show()).collect();
                Err(format!("[{index}] {} is gone and {} elements look like it; nothing done:\n{}", cap(&was.text, 100), many.len(), first(&list, 8, list.len(), "state")))
            }
        }
    }

    async fn node(&self, page: &Page, session: &str, which: Value, about: &str) -> Result<EnhancedNode, String> {
        let r = self.inst.cdp().send("DOM.describeNode", which, Some(session)).await.map_err(|e| e.to_string())?;
        let n = &r["node"];
        let attrs: Vec<String> = n["attributes"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
        let name = n["nodeName"].as_str().unwrap_or("").to_string();
        Ok(EnhancedNode {
            backend_node_id: n["backendNodeId"].as_i64().unwrap_or(0),
            node_type: n["nodeType"].as_i64().unwrap_or(1),
            tag: name.to_lowercase(),
            node_name: name,
            attributes: attrs.chunks(2).filter(|c| c.len() == 2).map(|c| (c[0].clone(), c[1].clone())).collect(),
            target_id: Some(page.target_id().to_string()),
            session_id: Some(session.to_string()),
            is_visible: Some(true),
            ax_name: Some(about.to_string()),
            children_text: about.to_string(),
            ..EnhancedNode::default()
        })
    }

    /// Bring a found element into view and give it an index.
    async fn adopt(&self, h: &Hit) -> Result<u64, String> {
        let id = h.node.backend_node_id;
        if h.is.is_object() && h.frame.is_none() {
            self.state.ext::<Meant>().put(id, h.is.clone());
        }
        let of = |d: &crate::browser::dom::selector_map::DomState| {
            d.engine_items().into_iter().find(|(_, n)| n.backend_node_id == id && n.session_id == h.node.session_id).map(|(i, _)| i)
        };
        if let Some(i) = of(&self.dom()) {
            return Ok(i);
        }
        self.to_view(h).await;
        // What is typed into, chosen from or uploaded to needs its place in
        // the tree (its options, the file input behind it), and so does what
        // stands in another site's frame; a click does not.
        if is_field(&h.node) || h.frame.is_some() {
            self.look().await?;
            if let Some(i) = of(&self.dom()) {
                return Ok(i);
            }
        }
        if let Some(at) = &h.frame {
            return Err(format!("{} is in the frame {at} and could not be reached there; nothing done", cap(&h.about, 100)));
        }
        self.dom().adopt(id as u64, h.node.clone());
        self.found.lock().unwrap().push((id as u64, h.node.clone()));
        Ok(id as u64)
    }

    /// The documents of the page a script of its own cannot reach from each
    /// other: the page, and every frame of another origin.
    async fn places(&self, page: &Page) -> Result<(Vec<Place>, Vec<String>), String> {
        let frames = self.inst.registry().snapshot().into_iter().filter(|t| t.kind == "iframe");
        let of_it = frames.filter_map(|t| {
            let session = t.session_id?;
            (tab_of(&self.inst, &session).as_deref() == Some(page.target_id())).then_some((session, t.url))
        });
        let all: Vec<(String, String)> = std::iter::once((page.session_id().to_string(), String::new())).chain(of_it).collect();
        let mut asked = Vec::new();
        for (session, _) in &all {
            asked.push(self.inst.cdp().send_timeout("Page.getFrameTree", Value::Null, Some(session), FRAME_ANSWERS));
        }
        let (mut places, mut unread) = (Vec::new(), Vec::new());
        for ((session, url), tree) in all.iter().zip(join_all(asked).await) {
            let tree = match tree {
                Ok(tree) => tree,
                Err(e) if session == page.session_id() => return Err(format!("the page could not be searched: {e}")),
                Err(_) => {
                    unread.push(format!("the frame {} (it does not answer)", cap(url, 200)));
                    continue;
                }
            };
            let mut left = vec![(&tree["frameTree"], None)];
            while let Some((node, above)) = left.pop() {
                let frame = &node["frame"];
                let origin = frame["securityOrigin"].as_str().filter(|o| o.contains("://") && o.len() > 3);
                if above.is_none() || origin.is_none() || above != Some(origin) {
                    places.push(Place {
                        session: session.clone(),
                        frame: frame["id"].as_str().unwrap_or("").to_string(),
                        url: frame["url"].as_str().unwrap_or("").to_string(),
                    });
                }
                left.extend(node["childFrames"].as_array().into_iter().flatten().map(|child| (child, Some(origin))));
            }
        }
        Ok((places, unread))
    }

    /// The parts of the page its scripts keep closed, by the document they
    /// are in. What could not be asked for them goes to `unread`.
    async fn closed(&self, places: &[Place], unread: &mut Vec<String>) -> Vec<(Place, Vec<i64>)> {
        let mut sessions: Vec<&Place> = Vec::new();
        for p in places {
            if !sessions.iter().any(|s| s.session == p.session) {
                sessions.push(p);
            }
        }
        let mut asked = Vec::new();
        for p in &sessions {
            asked.push(self.inst.cdp().send_timeout("DOM.getDocument", json!({"depth": -1, "pierce": true}), Some(&p.session), FRAME_ANSWERS * 4));
        }
        let mut out: Vec<(Place, Vec<i64>)> = Vec::new();
        for (place, doc) in sessions.iter().zip(join_all(asked).await) {
            let Ok(doc) = doc else {
                unread.push(format!("closed parts of {} (it does not answer)", cap(&place.url, 200)));
                continue;
            };
            let mut left = vec![(&doc["root"], place.frame.as_str(), place.url.as_str())];
            while let Some((node, frame, url)) = left.pop() {
                if node["shadowRootType"] == "closed" {
                    let id = node["backendNodeId"].as_i64().unwrap_or(0);
                    match out.iter_mut().find(|(p, _)| p.frame == frame) {
                        Some((_, ids)) => ids.push(id),
                        None => out.push((Place { session: place.session.clone(), frame: frame.into(), url: url.into() }, vec![id])),
                    }
                }
                for k in ["children", "shadowRoots"] {
                    left.extend(node[k].as_array().into_iter().flatten().map(|n| (n, frame, url)));
                }
                if let (Some(inner), Some(frame)) = (node.get("contentDocument"), node["frameId"].as_str()) {
                    left.push((inner, frame, inner["documentURL"].as_str().unwrap_or("")));
                }
            }
        }
        out
    }

    async fn ask(&self, place: &Place, method: &str, params: Value) -> Result<Value, String> {
        self.inst.cdp().send(method, params, Some(&place.session)).await.map_err(|e| e.to_string())
    }

    /// Everything in one document that matches `q`, or in the closed parts
    /// of it.
    async fn search_in(&self, page: &Page, place: &Place, closed: &[i64], q: &str, limit: usize) -> Result<(usize, Vec<Hit>), String> {
        let world = self.ask(place, "Page.createIsolatedWorld", json!({"frameId": place.frame, "worldName": "meccha"})).await?;
        let world = &world["executionContextId"];
        let mut arguments = vec![json!({"value": q}), json!({"value": limit})];
        for id in closed {
            let part = self.ask(place, "DOM.resolveNode", json!({"backendNodeId": id, "executionContextId": world})).await?;
            arguments.push(json!({"objectId": part["object"]["objectId"]}));
        }
        let found = self.ask(place, "Runtime.callFunctionOn", json!({"functionDeclaration": find_js(), "arguments": arguments, "executionContextId": world, "objectGroup": FOUND})).await?;
        let Some(list) = found.pointer("/result/objectId").and_then(Value::as_str) else {
            let why = found.pointer("/exceptionDetails/exception/description").and_then(Value::as_str).unwrap_or("no answer");
            return Err(why.to_string());
        };
        let props = self.ask(place, "Runtime.getProperties", json!({"objectId": list, "ownProperties": true})).await?;
        let mut items: Vec<(usize, Value)> = props["result"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| Some((p["name"].as_str()?.parse().ok()?, p["value"].clone())))
            .collect();
        items.sort_by_key(|(i, _)| *i);
        let values: Vec<Value> = items.into_iter().map(|(_, v)| v).collect();
        let total = values.first().and_then(|v| v["value"].as_u64()).unwrap_or(0) as usize;
        let mut hits = Vec::new();
        for c in values.get(1..).unwrap_or_default().chunks(5) {
            let [rank, control, about, el, is] = c else { break };
            let Some(oid) = el["objectId"].as_str() else { continue };
            let about = about["value"].as_str().unwrap_or("").to_string();
            let node = self.node(page, &place.session, json!({"objectId": oid}), &about).await?;
            let is = is["value"].as_str().and_then(|s| serde_json::from_str(s).ok()).unwrap_or_default();
            let frame = (place.session != page.session_id()).then(|| cap(&place.url, 200));
            hits.push(Hit { rank: rank["value"].as_i64().unwrap_or(9), control: control["value"].as_bool().unwrap_or(false), about, node, is, frame });
        }
        Ok((total, hits))
    }

    /// [`Drive::search_in`] of several at once, each with what came of it.
    async fn search_all(&self, page: &Page, places: Vec<(Place, Vec<i64>)>, q: &str, limit: usize) -> Vec<(Place, usize, Got)> {
        let mut runs = Vec::new();
        for (place, closed) in &places {
            runs.push(async move {
                let search = self.search_in(page, place, closed, q, limit);
                // The page itself has the time it needs.
                if place.session == page.session_id() {
                    return search.await;
                }
                tokio::time::timeout(FRAME_ANSWERS, search).await.unwrap_or_else(|_| Err("it does not answer".into()))
            });
        }
        let got = join_all(runs).await;
        places.into_iter().zip(got).map(|((place, closed), got)| (place, closed.len(), got)).collect()
    }

    /// Everything on the page that matches `q`, best first: in all its
    /// frames, and where there is nothing, in the parts its scripts keep
    /// closed. What could not be looked into is named.
    pub(super) async fn search(&self, q: &str, limit: usize) -> Result<Found, String> {
        let page = self.focused().await?;
        let (places, unread) = self.places(&page).await?;
        let mut sessions: Vec<&str> = places.iter().map(|p| p.session.as_str()).collect();
        sessions.dedup();
        join_all(sessions.into_iter().map(|s| self.inst.cdp().send_timeout("Runtime.releaseObjectGroup", json!({"objectGroup": FOUND}), Some(s), FRAME_ANSWERS))).await;
        let mut found = Found { unread, ..Found::default() };
        let all: Vec<(Place, Vec<i64>)> = places.iter().map(|p| (p.clone(), Vec::new())).collect();
        let mut runs = self.search_all(&page, all, q, limit).await;
        if let Some((_, _, Err(e))) = runs.first() {
            return Err(format!("the page could not be searched: {e}"));
        }
        if runs.iter().all(|(_, _, got)| !matches!(got, Ok((n, _)) if *n > 0)) {
            let closed = self.closed(&places, &mut found.unread).await;
            runs.extend(self.search_all(&page, closed, q, limit).await);
        }
        for (place, closed, got) in runs {
            match got {
                Ok((total, hits)) => {
                    found.total += total;
                    found.hits.extend(hits);
                }
                Err(why) if closed > 0 => found.unread.push(format!("{closed} closed parts of {} ({})", cap(&place.url, 200), cap(&squash(&why), 100))),
                Err(why) => found.unread.push(format!("the frame {} ({})", cap(&place.url, 200), cap(&squash(&why), 100))),
            }
        }
        // A frame without an origin of its own can be reached from the page too.
        let (all, mut seen) = (found.hits.len(), HashSet::new());
        found.hits.retain(|h| seen.insert((h.node.session_id.clone(), h.node.backend_node_id)));
        found.total -= all - found.hits.len();
        found.hits.sort_by_key(|h| (h.rank, !h.control));
        found.hits.truncate(limit);
        Ok(found)
    }

    /// The index of what was found, where the last look has one for it.
    fn index_of(&self, h: &Hit) -> Option<u64> {
        let known = || self.dom().engine_items().into_iter().find(|(_, n)| n.backend_node_id == h.node.backend_node_id && n.session_id == h.node.session_id).map(|(i, _)| i);
        if h.frame.is_none() { Some(h.node.backend_node_id as u64) } else { known() }
    }

    /// What was found, for the agent.
    fn label(&self, h: &Hit, most: usize) -> String {
        let place = match (self.index_of(h), &h.frame) {
            (Some(i), _) => format!("[{i}] "),
            (None, at) => format!("in the frame {}: ", at.as_deref().unwrap_or("")),
        };
        format!("{place}{}{}", if h.control { "" } else { "text: " }, cap(&h.about, most))
    }

    async fn to_view(&self, h: &Hit) {
        let _ = self.inst.cdp().send("DOM.scrollIntoViewIfNeeded", json!({"backendNodeId": h.node.backend_node_id}), h.node.session_id.as_deref()).await;
    }

    /// Whether `text` is on the page now, in any frame; none where that
    /// could not be seen. With it, what could not be looked into.
    pub(super) async fn on_page(&self, text: &str) -> (Option<bool>, String) {
        match self.search(text, 1).await {
            Ok(found) => (Some(found.total > 0), unseen(&found.unread, false)),
            Err(e) => (None, unseen(&[format!("the whole page ({e})")], false)),
        }
    }

    /// That something is not there, and where nobody could look.
    async fn missing(&self, what: &str, q: &str, unread: &[String]) -> Outcome {
        let pictures = self.look().await.is_ok_and(|(v, _)| v.pictures);
        let end = if unread.is_empty() { "is not on the page, on screen or off" } else { "is not in what could be read of the page" };
        Outcome::failed(format!("{what} {end}{}{}", self.more_below(q).await, unseen(unread, pictures)))
    }

    pub(super) async fn find_reply(&self, call: &Call) -> crate::tools::browser::Reply {
        let q = ["query", "text", "target"].iter().find_map(|k| call.params.get(*k).and_then(Value::as_str)).unwrap_or("").trim().to_string();
        if q.is_empty() {
            return self.reply(Outcome::failed("find needs a query: words of the control's name or of the text"), String::new());
        }
        let limit = call.params.get("limit").and_then(Value::as_u64).unwrap_or(12).clamp(1, FOUND_MOST) as usize;
        let mut got = self.search(&q, limit).await;
        let bare = wanted(&q).bare;
        if bare != low(&q) && got.as_ref().is_ok_and(|f| f.total == 0) {
            got = self.search(&bare, limit).await;
        }
        let found = match got {
            Ok(x) => x,
            Err(e) => return self.reply(Outcome::failed(e), String::new()),
        };
        let mut lines: Vec<String> = found.hits.iter().map(|h| self.label(h, 400)).collect();
        let mut total = found.total;
        if lines.is_empty() {
            // Names only the browser itself works out.
            let want = low(&q);
            if let Ok((v, _)) = self.look().await {
                lines = v.lines.iter().filter(|l| low(&l.text).contains(&want)).map(|l| Line { depth: 0, ..l.clone() }.show()).collect();
                total = lines.len();
            }
        }
        crate::browser::net::report_provenance(self.state, "GET /state", vec![crate::browser::net::focused_url(&self.inst)]);
        if lines.is_empty() {
            return self.reply(self.missing(&format!("\"{q}\""), &q, &found.unread).await, String::new());
        }
        let more = if total > lines.len() { format!("\n… {} more (find{} shows them; a longer query narrows it)", total - lines.len(), json!({"query": q, "limit": (total as u64).min(FOUND_MOST)})) } else { String::new() };
        let output = format!("{}\n{}{more}{}", json!({"ok": true, "matches": total}), lines.join("\n"), unseen(&found.unread, false));
        crate::tools::browser::Reply { output, ..Default::default() }
    }

    /// `find_text`: scroll to it, if it is there.
    pub(super) async fn find_text(&self, call: &Call) -> Outcome {
        let q = call.params.get("text").and_then(Value::as_str).unwrap_or("").to_string();
        let found = match self.search(&q, 8).await {
            Ok(found) => found,
            Err(e) => return Outcome::failed(e),
        };
        // Text as it reads, before a control that is named by it.
        let Some(h) = found.hits.iter().find(|h| !h.control).or(found.hits.first()) else {
            return self.missing(&format!("Text '{q}'"), &q, &found.unread).await;
        };
        self.to_view(h).await;
        let more = if found.total > 1 { format!(" (first of {}; find lists them)", found.total) } else { String::new() };
        let mut o = Outcome::done(format!("Scrolled to \"{}\"{more}", cap(&h.about, 120)));
        o.body.insert("found".into(), json!(h.about));
        o
    }
}

/// A plain field: nothing beside it is needed to write in it.
fn written_in(n: &EnhancedNode) -> bool {
    let of = |k: &str| n.attr(k).unwrap_or("").to_ascii_lowercase();
    match n.tag.as_str() {
        "textarea" => true,
        "input" => matches!(of("type").as_str(), "" | "text" | "search" | "email" | "url" | "tel" | "number" | "password") && of("role").is_empty() && of("list").is_empty(),
        _ => false,
    }
}

/// As many are ranked in one document (find.js).
const FOUND_MOST: u64 = 400;

/// The first `shown` of `list`, how many of `all` are missing, and the call
/// that gives them.
fn first(list: &[String], shown: usize, all: usize, call: &str) -> String {
    let mut out = list.iter().take(shown).cloned().collect::<Vec<_>>().join("\n");
    let left = all.saturating_sub(shown.min(list.len()));
    if left > 0 {
        out.push_str(&format!("\n… {left} more ({call} shows them)"));
    }
    out
}

/// A document of the page.
#[derive(Clone)]
struct Place {
    session: String,
    frame: String,
    url: String,
}

/// How many match in one document, and the best of them.
type Got = Result<(usize, Vec<Hit>), String>;

/// What [`Drive::search`] came to.
#[derive(Default)]
pub(super) struct Found {
    pub(super) total: usize,
    pub(super) hits: Vec<Hit>,
    /// What could not be looked into, each with why.
    unread: Vec<String>,
}

/// The lines that say what nobody could look into.
pub(super) fn unseen(unread: &[String], pictures: bool) -> String {
    const SHOWN: usize = 8;
    let mut out: String = unread.iter().take(SHOWN).map(|u| format!("\ncould not look into: {u}")).collect();
    if unread.len() > SHOWN {
        out.push_str(&format!("\n… {} more could not be looked into (frames shows all frames)", unread.len() - SHOWN));
    }
    if pictures {
        out.push_str("\n(there is a canvas or video: shot shows it)");
    }
    out
}

fn is_field(n: &EnhancedNode) -> bool {
    matches!(n.tag.as_str(), "input" | "select" | "textarea")
        || n.attr("contenteditable").is_some_and(|v| v != "false")
        || n.attr("role").is_some_and(|r| matches!(r, "combobox" | "textbox" | "searchbox" | "checkbox" | "radio" | "switch" | "slider" | "spinbutton" | "listbox"))
}

/// `12`, `"12"`, `"[12]"`, and the whole line as the view prints it:
/// `[12] button "Save"`.
pub fn as_index(v: &Value) -> Option<u64> {
    match v {
        Value::Number(_) => v.as_u64(),
        Value::String(s) => {
            let s = s.trim();
            let line = s.strip_prefix('[').and_then(|r| r.split_once(']')).filter(|(_, rest)| rest.contains(" \""));
            line.map_or(s.trim_start_matches('[').trim_end_matches(']'), |(n, _)| n).parse().ok()
        }
        _ => None,
    }
}
