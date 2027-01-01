//! What a call presses. While it is judged the page is asked what lies there
//! and what has the keyboard, so the person is asked by the name the control
//! has at that moment; right before each press it is asked again ([`Guard`]).
//! Where the page names nothing, the agent's own word for it (`does`) counts,
//! and the question says that the name is not known.

use super::aim::{as_index, Picked, Want};
use super::hide::steps_of;
use super::page::{Line, View};
use super::steps::{as_text, fields_of};
use super::Pilot;
use crate::browser::dom::selector_map::DomState;
use crate::browser::input::press::{self, Gate, How, Press, Under};
use crate::browser::session::{BrowserInstance, Page};
use crate::browser::{DaemonState, IndexSource};
use crate::permissions::acts::sending::{put_pieces, typed_beside};
use crate::permissions::acts::whom::shown;
use crate::permissions::acts::{agreed, agrees, entered, own_machine, pressed, said, sending, sends_nothing, Sending, POSTS};
use crate::tools::browser::{site_of, Call};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, Weak};

/// What an action does to a page, as far as pressing goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Does {
    /// Reads, moves the view or the pointer.
    Looks,
    /// Another page is there afterwards.
    Goes,
    Writes,
    Fills,
    Keys,
    Points,
    /// Lets something go at another place.
    Drops,
    Swipes,
    Chooses,
    Answers,
    /// A script of the agent's.
    Runs,
    /// Presses nothing on a page.
    Other,
    /// Steps that could not be read.
    Steps,
}

/// Every action the tool takes stands here; a test holds the list against
/// what is registered. One that does not is taken for a press of which
/// nothing is known.
pub fn does(action: &str) -> Option<Does> {
    Some(match action {
        "help" | "state" | "shot" | "decode" | "diff" | "align" | "frames" | "focus" | "tabs" | "apis" | "downloads" | "console" | "events" | "history" | "heartbeat" | "screenshot" | "viewport_size"
        | "element_bounds" | "find_text" | "find_elements" | "search_page" | "dropdown_options" | "wait" | "wait_for_visual_change" | "find" | "read" | "scroll" | "mouse_wheel" | "mouse_move" | "extract" => Does::Looks,
        "navigate" | "go_back" | "search" | "switch" | "close" | "start" => Does::Goes,
        "input" => Does::Writes,
        "fill" => Does::Fills,
        "send_keys" | "key_press" | "key_hold" | "key_down" | "type_paced" => Does::Keys,
        "click" | "mouse_click" | "mouse_down" | "mouse_hold" | "touch_tap" => Does::Points,
        "mouse_up" | "mouse_drag" | "drag_native" => Does::Drops,
        "touch_swipe" => Does::Swipes,
        "select_dropdown" => Does::Chooses,
        "resolve_dialog" => Does::Answers,
        "js" | "evaluate" => Does::Runs,
        "fetch" | "key_up" | "upload_file" | "save_as_pdf" | "done" | "show_window" | "stop_loading" | "dialog_mode" | "memory" | "handoff" | "observer_note" | "stop" | "read_file" | "write_file" | "replace_file" => Does::Other,
        "batch" | "play" | "act" => Does::Steps,
        _ => return None,
    })
}

/// One press of a call, as it was judged.
#[derive(Clone, Debug, Default)]
pub struct Pressed {
    pub how: Option<How>,
    /// How the call points at it: "12", "Save", "120, 40".
    pub at: String,
    /// What the page calls it, or what Enter presses there.
    pub name: String,
    pub effects: Vec<&'static str>,
    pub sends: Option<Sending>,
    /// The call's own word for it.
    does: String,
    /// The page names nothing there, or it cannot be known yet.
    pub unnamed: bool,
    /// Told by the call's words, or by a page that will have changed by then.
    guess: bool,
    /// The call does nothing before it.
    first: bool,
    /// Enter between two lines of a text: a new line, or it sends.
    inner: bool,
    /// Into a field.
    field: bool,
    /// What it stands with, what tells it from others like it, and whether
    /// there are any.
    beside: Vec<String>,
    row: String,
    among: bool,
    /// The number of its step, counted from 0, where the call has steps.
    step: Option<usize>,
}

/// What a call presses, and whether it does nothing beside writing and
/// sending that.
#[derive(Clone, Debug, Default)]
pub struct Judged {
    pub presses: Vec<Pressed>,
    pub alone: bool,
}

