//! The controls of Linux programs, from the service that screen readers use
//! (AT-SPI, on a bus of its own).

use crate::bus::{Bus, Call, V};
use crate::sweep::{Ask, Is, Kid, Sweep, SOON};
use crate::{Act, Can, Node, Rect, Result, Tree};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

const ON: &str = "org.a11y.atspi.Accessible";
const ACTION: &str = "org.a11y.atspi.Action";
const COMPONENT: &str = "org.a11y.atspi.Component";
const TEXT: &str = "org.a11y.atspi.Text";
const EDIT: &str = "org.a11y.atspi.EditableText";
const VALUE: &str = "org.a11y.atspi.Value";
const SELECTION: &str = "org.a11y.atspi.Selection";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

/// Of a list that makes up its entries only as they are asked for, and may
/// have millions, so many are read.
const KIDS: usize = 300;

/// What is known of a control besides what it is.
#[derive(Clone, Copy, Default)]
struct Facts {
    kids: usize,
    manages: bool,
    /// It chooses among its parts.
    chooses: bool,
}

/// One object: the program's name on the bus and the path in it.
type Ref = (String, String);

/// A window as its program knows it.
#[derive(Clone, Debug)]
pub struct Frame {
    pub at: Ref,
    pub pid: u32,
    pub program: String,
    pub title: String,
    pub rect: Rect,
    pub active: bool,
    pub modal: bool,
    pub minimised: bool,
    pub role: String,
}

pub struct Atspi {
    bus: Bus,
    pids: HashMap<String, u32>,
    /// What holds a control, for what only that can do (choosing in a list).
    parents: HashMap<String, Ref>,
    /// The pane a control scrolls in.
    panes: HashMap<String, Rect>,
    /// What each program draws its controls with.
    kits: HashMap<String, String>,
    /// The windows as far as they were read.
    sweeps: HashMap<Ref, Sweep<Ref>>,
    facts: HashMap<String, Facts>,
    /// Labels whose words are the name of what they belong to.
    used: HashSet<String>,
    /// Something was not said in time.
    short: bool,
}

fn id(r: &Ref) -> String {
    format!("{}|{}", r.0, r.1)
}

fn of(id: &str) -> Option<Ref> {
    id.split_once('|').map(|(a, b)| (a.to_string(), b.to_string()))
}

fn refs(v: &V) -> Vec<Ref> {
    v.list().iter().filter_map(|r| if let [a, b] = r.list() { Some((a.text().to_string(), b.text().to_string())) } else { None }).filter(|r| !r.0.is_empty() && !r.1.ends_with("/null")).collect()
}

fn role(n: u32) -> &'static str {
    match n {
        5 => "calendar",
        7 => "checkbox",
        8 => "menu item",
        10 | 57 => "column header",
        11 => "combo box",
        13 | 26 => "icon",
        14 => "pane",
        15 | 51 => "slider",
        2 | 16 | 17 | 19 | 22 | 9 | 101 => "dialog",
        23 | 28 | 69 => "window",
        27 => "image",
        29 => "label",
        31 | 98 => "list",
        32 => "list item",
        33 | 41 => "menu",
        34 => "menu bar",
        35 | 45 | 59 => "menu item",
        37 => "tab",
        38 => "tab list",
        40 => "password box",
        42 | 103 => "progress bar",
        43 | 129 => "button",
        44 => "radio button",
        48 => "scroll bar",
        49 => "scroll area",
        50 => "separator",
        52 => "spinner",
        54 => "status bar",
        55 | 66 => "table",
        56 => "cell",
        58 | 47 => "cell",
        60 | 82 | 92..=96 => "document",
        61 => "text",
        62 => "toggle button",
        63 => "tool bar",
        64 => "tooltip",
        65 => "tree",
        77 | 79 | 76 => "text box",
        73 | 105 => "paragraph",
        83 => "heading",
        87 | 99 => "group",
        88 => "link",
        90 => "row",
        91 => "tree item",
        104 => "title bar",
        116 => "text",
        130 => "switch",
        _ => "pane",
    }
}

/// The set of states, by number.
struct States(u64);

impl States {
    fn read(v: &V) -> States {
        let n = |i: usize| v.list().get(i).and_then(V::number).unwrap_or(0.0) as u64;
        States(n(0) | n(1) << 32)
    }
    fn has(&self, n: u32) -> bool {
        self.0 >> n & 1 == 1
    }
}