impl Judged {
    /// As `@page` says it, beside the sites.
    pub fn put(&self, page: &mut serde_json::Map<String, Value>) {
        let mut effects: Vec<&str> = Vec::new();
        self.presses.iter().flat_map(|p| &p.effects).for_each(|e| if !effects.contains(e) { effects.push(e) });
        let mut sends: Vec<&Sending> = Vec::new();
        self.presses.iter().filter_map(|p| p.sends.as_ref()).for_each(|s| if !sends.contains(&s) { sends.push(s) });
        // What it is called, and what it stands with if others are called so.
        let (mut names, mut of) = (serde_json::Map::new(), serde_json::Map::new());
        for p in self.presses.iter().filter(|p| !p.guess && !p.name.is_empty() && !p.at.is_empty()) {
            names.insert(p.at.clone(), json!(p.name));
            if p.row.is_empty() { of.remove(&p.at) } else { of.insert(p.at.clone(), json!(p.row)) };
        }
        let steps: Vec<Value> = self.presses.iter().filter(|p| !p.effects.is_empty()).filter_map(|p| {
            let mut step = json!({"at": p.step?, "acts": p.effects});
            if !p.at.is_empty() {
                step["key"] = json!(p.at);
            }
            Some(step)
        }).collect();
        if !effects.is_empty() {
            page.insert("acts".into(), json!(effects));
        }
        if !sends.is_empty() {
            page.insert("sends".into(), json!(sends));
            if self.alone {
                page.insert("alone".into(), json!(true));
            }
        }
        if !names.is_empty() {
            page.insert("names".into(), Value::Object(names));
        }
        if !of.is_empty() {
            page.insert("of".into(), Value::Object(of));
        }
        if !steps.is_empty() {
            page.insert("steps".into(), Value::Array(steps));
        }
        if self.presses.iter().any(|p| p.unnamed) {
            page.insert("unnamed".into(), json!(true));
        }
    }
}

fn pairs(all: &[(String, String)]) -> Vec<(&str, &str)> {
    all.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect()
}

/// What pressing does that is asked about, each with the control it is.
fn effects(how: How, u: &Under, inner: bool) -> Vec<(&'static str, String)> {
    let near = pairs(&u.near);
    let quiet = |name: &str, e: &&'static str| *e == POSTS && sends_nothing(name, &near, &u.fields);
    let of = |name: &str| pressed(name, &u.title).filter(|e| !quiet(name, e)).or_else(|| agrees(name).then(|| agreed(&u.says)).flatten());
    let named = || u.names.iter().filter_map(|(_, name)| Some((of(name)?, name.clone()))).collect::<Vec<_>>();
    match how {
        How::Point | How::Script => named(),
        How::Answer => agreed(&u.says).map(|e| (e, String::new())).into_iter().collect(),
        How::Drop => named().into_iter().chain(u.zones.iter().filter_map(|z| Some((of(z).or_else(|| agreed(z))?, z.clone())))).collect(),
        How::Space => u.names.iter().filter(|(role, _)| role != "link").filter_map(|(_, name)| Some((of(name)?, name.clone()))).collect(),
        How::Enter | How::SendKeys => {
            let Some(field) = &u.field else { return named() };
            let after = pairs(&u.after);
            let effect = entered(field, after.iter().copied(), &u.title);
            let fires = after.iter().find(|(role, name)| role.contains("button") && pressed(name, &u.title) == effect).map(|(_, name)| *name).unwrap_or("");
            let effect = effect.filter(|e| !quiet(fires, e));
            // With Ctrl it is sent, whatever the buttons are called.
            let effect = effect.or((how == How::SendKeys && !sends_nothing(fires, &near, &u.fields)).then_some(POSTS));
            // A new line in a comment buys nothing.
            effect.filter(|e| !inner || *e == POSTS).map(|e| (e, fires.to_string())).into_iter().collect()
        }
    }
}

/// One press, told from what lies there.
fn told(how: How, u: &Under, does: &str, inner: bool, site: &str, wrote: &[(String, String)]) -> Pressed {
    let mut all = effects(how, u, inner);
    all.extend(said(does).filter(|_| !does.trim().is_empty()).map(|e| (e, String::new())));
    let mut fields = u.fields.clone();
    typed_beside(&mut fields, &u.pieces);
    for (name, text) in wrote {
        match fields.iter_mut().find(|(n, _)| n == name) {
            Some(had) => had.1 = text.clone(),
            None => fields.push((name.clone(), text.clone())),
        }
    }
    put_pieces(&mut fields, &u.pieces);
    let first = all.iter().map(|(_, name)| name.as_str()).find(|n| !n.is_empty());
    let name = first.or(u.names.first().map(|(_, n)| n.as_str())).unwrap_or("").to_string();
    let sends = all.iter().find(|(e, _)| *e == POSTS).map(|(_, by)| sending(if by.is_empty() { does } else { by }, site, &u.title, &pairs(&u.near), &fields));
    let mut kinds: Vec<&'static str> = Vec::new();
    all.iter().for_each(|(e, _)| if !kinds.contains(e) { kinds.push(*e) });
    Pressed { how: Some(how), name, effects: kinds, sends, does: does.to_string(), unnamed: u.unknown, inner, field: u.field.is_some(), beside: u.beside.clone(), row: u.row.clone(), among: u.among, ..Pressed::default() }
}