const ACTIVE: u32 = 1;
const CHECKED: u32 = 4;
const EDITABLE: u32 = 7;
const ENABLED: u32 = 8;
const EXPANDABLE: u32 = 9;
const EXPANDED: u32 = 10;
const FOCUSED: u32 = 12;
const ICONIFIED: u32 = 15;
const MODAL: u32 = 16;
const MULTI_LINE: u32 = 17;
const PRESSED: u32 = 20;
const SELECTABLE: u32 = 22;
const SELECTED: u32 = 23;
const SENSITIVE: u32 = 24;
const SHOWING: u32 = 25;
const MANAGES: u32 = 31;
const MIXED: u32 = 32;

fn rect(v: &V) -> Rect {
    let n: Vec<i32> = v.list().iter().filter_map(V::number).map(|n| n as i32).collect();
    match n[..] {
        // What is not on the screen has no place, or an absurd one.
        [x, y, w, h] if w > 0 && h > 0 && x > -100_000 && y > -100_000 => Rect::new(x, y, w, h),
        _ => Rect::default(),
    }
}

/// What is named by a label beside it.
const LABELLED: &[&str] = &["text box", "document", "combo box", "spinner", "slider", "password box", "calendar", "checkbox", "switch", "list", "table", "tree"];

fn shown(v: f64) -> String {
    if v.fract() == 0.0 { format!("{v:.0}") } else { format!("{v:.3}") }
}

/// The first label that a control says is its own (relation 2).
fn labelled_by(v: &V) -> Option<Ref> {
    v.list().iter().find_map(|one| match one.list() {
        [kind, whom] if kind.number() == Some(2.0) => refs(whom).into_iter().next(),
        _ => None,
    })
}

impl Atspi {
    pub fn open() -> Result<Atspi> {
        Self::on(Bus::session()?)
    }