/// What a script presses and sends: the controls its words lead to, or else
/// the words; the forms it sends off, its own requests, and what the page's
/// functions it calls are named after.
fn scripted(code: &str, u: Option<&Under>, does: &str, site: &str) -> Option<Pressed> {
    let (clicks, submits, sends) = (press::clicks_by_script(code), press::submits_by_script(code), press::sends_by_script(code));
    let called: Vec<(&'static str, String)> = press::calls_by_script(code).into_iter().filter_map(|name| Some((pressed(&name, "")?, name))).collect();
    if !clicks && !submits && !sends && called.is_empty() {
        return None;
    }
    let mut here = Under { title: u.map(|u| u.title.clone()).unwrap_or_default(), ..Under::default() };
    if clicks {
        let words: Vec<String> = press::words_in(code).iter().map(|w| w.trim().to_lowercase()).filter(|w| w.chars().count() > 1).collect();
        let all = u.map(|u| u.names.clone()).unwrap_or_default();
        // One that is looked for by its words is that one.
        let meant: Vec<(String, String)> = all.iter().filter(|(_, n)| words.iter().any(|w| n.to_lowercase().contains(w))).cloned().collect();
        here.names = if meant.is_empty() { all } else { meant };
        if here.names.is_empty() {
            here.names = press::words_in(code).into_iter().filter(|w| pressed(w, "").is_some()).map(|w| (String::new(), w)).collect();
        }
    }
    let mut p = told(How::Script, &here, does, false, site, &[]);
    for (effect, name) in called {
        if !p.effects.contains(&effect) {
            p.effects.push(effect);
        }
        if p.name.is_empty() {
            p.name = name;
        }
    }
    // A form that only looks for something sends nothing.
    let form = submits && !u.is_some_and(|u| sends_nothing("", &pairs(&u.near), &u.fields));
    if (form || sends) && !p.effects.contains(&POSTS) {
        p.effects.push(POSTS);
    }
    p.unnamed = clicks && here.names.is_empty();
    if p.effects.contains(&POSTS) {
        // It goes where the script says, which need not be this site.
        let to = press::sent_to(code).iter().filter_map(|url| site_of(url)).find(|to| to != site && !own_machine(to));
        let (mut fields, pieces) = u.map(|u| (u.fields.clone(), u.pieces.as_slice())).unwrap_or_default();
        typed_beside(&mut fields, pieces);
        put_pieces(&mut fields, pieces);
        p.sends = Some(sending("", to.as_deref().unwrap_or(site), &here.title, &[], &fields));
    }
    Some(p)
}

/// What the agent has seen of its tab.
#[derive(Clone, Default)]
pub struct Known {
    view: Option<Arc<View>>,
    lines: Arc<BTreeMap<u64, Line>>,
    /// What an open dialog asks.
    asked: String,
}

impl Known {
    pub fn of(state: &DaemonState, tab: &str) -> Known {
        let open = state.instance().and_then(|inst| crate::browser::input::dialogs::pending_on(state, &inst, tab));
        let asked = open.and_then(|d| Some(d.get("message")?.as_str()?.to_string())).unwrap_or_default();
        let t = state.ext::<Pilot>().tabs.lock().unwrap().get(tab).cloned().unwrap_or_default();
        Known { view: t.latest, lines: t.seen, asked }
    }

    /// A control as the last view has it.
    fn under(&self, index: u64) -> Option<Under> {
        let l = self.lines.get(&index)?;
        let mut u = Under { role: l.role.clone(), ..Under::default() };
        if l.is_field() { u.field = Some(l.name.clone()) } else { u.names.push((l.role.clone(), l.name.clone())) }
        let Some(v) = &self.view else { return Some(u) };
        u.title = v.title.clone();
        let controls = |lines: &[Line]| lines.iter().filter(|l| l.index.is_some()).map(|l| (l.role.clone(), l.name.clone())).collect::<Vec<_>>();
        if let Some(at) = v.lines.iter().position(|l| l.index == Some(index)) {
            u.near = controls(&v.lines[..at]).into_iter().rev().take(12).collect();
            u.after = v.lines[at + 1..].iter().filter(|l| l.index.is_some() && !l.is_field()).take(12).map(|l| (l.role.clone(), l.name.clone())).collect();
        }
        u.fields = v.lines.iter().filter(|l| matches!(l.role.as_str(), "textbox" | "searchbox" | "combobox") && !l.value().is_empty()).map(|l| (l.name.clone(), l.value().to_string())).collect();
        Some(u)
    }

    fn focused(&self) -> Option<Under> {
        self.under(self.view.as_ref()?.lines.iter().find(|l| l.focused)?.index?)
    }
}

/// Asks the page as it is now.
pub struct Eye {
    state: Arc<DaemonState>,
    inst: Arc<BrowserInstance>,
    page: Page,
}

impl Eye {
    /// None where the page cannot answer: it is gone, or a dialog is open.
    pub async fn on(state: &Arc<DaemonState>, tab: &str) -> Option<Eye> {
        let inst = state.instance().filter(|i| i.is_alive())?;
        if crate::browser::input::dialogs::pending_on(state, &inst, tab).is_some() {
            return None;
        }
        let page = inst.page(tab).await.ok()?;
        Some(Eye { state: state.clone(), inst, page })
    }

    async fn point(&self, how: How, x: f64, y: f64) -> Option<Under> {
        press::at_point(self.page.cdp(), &self.inst, self.page.session_id(), how, x, y).await
    }

    async fn focus(&self) -> Option<Under> {
        press::focused(self.page.cdp(), &self.inst, self.page.session_id()).await
    }

    async fn selector(&self, frame: &Value, selector: &Value) -> Option<Under> {
        press::of_selector(self.page.cdp(), &self.inst, self.page.session_id(), frame, selector).await
    }

    async fn index(&self, index: u64) -> Option<Under> {
        let dom = self.state.ext::<DomState>();
        if let Ok(n) = dom.engine_node(index) {
            let sid = crate::browser::input::targeting::session_for_node(&self.page, &n).await;
            // The numbers of another tab are not this one's.
            if sid != self.page.session_id() && self.inst.registry().by_session(&sid).is_some_and(|t| t.is_page()) {
                return None;
            }
            return press::of_node(self.page.cdp(), &self.inst, &sid, n.frame_id.as_deref(), n.backend_node_id).await;
        }
        let e = dom.synthetic(index)?;
        self.selector(&json!(e.frame_id), &json!(e.selector)).await
    }

    async fn script(&self, c: &Call, code: &str) -> Option<Under> {
        let frame = ["frame_id", "target_id"].iter().find_map(|k| c.params.get(*k)?.as_str());
        let sid = frame.and_then(|f| self.inst.session_for_target(f)).unwrap_or_else(|| self.page.session_id().to_string());
        press::in_script(&self.inst, &sid, code).await
    }
}

/// How a step points at what it presses.
enum Spot {
    Index(u64),
    Words(String),
    Named(Value, Value),
    Point(f64, f64),
}

fn spot(c: &Call, word: &str, end: &str) -> Option<Spot> {
    let p = |k: &str| c.params.get(k).filter(|v| !v.is_null());
    let num = |k: String| p(&k).and_then(|v| v.as_f64().or_else(|| v.as_str()?.trim().parse().ok()));
    let words = p(word).or_else(|| p("target").filter(|_| end.is_empty()));
    if let Some(v) = words.or_else(|| p(&format!("index{end}"))) {
        return match as_index(v) {
            Some(i) => Some(Spot::Index(i)),
            None => v.as_str().map(|s| Spot::Words(s.to_string())),
        };
    }
    if let (Some(f), Some(s)) = (p(&format!("frame_id{end}")), p(&format!("selector{end}"))) {
        return Some(Spot::Named(f.clone(), s.clone()));
    }
    Some(Spot::Point(num(format!("x{end}"))?, num(format!("y{end}"))?))
}

impl Spot {
    fn said(&self) -> String {
        match self {
            Spot::Index(i) => i.to_string(),
            Spot::Words(w) => w.clone(),
            Spot::Named(_, s) => as_text(s),
            Spot::Point(x, y) => format!("{x}, {y}"),
        }
    }

    /// What lies there, and whether the page said so just now; `Err`: only
    /// the call's own words for it are known.
    async fn under(&self, how: How, want: Want, known: &Known, eye: Option<&Eye>) -> Result<(Under, bool), Option<String>> {
        let index = match self {
            Spot::Index(i) => *i,
            Spot::Words(w) => match known.view.as_ref().map(|v| v.pick(w, want)) {
                Some(Picked::One(i)) => i,
                _ => return Err(Some(w.clone())),
            },
            Spot::Named(f, s) => return match eye { Some(e) => e.selector(f, s).await, None => None }.map(|u| (u, true)).ok_or(None),
            Spot::Point(x, y) => return match eye { Some(e) => e.point(how, *x, *y).await, None => None }.map(|u| (u, true)).ok_or(None),
        };
        let now = match eye { Some(e) => e.index(index).await, None => None };
        now.map(|u| (u, true)).or_else(|| Some((known.under(index)?, false))).ok_or(None)
    }
}

/// Which keys of a step may press what has the keyboard.
#[derive(Default)]
struct Typed {
    enter: Option<How>,
    space: bool,
    /// The keyboard went elsewhere before that key, or goes after it.
    moved: bool,
    moves: bool,
    inner: bool,
}

fn typed(c: &Call) -> Typed {
    let text = |k: &str| c.params.get(k).map(as_text).unwrap_or_default();
    let mut out = Typed::default();
    let lines = |text: &str, out: &mut Typed| {
        let last = text.ends_with('\n');
        if text.contains('\n') {
            (out.enter, out.inner) = (Some(How::Enter), !last);
        }
    };
    let keys = match c.action.as_str() {
        "input" | "type_paced" => {
            lines(&text("text"), &mut out);
            return out;
        }
        "send_keys" => text("keys"),
        _ => text("key"),
    };
    if keys == " " {
        out.space = true;
        return out;
    }
    if c.action == "send_keys" && !crate::browser::actions::builtin::keys::is_named(&keys) {
        lines(&keys, &mut out);
        return out;
    }
    let with = c.params.get("modifiers").map(|m| m.to_string().to_lowercase()).unwrap_or_default();
    for chord in keys.split([' ', ',']).filter(|k| !k.is_empty()) {
        let chord = format!("{with}+{}", chord.to_lowercase());
        let key = chord.rsplit('+').next().unwrap_or("");
        match key {
            "enter" | "return" | "numpadenter" | "\n" | "\r" => {
                if out.enter.is_none() {
                    (out.enter, out.moved) = (Some(if ["ctrl", "control", "meta", "cmd", "command"].iter().any(|m| chord.contains(m)) { How::SendKeys } else { How::Enter }), out.moves);
                }
            }
            "space" => (out.space, out.moved) = (true, out.moves),
            "tab" | "escape" | "esc" | "up" | "down" | "left" | "right" | "home" | "end" | "pageup" | "pagedown" => out.moves = true,
            k if k.starts_with("arrow") => out.moves = true,
            _ => {}
        }
    }
    out
}

/// An order for what moves presses the keys it names, and what begins it; no
/// click of it reaches a control ([`super::order`]).
fn keys_of(call: Call) -> Call {
    if call.action != "play" || !super::order::is(&call.params) {
        return call;
    }
    let words = |v: &Value| match v {
        Value::Array(all) => all.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" "),
        v => v.as_str().filter(|s| !s.trim_start().starts_with(['[', '{'])).unwrap_or("").to_string(),
    };
    let keys: Vec<String> = ["keys", "start"].iter().filter_map(|k| call.params.get(*k)).map(words).filter(|k| !k.is_empty()).collect();
    let presses = call.params.contains_key("code") && !keys.is_empty();
    let mut params: serde_json::Map<String, Value> = [("keys".to_string(), json!(keys.join(" ")))].into_iter().collect();
    params.extend(call.params.get("does").map(|d| ("does".to_string(), d.clone())));
    Call { action: if presses { "send_keys" } else { "state" }.into(), params, timeout: call.timeout }
}

/// The steps of a call, each with the number of the one it stands in.
fn numbered(call: &Call) -> Vec<(Option<usize>, Call)> {
    let steps = call.params.get("steps").and_then(Value::as_array).filter(|_| matches!(call.action.as_str(), "batch" | "play"));
    match steps.and_then(|s| s.iter().map(|s| crate::tools::browser::parse_call(s).ok()).collect::<Option<Vec<_>>>()) {
        Some(steps) => steps.iter().enumerate().flat_map(|(n, s)| steps_of(s).into_iter().map(move |c| (Some(n), c))).collect(),
        None => steps_of(call).into_iter().map(|c| (None, c)).collect(),
    }
}

/// Where the keyboard is, as far as the steps so far say.
enum Focus {
    AsItIs,
    In(Box<Under>),
    NotKnown,
}

/// What `call` presses on a page of the site `here`.
pub async fn judge(known: &Known, eye: Option<&Eye>, call: &Call, here: Option<String>) -> Judged {
    let (mut known, mut eye) = (std::borrow::Cow::Borrowed(known), eye);
    let mut out = Judged { presses: Vec::new(), alone: true };
    let mut site = here;
    // Whether a step did anything yet, and whether one pressed something.
    let (mut acted, mut changed) = (false, false);
    let mut focus = Focus::AsItIs;
    let mut wrote: Vec<(String, String)> = Vec::new();
    for (step, c) in numbered(call) {
        let c = keys_of(c);
        let kind = does(&c.action);
        if kind == Some(Does::Looks) {
            continue;
        }
        let word = c.params.get("does").map(as_text).unwrap_or_default();
        let had = out.presses.len();
        if kind == Some(Does::Goes) {
            site = match c.action.as_str() {
                "navigate" => c.params.get("url").and_then(Value::as_str).and_then(site_of),
                "search" => Some(format!("{}.com", c.params.get("engine").and_then(Value::as_str).unwrap_or("duckduckgo").trim().to_ascii_lowercase())),
                _ => site,
            };
            (known, eye, focus) = (std::borrow::Cow::Owned(Known::default()), None, Focus::NotKnown);
            (acted, changed, out.alone) = (true, true, false);
            wrote.clear();
            continue;
        }
        // A page that is being made here buys and sends nothing.
        let place = site.clone().unwrap_or_default();
        let code = (kind == Some(Does::Runs)).then(|| c.params.get("code").map(as_text)).flatten().unwrap_or_default();
        let leaves = press::sent_to(&code).iter().any(|url| !own_machine(&site_of(url).unwrap_or_default()));
        if own_machine(&place) && !leaves {
            (acted, changed, out.alone) = (true, true, false);
            continue;
        }
        let mut writes = false;
        let blank = |at: String, how: How| Pressed { at, how: Some(how), unnamed: true, guess: true, effects: said(&word).filter(|_| !word.trim().is_empty()).into_iter().collect(), does: word.clone(), ..Pressed::default() };
        // One press at a place of the page.
        macro_rules! at {
            ($spot:expr, $how:expr) => {{
                let (spot, how): (Option<Spot>, How) = ($spot, $how);
                match spot {
                    None => out.presses.push(blank(String::new(), how)),
                    Some(s) => match s.under(how, Want::Any, &known, eye).await {
                        Ok((u, live)) => {
                            focus = if u.field.is_some() { Focus::In(Box::new(as_focus(&u))) } else { Focus::NotKnown };
                            out.presses.push(Pressed { at: s.said(), guess: changed || !live, first: !acted, ..told(how, &u, &word, false, &place, &wrote) });
                        }
                        Err(Some(words)) => {
                            focus = Focus::NotKnown;
                            let title = known.view.as_ref().map(|v| v.title.clone()).unwrap_or_default();
                            let u = Under { names: vec![(String::new(), words)], title, ..Under::default() };
                            out.presses.push(Pressed { at: s.said(), guess: true, ..told(how, &u, &word, false, &place, &wrote) });
                        }
                        Err(None) => {
                            focus = Focus::NotKnown;
                            out.presses.push(blank(s.said(), how));
                        }
                    },
                }
            }};
        }
        // A key that presses what has the keyboard.
        macro_rules! key {
            ($how:expr, $known:expr, $inner:expr) => {{
                let how: How = $how;
                let u = match &focus {
                    _ if !$known => None,
                    Focus::In(u) => Some((**u).clone()),
                    Focus::AsItIs => match eye { Some(e) => e.focus().await, None => None }.or_else(|| known.focused()),
                    Focus::NotKnown => None,
                };
                match u {
                    Some(u) => out.presses.push(Pressed { guess: changed, first: !acted && !writes, ..told(how, &u, &word, $inner, &place, &wrote) }),
                    // On a page nobody can ask, a space is a space.
                    None if how == How::Space => {}
                    None => out.presses.push(Pressed { inner: $inner, ..blank(String::new(), how) }),
                }
            }};
        }
        match kind {
            Some(Does::Points) => {
                if c.params.get("button").and_then(Value::as_str) != Some("right") {
                    at!(spot(&c, "target", ""), How::Point);
                }
            }
            Some(Does::Drops) => {
                let end = if c.action == "mouse_up" { spot(&c, "target", "") } else { spot(&c, "to", "2") };
                at!(end, How::Drop);
            }
            Some(Does::Swipes) => {
                let n = |k: &str| c.params.get(k).and_then(Value::as_f64).unwrap_or(0.0);
                if (n("x1") - n("x2")).hypot(n("y1") - n("y2")) <= 10.0 {
                    at!(Some(Spot::Point(n("x1"), n("y1"))), How::Point);
                }
            }
            Some(Does::Writes) => {
                writes = true;
                if let Some(s) = spot(&c, "target", "").filter(|s| !matches!(s, Spot::Index(0) | Spot::Point(..))) {
                    focus = match s.under(How::Point, Want::Field, &known, eye).await {
                        Ok((u, _)) => Focus::In(Box::new(as_focus(&u))),
                        Err(words) => Focus::In(Box::new(Under { field: Some(words.unwrap_or_default()), ..Under::default() })),
                    };
                }
                if let (Focus::In(u), Some(text)) = (&focus, c.params.get("text")) {
                    wrote.push((u.field.clone().unwrap_or_default(), as_text(text)));
                }
                let t = typed(&c);
                if let Some(how) = t.enter {
                    key!(how, true, t.inner);
                }
            }
            Some(Does::Fills) => {
                writes = true;
                for (target, value) in fields_of(&c) {
                    let s = as_index(&target).map(Spot::Index).unwrap_or_else(|| Spot::Words(as_text(&target)));
                    let u = s.under(How::Point, Want::Field, &known, eye).await.map(|(u, _)| u).unwrap_or_else(|w| Under { field: Some(w.unwrap_or_default()), ..Under::default() });
                    wrote.push((u.field.clone().unwrap_or_default(), as_text(&value)));
                    focus = Focus::In(Box::new(as_focus(&u)));
                }
                match c.params.get("submit") {
                    Some(Value::Bool(true)) => key!(How::Enter, true, false),
                    Some(v) if !v.is_null() && v != false => {
                        acted = true;
                        at!(as_index(v).map(Spot::Index).or_else(|| v.as_str().map(|s| Spot::Words(s.into()))), How::Point);
                    }
                    _ => {}
                }
            }
            Some(Does::Keys) => {
                let t = typed(&c);
                writes = c.action == "type_paced" || t.enter.is_none() && !t.space && !t.moves;
                // It is given the keyboard first.
                if let (Some(f), Some(s), Some(e)) = (c.params.get("frame_id"), c.params.get("selector"), eye) {
                    focus = e.selector(f, s).await.map_or(Focus::NotKnown, |u| Focus::In(Box::new(as_focus(&u))));
                }
                if let Some(how) = t.enter {
                    key!(how, !t.moved, t.inner);
                }
                if t.space {
                    key!(How::Space, !t.moved, false);
                }
                if t.moves || t.enter.is_some() && !t.inner {
                    focus = Focus::NotKnown;
                }
            }
            Some(Does::Chooses) => {
                let text = c.params.get("text").map(as_text).unwrap_or_default();
                let into = match spot(&c, "target", "") { Some(s) => s.under(How::Point, Want::Field, &known, eye).await.ok(), None => None };
                // An entry of a menu is pressed; one of a list only chosen.
                if !into.is_some_and(|(u, _)| u.native) && pressed(&text, "").is_some() {
                    let u = Under { names: vec![("option".into(), text)], ..Under::default() };
                    out.presses.push(Pressed { guess: true, ..told(How::Point, &u, &word, false, &place, &wrote) });
                }
                focus = Focus::NotKnown;
            }
            Some(Does::Answers) => {
                if c.params.get("accept").is_none_or(super::on) {
                    if let Some(effect) = agreed(&known.asked) {
                        let sends = (effect == POSTS).then(|| sending("", &place, &known.asked, &[], &[]));
                        out.presses.push(Pressed { effects: vec![effect], sends, ..Pressed::default() });
                    }
                }
            }
            Some(Does::Runs) => {
                if press::presses_by_script(&code) {
                    let u = match eye { Some(e) if press::clicks_by_script(&code) => e.script(&c, &code).await, _ => None };
                    out.presses.extend(scripted(&code, u.as_ref(), &word, &place).map(|p| Pressed { guess: changed, first: !acted, ..p }));
                }
                focus = Focus::NotKnown;
            }
            Some(Does::Steps) | None => out.presses.push(blank(String::new(), How::Point)),
            _ => {}
        }
        // Whatever it is, the agent says itself that it does something.
        if out.presses.len() == had && !word.trim().is_empty() {
            if let Some(effect) = said(&word) {
                let sends = (effect == POSTS).then(|| sending(&word, &place, "", &[], &wrote));
                out.presses.push(Pressed { effects: vec![effect], sends, does: word.clone(), ..Pressed::default() });
            }
        }
        for p in &mut out.presses[had..] {
            p.step = step;
            if p.effects.contains(&POSTS) && p.sends.is_none() {
                p.sends = Some(sending(&word, &place, "", &[], &wrote));
            }
        }
        let new = &out.presses[had..];
        // A press into a field, and a new line in one, are writing too.
        out.alone &= if new.is_empty() { writes } else { new.iter().all(|p| p.effects == [POSTS] || p.effects.is_empty() && (p.field && p.how == Some(How::Point) || p.inner)) };
        changed |= !new.is_empty() || !writes;
        acted = true;
    }
    out.alone &= out.presses.iter().any(|p| !p.effects.is_empty());
    out
}