    /// On this bus of a session.
    pub(crate) fn on(mut session: Bus) -> Result<Atspi> {
        // Programs of some toolkits speak only when somebody listens.
        let _ = session.ask(Call::new("org.a11y.Bus", "/org/a11y/bus", PROPERTIES, "Set").with("ssv", vec![V::Str("org.a11y.Status".into()), V::Str("IsEnabled".into()), V::Any("b".into(), Box::new(V::Bool(true)))]));
        let mut address = session.ask(Call::new("org.a11y.Bus", "/org/a11y/bus", "org.a11y.Bus", "GetAddress"));
        if address.is_err() {
            // It is started by asking for it by name.
            let _ = session.ask(Call::new("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "StartServiceByName").with("su", vec![V::Str("org.a11y.Bus".into()), V::U32(0)]));
            address = session.ask(Call::new("org.a11y.Bus", "/org/a11y/bus", "org.a11y.Bus", "GetAddress"));
        }
        let address = address.map_err(|e| format!("the service that names controls (AT-SPI, package at-spi2-core) is not here: {e}"))?;
        Ok(Atspi { bus: Bus::open(address.text())?, pids: HashMap::new(), parents: HashMap::new(), panes: HashMap::new(), kits: HashMap::new(), sweeps: HashMap::new(), facts: HashMap::new(), used: HashSet::new(), short: false })
    }

    fn call(r: &Ref, on: &'static str, what: &'static str) -> Call {
        Call::new(&r.0, &r.1, on, what)
    }

    fn pid(&mut self, name: &str) -> u32 {
        if let Some(p) = self.pids.get(name) {
            return *p;
        }
        let p = self.bus.ask(Call::new("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "GetConnectionUnixProcessID").with("s", vec![V::Str(name.into())])).ok().and_then(|v| v.number()).unwrap_or(0.0) as u32;
        self.pids.insert(name.into(), p);
        p
    }

    /// What a program draws its controls with: "gtk", "Qt", "Chromium".
    pub fn kit(&mut self, name: &str) -> &str {
        if !self.kits.contains_key(name) {
            let told = self.bus.ask(Call::property(name, "/org/a11y/atspi/accessible/root", "org.a11y.atspi.Application", "ToolkitName"));
            self.kits.insert(name.into(), told.map(|t| t.text().to_string()).unwrap_or_default());
        }
        &self.kits[name]
    }

    /// Every window of every program, or of one.
    pub fn frames(&mut self, pid: Option<u32>) -> Vec<Frame> {
        let root = ("org.a11y.atspi.Registry".to_string(), "/org/a11y/atspi/accessible/root".to_string());
        let Ok(apps) = self.bus.ask(Self::call(&root, ON, "GetChildren")) else { return Vec::new() };
        let mut apps = refs(&apps);
        apps.retain(|a| pid.is_none_or(|p| self.pid(&a.0) == p));
        let within = Duration::from_millis(600);
        let asked: Vec<Call> = apps.iter().flat_map(|a| [Self::call(a, ON, "GetChildren"), Call::property(&a.0, &a.1, ON, "Name")]).collect();
        let told = self.bus.all(&asked, within);
        let mut out = Vec::new();
        for (app, r) in apps.iter().zip(told.chunks(2)) {
            let program = r[1].as_ref().map(|n| n.text().to_string()).unwrap_or_default();
            let kids = r[0].as_ref().map(refs).unwrap_or_default();
            let asked: Vec<Call> = kids.iter().flat_map(|k| [Call::property(&k.0, &k.1, ON, "Name"), Self::call(k, ON, "GetState"), Self::call(k, COMPONENT, "GetExtents").with("u", vec![V::U32(0)]), Self::call(k, ON, "GetRole")]).collect();
            let told = self.bus.all(&asked, within);
            for (k, r) in kids.into_iter().zip(told.chunks(4)) {
                let Ok(state) = r[1].as_ref().map(States::read) else { continue };
                if !state.has(SHOWING) && !state.has(ICONIFIED) {
                    continue;
                }
                let title = r[0].as_ref().map(|n| n.text().to_string()).unwrap_or_default();
                let place = r[2].as_ref().map(rect).unwrap_or_default();
                let what = r[3].as_ref().ok().and_then(V::number).map_or("window", |n| role(n as u32));
                let pid = self.pid(&app.0);
                out.push(Frame { at: k, pid, program: program.clone(), title, rect: place, active: state.has(ACTIVE), modal: state.has(MODAL), minimised: state.has(ICONIFIED), role: what.into() });
            }
        }
        out
    }

    /// The frame a window of the display is.
    pub fn frame(&mut self, pid: u32, title: &str, place: Rect) -> Option<Ref> {
        let all = self.frames(Some(pid));
        let near = |f: &Frame| f.rect.meet(&place).area() * 2 > f.rect.area().max(place.area());
        let hit = all.iter().find(|f| !title.is_empty() && f.title == title && near(f)).or_else(|| all.iter().find(|f| near(f))).or_else(|| all.iter().find(|f| !title.is_empty() && f.title == title)).or_else(|| all.iter().find(|_| !title.is_empty() && all.len() == 1));
        hit.map(|f| f.at.clone())
    }

    fn questions(r: &Ref) -> [Call; 6] {
        [
            Call::property(&r.0, &r.1, ON, "Name"),
            Self::call(r, ON, "GetRole"),
            Self::call(r, ON, "GetState"),
            Self::call(r, ON, "GetInterfaces"),
            Self::call(r, COMPONENT, "GetExtents").with("u", vec![V::U32(0)]),
            Call::property(&r.0, &r.1, ON, "ChildCount"),
        ]
    }

    fn make(r: &Ref, depth: usize, told: &[Result<V>], choosing: bool) -> (Node, usize, bool, bool) {
        let get = |i: usize| told.get(i).and_then(|t| t.as_ref().ok());
        let state = get(2).map_or(States(0), States::read);
        let faces: HashSet<&str> = get(3).map(|v| v.list().iter().map(V::text).collect()).unwrap_or_default();
        let number = get(1).and_then(V::number).unwrap_or(67.0) as u32;
        let mut n = Node { id: id(r), depth, name: get(0).map(|v| v.text().to_string()).unwrap_or_default(), role: role(number).into(), rect: get(4).map(rect).unwrap_or_default(), ..Node::default() };
        if number == 61 && state.has(EDITABLE) {
            n.role = if state.has(MULTI_LINE) { "document".into() } else { "text box".into() };
        }
        n.focused = state.has(FOCUSED);
        n.disabled = !state.has(ENABLED) && !state.has(SENSITIVE);
        n.secret = number == 40;
        n.away = !state.has(SHOWING);
        let acts = faces.contains(ACTION);
        match n.role.as_str() {
            "checkbox" | "switch" => (n.checked, n.mixed) = (Some(state.has(CHECKED)), state.has(MIXED)),
            "radio button" => n.checked = Some(state.has(CHECKED)),
            "toggle button" => n.checked = Some(state.has(PRESSED) || state.has(CHECKED)),
            "menu item" if number != 35 => n.checked = Some(state.has(CHECKED)),
            _ => {}
        }
        if acts {
            match n.role.as_str() {
                "checkbox" | "switch" | "toggle button" => n.can.push(Can::Toggle),
                "combo box" => {
                    n.can.push(Can::Open);
                    n.open = Some(state.has(EXPANDED));
                }
                "button" | "radio button" | "menu item" | "menu" | "link" | "icon" | "tab" => n.can.push(Can::Press),
                _ => {}
            }
        }
        if state.has(EXPANDABLE) && n.role != "combo box" {
            n.open = Some(state.has(EXPANDED));
            if acts {
                n.can.push(Can::Open);
            }
        }
        if state.has(SELECTABLE) && matches!(n.role.as_str(), "list item" | "tab" | "row" | "tree item" | "cell" | "icon") {
            n.selected = Some(state.has(SELECTED));
            if choosing {
                n.can.push(Can::Select);
            }
        }
        if state.has(EDITABLE) && faces.contains(EDIT) || matches!(n.role.as_str(), "slider" | "spinner") && faces.contains(VALUE) {
            n.can.push(Can::Set);
        }
        if faces.contains(COMPONENT) {
            n.can.push(Can::Show);
        }
        n.fixed = matches!(n.role.as_str(), "text box" | "document") && !state.has(EDITABLE);
        let kids = get(5).and_then(V::number).unwrap_or(0.0).max(0.0) as usize;
        (n, kids, faces.contains(TEXT), state.has(MANAGES))
    }

    /// What a field holds.
    fn values(&mut self, nodes: &mut [(Node, bool)], within: Duration) {
        let mut asked = Vec::new();
        let mut who = Vec::new();
        for (i, (n, text)) in nodes.iter().enumerate() {
            let Some(r) = of(&n.id) else { continue };
            if n.secret {
                asked.push(Call::property(&r.0, &r.1, TEXT, "CharacterCount"));
                who.push(i);
            } else if matches!(n.role.as_str(), "slider" | "spinner") {
                // What stands in it need not be what it holds.
                if *text {
                    asked.push(Self::call(&r, TEXT, "GetText").with("ii", vec![V::I32(0), V::I32(-1)]));
                    who.push(i);
                }
                for what in ["CurrentValue", "MinimumValue", "MaximumValue"] {
                    asked.push(Call::property(&r.0, &r.1, VALUE, what));
                    who.push(i);
                }
            } else if *text && matches!(n.role.as_str(), "text box" | "document" | "combo box") || *text && n.name.is_empty() && matches!(n.role.as_str(), "text" | "label" | "paragraph" | "link" | "heading") {
                asked.push(Self::call(&r, TEXT, "GetText").with("ii", vec![V::I32(0), V::I32(-1)]));
                who.push(i);
            } else if n.role == "progress bar" {
                asked.push(Call::property(&r.0, &r.1, VALUE, "CurrentValue"));
                who.push(i);
            }
        }
        let mut numbers: HashMap<usize, Vec<Option<f64>>> = HashMap::new();
        for (i, told) in who.into_iter().zip(self.bus.all(&asked, within)) {
            let n = &mut nodes[i].0;
            if matches!(n.role.as_str(), "slider" | "spinner") && !matches!(&told, Ok(v) if v.number().is_none()) {
                numbers.entry(i).or_default().push(told.ok().and_then(|v| v.number()));
                continue;
            }
            let Ok(v) = told else { continue };
            if n.secret {
                n.value = Some(if v.number().unwrap_or(0.0) > 0.0 { "*".into() } else { String::new() });
            } else if let Some(f) = v.number() {
                n.value = Some(shown(f));
            } else if matches!(n.role.as_str(), "text box" | "document" | "combo box" | "spinner" | "slider") {
                n.value = Some(v.text().to_string());
            } else {
                n.name = v.text().replace('\u{fffc}', "").to_string();
            }
        }
        for (i, all) in numbers {
            // Where the text could not be read, its place is taken too.
            let [.., now, low, high] = all[..] else { continue };
            let n = &mut nodes[i].0;
            n.number = now;
            n.range = low.zip(high).filter(|(l, h)| h > l && l.abs() < 1e12 && h.abs() < 1e12);
            if let Some(v) = now.filter(|_| n.value.as_deref().unwrap_or("").is_empty()) {
                n.value = Some(shown(v));
            }
        }
    }

    /// The words of a label that belongs to a field are the field's name. A
    /// list that goes by what is chosen in it shows that instead.
    fn labels(&mut self, nodes: &mut [(Node, bool)], within: Duration) -> HashSet<String> {
        let named = |n: &Node| n.role == "combo box" && n.value.as_deref().unwrap_or("").trim().is_empty() && !n.name.trim().is_empty();
        let who: Vec<usize> = nodes.iter().enumerate().filter(|(_, (n, _))| LABELLED.contains(&n.role.as_str()) && (n.name.trim().is_empty() || named(n))).map(|(i, _)| i).collect();
        if who.is_empty() {
            return HashSet::new();
        }
        let asked: Vec<Call> = who.iter().filter_map(|i| of(&nodes[*i].0.id)).map(|r| Self::call(&r, ON, "GetRelationSet")).collect();
        let told = self.bus.all(&asked, within);
        let by: Vec<(usize, Ref)> = who.into_iter().zip(told).filter_map(|(i, t)| Some((i, labelled_by(&t.ok()?)?))).collect();
        let asked: Vec<Call> = by.iter().map(|(_, r)| Call::property(&r.0, &r.1, ON, "Name")).collect();
        let told = self.bus.all(&asked, within);
        let mut used = HashSet::new();
        for ((i, r), name) in by.into_iter().zip(told) {
            let name = name.map(|n| n.text().trim().trim_end_matches(':').trim_end().to_string()).unwrap_or_default();
            let n = &mut nodes[i].0;
            if name.is_empty() || name == n.name.trim() {
                continue;
            }
            if named(n) {
                n.value = Some(std::mem::take(&mut n.name));
            }
            n.name = name;
            used.insert(id(&r));
        }
        used
    }

    /// What is chosen in a list that does not say it by itself.
    fn chosen(&mut self, nodes: &mut [(Node, bool)], within: Duration) {
        let silent = |n: &Node| n.role == "combo box" && n.value.as_deref().unwrap_or("").replace('\u{fffc}', "").trim().is_empty();
        let who: Vec<(usize, Ref)> = nodes.iter().enumerate().filter(|(_, (n, _))| silent(n)).filter_map(|(i, (n, _))| Some((i, of(&n.id)?))).collect();
        if who.is_empty() {
            return;
        }
        // How many first: not all bear being asked for one where none is.
        let asked: Vec<Call> = who.iter().map(|(_, r)| Call::property(&r.0, &r.1, SELECTION, "NSelectedChildren")).collect();
        let told = self.bus.all(&asked, within);
        let who: Vec<(usize, Ref)> = who.into_iter().zip(told).filter(|(_, t)| t.as_ref().ok().and_then(V::number).is_some_and(|n| n >= 1.0)).map(|(w, _)| w).collect();
        let asked: Vec<Call> = who.iter().map(|(_, r)| Self::call(r, SELECTION, "GetSelectedChild").with("i", vec![V::I32(0)])).collect();
        let told = self.bus.all(&asked, within);
        let which: Vec<(usize, Ref)> = who.into_iter().zip(told).filter_map(|((i, _), t)| Some((i, refs(&V::List(vec![t.ok()?])).pop()?))).collect();
        let asked: Vec<Call> = which.iter().map(|(_, r)| Call::property(&r.0, &r.1, ON, "Name")).collect();
        let told = self.bus.all(&asked, within);
        for ((i, _), name) in which.into_iter().zip(told) {
            let name = name.map(|n| n.text().trim().to_string()).unwrap_or_default();
            let n = &mut nodes[i].0;
            if !name.is_empty() && name != n.name.trim() {
                n.value = Some(name);
            }
        }
    }

    /// What is in view of a window, and what is known of the rest.
    pub fn tree(&mut self, root: &Ref, most: usize) -> Tree {
        if self.sweeps.len() > 12 {
            self.sweeps.clear();
            self.facts.clear();
        }
        let mut s = self.sweeps.remove(root).unwrap_or_else(|| Sweep::new(id(root), root.clone()));
        if !s.look(self, Rect::default(), Instant::now() + SOON) {
            return Tree { cut: true, ..Tree::default() };
        }
        let mut out = s.tree(self, most);
        self.sweeps.insert(root.clone(), s);
        for n in &out.nodes {
            if let Some(p) = n.within {
                self.panes.insert(n.id.clone(), p);
            }
            // Of what makes up its entries as they are looked at, more than
            // these are not asked for.
            out.rest += self.facts.get(&n.id).filter(|f| f.manages).map_or(0, |f| f.kids.saturating_sub(KIDS));
        }
        out.nodes.retain(|n| !(matches!(n.role.as_str(), "label" | "text") && self.used.contains(&n.id)));
        out
    }

    /// Read on in a window for about so long; how much is left.
    pub fn more(&mut self, root: &Ref, most: Duration) -> usize {
        let Some(mut s) = self.sweeps.remove(root) else { return 0 };
        let end = Instant::now() + most;
        // One that is busy is not given more and more to answer.
        let left = if self.bus.behind(&root.0, most) { s.left() } else { s.more(self, end) };
        self.sweeps.insert(root.clone(), s);
        left
    }

    /// What lies outside the pane it scrolls in is not to be seen, whatever
    /// its program says.
    fn clip(n: &mut Node, pane: Option<Rect>) {
        n.within = pane;
        // Without a place it is not drawn at all.
        n.away |= pane.is_some() && n.rect.empty();
        if let Some(p) = pane.filter(|p| !p.empty() && !n.rect.empty()) {
            let seen = n.rect.meet(&p);
            n.away |= seen.w < n.rect.w.min(8) || seen.h < n.rect.h.min(p.h) / 2;
        }
    }

    pub fn node(&mut self, id: &str) -> Option<Node> {
        let r = of(id)?;
        let told = self.bus.all(&Self::questions(&r), Duration::from_millis(800));
        if told[1].is_err() || told[2].is_err() {
            return None;
        }
        let (mut node, _, text, _) = Self::make(&r, 0, &told, self.parents.contains_key(id));
        Self::clip(&mut node, self.panes.get(id).copied());
        let mut one = [(node, text)];
        self.values(&mut one, Duration::from_millis(500));
        self.labels(&mut one, Duration::from_millis(500));
        self.chosen(&mut one, Duration::from_millis(500));
        let [(node, _)] = one;
        Some(node)
    }

    /// What lies at a place of the screen in this frame now, the innermost
    /// first, whatever covers it.
    pub fn under(&mut self, frame: &Ref, x: i32, y: i32, until: &str) -> Option<Vec<Node>> {
        let mut deep = frame.clone();
        let mut seen: HashSet<Ref> = HashSet::from([deep.clone()]);
        for _ in 0..40 {
            let Ok(v) = self.bus.ask(Self::call(&deep, COMPONENT, "GetAccessibleAtPoint").with("iiu", vec![V::I32(x), V::I32(y), V::U32(0)])) else { break };
            let Some(next) = refs(&V::List(vec![v])).pop().filter(|r| seen.insert(r.clone())) else { break };
            deep = next;
        }
        if deep == *frame {
            return None;
        }
        let mut out = Vec::new();
        for _ in 0..24 {
            let Some(n) = self.node(&id(&deep)) else { break };
            out.push(n);
            if deep == *frame || id(&deep) == until {
                break;
            }
            let known = self.parents.get(&id(&deep)).cloned();
            let Some(up) = known.or_else(|| refs(&V::List(vec![self.bus.ask(Call::property(&deep.0, &deep.1, ON, "Parent")).ok()?])).pop()) else { break };
            deep = up;
        }
        (!out.is_empty()).then_some(out)
    }

    pub fn act(&mut self, id: &str, act: &Act) -> Result<bool> {
        let Some(r) = of(id) else { return Ok(false) };
        let mut ask = |c: Call| -> bool {
            match self.bus.ask(c) {
                Ok(V::Bool(b)) => b,
                Ok(_) => true,
                // It is showing a dialog and answers when that is closed.
                Err(e) => e == "no answer",
            }
        };
        Ok(match act {
            Act::Press | Act::Toggle => ask(Self::call(&r, ACTION, "DoAction").with("i", vec![V::I32(0)])),
            Act::Open(_) => {
                // One by one: some versions of the toolkits' bridge end their
                // program when all are asked for at once (GetActions).
                let many = self.bus.ask(Call::property(&r.0, &r.1, ACTION, "NActions")).ok().and_then(|v| v.number()).unwrap_or(0.0) as i32;
                let asked: Vec<Call> = (0..many.min(20)).map(|i| Self::call(&r, ACTION, "GetName").with("i", vec![V::I32(i)])).collect();
                let names: Vec<String> = self.bus.all(&asked, Duration::from_millis(500)).into_iter().map(|n| n.map(|n| n.text().to_string()).unwrap_or_default()).collect();
                let at = names.iter().position(|n| n.contains("expand") || n.contains("press") || n.contains("open") || n.contains("popup")).unwrap_or(0);
                self.bus.ask(Self::call(&r, ACTION, "DoAction").with("i", vec![V::I32(at as i32)])).is_ok_and(|v| v.yes())
            }
            Act::Select => {
                let Some(parent) = self.parents.get(id).cloned() else { return Ok(false) };
                let Some(at) = self.bus.ask(Self::call(&r, ON, "GetIndexInParent")).ok().and_then(|v| v.number()).filter(|n| *n >= 0.0) else { return Ok(false) };
                let _ = self.bus.ask(Self::call(&parent, SELECTION, "ClearSelection"));
                self.bus.ask(Self::call(&parent, SELECTION, "SelectChild").with("i", vec![V::I32(at as i32)])).is_ok_and(|v| v.yes())
            }
            Act::Set(text) => {
                // A number goes to what holds it, not into its field: some
                // take over what stands there only when the field is left.
                let number = text.trim().parse::<f64>().ok();
                let set = |n: f64| Self::call(&r, PROPERTIES, "Set").with("ssv", vec![V::Str(VALUE.into()), V::Str("CurrentValue".into()), V::Any("d".into(), Box::new(V::F64(n)))]);
                if let Some(n) = number {
                    let holds = self.bus.ask(Self::call(&r, ON, "GetInterfaces")).is_ok_and(|f| f.list().iter().any(|f| f.text() == VALUE));
                    if holds && self.bus.ask(set(n)).is_ok() {
                        let now = self.bus.ask(Call::property(&r.0, &r.1, VALUE, "CurrentValue")).ok().and_then(|v| v.number());
                        if now.is_some_and(|now| (now - n).abs() < 1e-6) {
                            return Ok(true);
                        }
                    }
                }
                let mut ask = |c: Call| self.bus.ask(c).map_or_else(|e| e == "no answer", |v| !matches!(v, V::Bool(false)));
                if ask(Self::call(&r, EDIT, "SetTextContents").with("s", vec![V::Str(text.clone())])) {
                    return Ok(true);
                }
                number.is_some_and(|n| ask(set(n)))
            }
            // Anywhere in view.
            Act::Show => ask(Self::call(&r, COMPONENT, "ScrollTo").with("u", vec![V::U32(6)])),
            Act::Focus => ask(Self::call(&r, COMPONENT, "GrabFocus")),
            // It has no word for this: the wheel does it.
            Act::Scroll { .. } | Act::Mark | Act::Write(_) | Act::Bring(_) => false,
        })
    }

    /// Whether the screen is locked, as far as the desktop tells.
    pub fn locked() -> bool {
        let Ok(mut session) = Bus::session() else { return false };
        [("org.freedesktop.ScreenSaver", "/org/freedesktop/ScreenSaver", "org.freedesktop.ScreenSaver"), ("org.gnome.ScreenSaver", "/org/gnome/ScreenSaver", "org.gnome.ScreenSaver")].into_iter().any(|(to, path, on)| session.ask(Call::new(to, path, on, "GetActive")).is_ok_and(|v| v.yes()))
    }
}

/// Every level is one round of questions, all of them at once.
impl Ask for Atspi {
    type El = Ref;

    fn each(&mut self, els: &[Ref], until: Instant) -> Vec<Option<Node>> {
        if Instant::now() >= until {
            return els.iter().map(|_| None).collect();
        }
        let left = || until.saturating_duration_since(Instant::now()).max(Duration::from_millis(40));
        let asked: Vec<Call> = els.iter().flat_map(Self::questions).collect();
        let told = self.bus.all(&asked, left());
        let mut out: Vec<Option<Node>> = els.iter().map(|_| None).collect();
        let (mut who, mut nodes) = (Vec::new(), Vec::new());
        for (i, (r, t)) in els.iter().zip(told.chunks(6)).enumerate() {
            if t.iter().all(std::result::Result::is_err) {
                continue;
            }
            let choosing = self.parents.get(&id(r)).and_then(|p| self.facts.get(&id(p))).is_some_and(|f| f.chooses);
            let (node, kids, text, manages) = Self::make(r, 0, t, choosing);
            let chooses = t[3].as_ref().is_ok_and(|f| f.list().iter().any(|f| f.text() == SELECTION));
            self.facts.insert(node.id.clone(), Facts { kids, manages, chooses });
            who.push(i);
            nodes.push((node, text));
        }
        self.values(&mut nodes, left());
        let used = self.labels(&mut nodes, left());
        self.used.extend(used);
        self.chosen(&mut nodes, left());
        for (i, (n, _)) in who.into_iter().zip(nodes) {
            out[i] = Some(n);
        }
        self.short |= Instant::now() >= until;
        out
    }

    fn below(&mut self, of: &[(Ref, Node)], until: Instant) -> Vec<Option<Vec<Kid<Ref>>>> {
        if Instant::now() >= until {
            return of.iter().map(|_| None).collect();
        }
        let facts: Vec<Facts> = of.iter().map(|(r, _)| self.facts.get(&id(r)).copied().unwrap_or_default()).collect();
        let mut asked = Vec::new();
        for ((r, _), f) in of.iter().zip(&facts) {
            if f.manages {
                asked.extend((0..f.kids.min(KIDS)).map(|i| Self::call(r, ON, "GetChildAtIndex").with("i", vec![V::I32(i as i32)])));
            } else if f.kids > 0 {
                asked.push(Self::call(r, ON, "GetChildren"));
            }
        }
        let mut lost = false;
        let mut told = self.bus.all(&asked, until.saturating_duration_since(Instant::now()).max(Duration::from_millis(40))).into_iter();
        let out = of
            .iter()
            .zip(&facts)
            .map(|((r, _), f)| {
                let below: Vec<Ref> = if f.manages {
                    let some: Vec<V> = (0..f.kids.min(KIDS)).filter_map(|_| told.next()?.ok()).collect();
                    lost |= some.len() < f.kids.min(KIDS);
                    refs(&V::List(some))
                } else if f.kids > 0 {
                    refs(&told.next()?.ok()?)
                } else {
                    Vec::new()
                };
                Some(
                    below
                        .into_iter()
                        .map(|k| {
                            let name = id(&k);
                            self.parents.insert(name.clone(), r.clone());
                            Kid { id: name, el: k, is: Is::There }
                        })
                        .collect(),
                )
            })
            .collect();
        self.short |= lost;
        out
    }

    fn short(&mut self) -> bool {
        std::mem::take(&mut self.short)
    }

    /// A page that is not shown is not read, but the entries of a closed list
    /// are: they can be chosen.
    fn shut(&self, n: &Node, hidden: bool) -> bool {
        let closed = n.away && !matches!(n.role.as_str(), "combo box" | "menu" | "list" | "tree" | "table" | "row" | "list item" | "menu item" | "window");
        n.role == "scroll bar" || closed && hidden || self.facts.get(&n.id).is_some_and(|f| f.kids == 0)
    }

    /// A list may scroll without anything around it that says so.
    fn clips(&self, n: &Node) -> bool {
        matches!(n.role.as_str(), "scroll area" | "list" | "table" | "tree")
    }

    fn fit(&self, n: &mut Node, _: Option<&Node>, pane: Option<Rect>) {
        Self::clip(n, pane);
    }

    fn turned(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sweep::before;

    #[test]
    fn states_and_roles_are_read() {
        let s = States::read(&V::List(vec![V::U32(1 << 25 | 1 << 8), V::U32(1 << 9)]));
        assert!(s.has(SHOWING) && s.has(ENABLED) && s.has(41) && !s.has(FOCUSED));
        assert_eq!((role(43), role(79), role(23)), ("button", "text box", "window"));
        assert_eq!(rect(&V::List(vec![V::I32(1), V::I32(2), V::I32(-1), V::I32(4)])), Rect::default());
        assert!(before(&Rect::new(0, 0, 10, 10), &Rect::new(20, 2, 10, 10)) && before(&Rect::new(50, 0, 10, 10), &Rect::new(0, 20, 10, 10)));
        let mut low = Node { rect: Rect::new(0, 95, 50, 20), ..Node::default() };
        Atspi::clip(&mut low, Some(Rect::new(0, 0, 100, 100)));
        assert!(low.away, "less than half of it shows");
        let whom = V::List(vec![V::List(vec![V::Str(":1.4".into()), V::Path("/a/label".into())])]);
        assert_eq!(labelled_by(&V::List(vec![V::List(vec![V::U32(1), V::List(vec![])]), V::List(vec![V::U32(2), whom])])), Some((":1.4".into(), "/a/label".into())));
        assert_eq!((shown(9.5), shown(1.0)), ("9.500".into(), "1".into()));
        assert_eq!(of(&id(&(":1.4".into(), "/a/b".into()))), Some((":1.4".into(), "/a/b".into())));
    }
}