/// A field as it is once it has the keyboard: it stands first among what is
/// near.
fn as_focus(u: &Under) -> Under {
    let mut u = u.clone();
    if let Some(field) = u.field.clone() {
        u.near.insert(0, (if u.role.is_empty() { "textbox".into() } else { u.role.clone() }, field));
    }
    u
}

/// Whether the person lets this be done without another question.
pub type May = Arc<dyn Fn(&Value) -> bool + Send + Sync>;

/// Looks at every press of one call right before it happens: whether it still
/// is what was judged, and whether anybody was asked about what it does.
pub struct Guard {
    inst: Weak<BrowserInstance>,
    /// The first and the last look at the call before it ran: the person saw
    /// one of them, so only what both say was asked about.
    was: [Judged; 2],
    may: May,
    count: Mutex<HashMap<How, usize>>,
    /// The site where a press had no name and the call no word for it.
    unnamed: Mutex<Option<String>>,
}

/// Words by which a control is known, without what counts up in them.
fn known_by(name: &str) -> String {
    let kept: String = name.chars().map(|c| if c.is_alphabetic() { c } else { ' ' }).collect();
    kept.to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Whether what has the same name stands in another place than what was
/// judged: another row, or most of what is written around it is new.
fn elsewhere(was: &Pressed, now: &Pressed) -> bool {
    // A clock runs on.
    let clock = |t: &str| t.as_bytes().windows(3).any(|w| w[0].is_ascii_digit() && w[1] == b':' && w[2].is_ascii_digit());
    let kept: Vec<&String> = was.beside.iter().filter(|t| !clock(t)).collect();
    let lost = kept.iter().filter(|t| !now.beside.contains(t)).count();
    if was.among || now.among { lost > 0 } else { lost * 2 > kept.len() }
}

const LOOK: &str = "Look at the page as it is now and decide";

impl Guard {
    pub fn new(inst: &Arc<BrowserInstance>, was: [Judged; 2], may: May) -> Guard {
        Guard { inst: Arc::downgrade(inst), was, may, count: Mutex::default(), unnamed: Mutex::default() }
    }

    fn site(&self) -> Option<String> {
        let inst = self.inst.upgrade()?;
        site_of(&inst.registry().get(&inst.focused_target()?)?.url)
    }

    /// The site on which the agent should say what its presses do.
    pub fn unnamed(&self) -> Option<String> {
        self.unnamed.lock().unwrap().clone()
    }

    fn judge(&self, p: &Press, nth: usize, site: &str) -> Result<(), String> {
        let was = || self.was.iter().flat_map(|look| &look.presses);
        let now = match (&p.under, p.how) {
            (u, How::Script) => match scripted(&p.code, u.as_ref(), "", site) {
                Some(now) => now,
                None => return Ok(()),
            },
            (None, _) => return Err(format!("the page did not say in time what is there. {LOOK}")),
            (Some(u), how) => {
                let inner = how == How::Enter && u.long && !was().any(|w| w.how == Some(How::Enter) && !w.inner);
                told(how, u, "", inner, site, &[])
            }
        };
        for had in was().filter(|w| nth == 0 && w.first && !w.guess && w.how == Some(p.how) && !w.name.is_empty()) {
            let (a, b) = (known_by(&had.name), known_by(&now.name));
            // A part of it may lie there: its picture, its first line.
            let part = !now.name.is_empty() && (a.contains(&b) || b.contains(&a));
            if !part || !now.effects.is_empty() && had.name != now.name {
                let is = if now.name.is_empty() { "something without a name".to_string() } else { format!("\"{}\"", now.name) };
                return Err(format!("what is there now is {is}, not \"{}\" as when this was allowed. {LOOK}", had.name));
            }
            if !(had.effects.is_empty() && now.effects.is_empty()) && elsewhere(had, &now) {
                let of = |p: &Pressed| if p.row.is_empty() { format!("\"{}\"", p.name) } else { format!("\"{}\" ({})", p.name, p.row) };
                let is = if of(had) == of(&now) { format!("what is written beside {} has changed since this was allowed", of(&now)) } else { format!("what is there now is {}, not {} as when this was allowed", of(&now), of(had)) };
                return Err(format!("{is}. {LOOK}"));
            }
        }
        if now.unnamed && now.effects.is_empty() && was().all(|w| w.does.trim().is_empty()) {
            if p.how == How::Script {
                return Err("it presses something, and nothing in it says what that is called. Press it with click, or say what it does there in the call, e.g. \"does\": \"opens the menu\"".into());
            }
            *self.unnamed.lock().unwrap() = Some(site.to_string());
        }
        let same = |w: &&Pressed| match (w.guess, w.name.is_empty()) {
            // The question said what it does, and that the name is not known.
            (_, true) => w.how == Some(p.how),
            (true, _) => known_by(&now.name).contains(&known_by(&w.name)),
            _ => w.name == now.name,
        };
        // The same button may send to somebody else by now.
        let goes = |w: &Pressed| match (&w.sends, &now.sends) {
            (Some(had), Some(now)) => now.within(had, w.first),
            (had, now) => had.is_none() && now.is_none(),
        };
        let asked = |e: &str| self.was.iter().all(|look| look.presses.iter().filter(same).any(|w| w.effects.contains(&e) && (e != POSTS || goes(w))));
        let new: Vec<&str> = now.effects.iter().copied().filter(|e| !asked(e)).collect();
        if new.is_empty() {
            return Ok(());
        }
        // Nobody was asked about this one. Where they need not be, it goes on.
        let mut page = json!({"sites": [site], "acts": new, "names": {"": now.name}});
        if let Some(sent) = now.sends.as_ref().filter(|_| new.contains(&POSTS)) {
            (page["sends"], page["alone"]) = (json!([sent]), json!(true));
        }
        if (self.may)(&json!({"action": "click", "@page": page})) {
            return Ok(());
        }
        let what = if now.name.is_empty() { "this".to_string() } else { format!("\"{}\"", now.name) };
        let whom = now.sends.as_ref().filter(|s| new.contains(&POSTS) && !s.to.is_empty()).map(|s| format!(" (to {})", shown(&s.to))).unwrap_or_default();
        Err(format!("{what} {}{whom}, and the person was not asked about that. {LOOK}; if it is right, make it a call of its own: then they are asked", new.join(" and ")))
    }
}

impl Gate for Guard {
    fn looks(&self) -> bool {
        self.site().is_none_or(|s| !own_machine(&s))
    }

    fn press(&self, p: &Press) -> Result<(), String> {
        let nth = {
            let mut count = self.count.lock().unwrap();
            let n = count.entry(p.how).or_default();
            *n += 1;
            *n - 1
        };
        self.judge(p, nth, &self.site().unwrap_or_default())
    }
}

#[cfg(test)]
mod tests;
