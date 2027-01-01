//! What a call of the tool does: it finds its target, acts as a person would
//! or lets the control act by itself, waits until the screen is at rest, sees
//! whether it took effect and says what changed.
//!
//! Meccha works beside the person: a step is done by the control itself or
//! handed to its window alone, wherever that lies, and their pointer, their
//! keyboard, the order of their windows and their clipboard stay as they are.
//! What takes only the real mouse and keyboard gets them by turns: when the
//! person has been still for a moment, quickly, and all is put back
//! ([`Hands::by_turns`]). A window they are working in is left alone until
//! they leave it. Meccha's own windows, password fields and the system's
//! security questions are never worked in ([`guard`]).

use crate::picture::{differing, Picture};
use crate::view::{cap, squash, Line, Picked, View, Want};
use crate::{guard, keys, lines, Act, Button, Can, Desk, Focus, Node, Person, Pointer, Rect, Result, Sent, Step, Tree, Window, WindowDo, STOP};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, Instant};

mod eye;
mod hung;
mod meant;
mod play;
mod press;
mod same;
pub use eye::{Opener, WATCHING};
pub use play::{heard, listens, on_events, sounds, Event};
pub use press::{judged_by, Press};
use hung::HELD;
use meant::Meant;
use press::At;
use same::{For, ONE_MOMENT};

/// Characters of a whole window, of a new one, of what changed.
const WHOLE: usize = 16_000;
const FRESH: usize = 8_000;
const CHANGED: usize = 4_000;
/// Controls of one window that are held at a time: more than any has that
/// people work with.
const MOST: usize = 40_000;
/// So long at most until a window is told, so long at a time it is read on
/// between the calls, so long at most where an act needs what was not read
/// yet, and so long where something is searched for and not found so far.
const AT_WORST: Duration = Duration::from_millis(280);
const READ_ON: Duration = Duration::from_millis(25);
const READ_ALL: Duration = Duration::from_millis(600);
/// The same where without it the person's keyboard would be needed.
const READ_SHUT: Duration = Duration::from_millis(2_000);
const SEARCH: Duration = Duration::from_secs(6);
/// Longest side of a picture that is given out, as models take them.
const SIDE: u32 = 1_568;
const RESTLESS: &str = "the window keeps changing under it, so nothing was done. Wait until it rests (wait with \"still\":true), or stop what changes it, and look again";
/// How long a described control, a window, a program is waited for.
const APPEAR: Duration = Duration::from_millis(2_500);
const START: Duration = Duration::from_secs(12);
/// At rest: this long without a change.
const REST: Duration = Duration::from_millis(80);
/// How long something that seems to do nothing is given to show an effect.
const PATIENCE: Duration = Duration::from_millis(450);
/// What moves for longer than this is not waited for: a film, a game. Where
/// that is known already, only for as long as the act itself may take to show.
const LONGEST: Duration = Duration::from_millis(1_200);
const LIVELY: Duration = Duration::from_millis(100);
/// Further than this from where it was left, the person moved the pointer.
const NUDGE: i32 = 12;

/// What acts on the desktop as a whole is asked for under this name.
pub const DESKTOP: &str = "the desktop";
pub const CLIPBOARD: &str = "the clipboard";
/// The person's own mouse and keyboard, asked for by themselves.
pub const MOUSE: &str = "your own mouse and keyboard";

/// When the person's own mouse and keyboard may be used, for what takes
/// nothing else.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Shared {
    /// When they said yes to it.
    #[default]
    Ask,
    /// In a pause of theirs.
    Idle,
    Never,
}

pub const SECRET: &str = "the keyboard is in a password field, and only the person types there. Ask them to fill it in, then go on";
const STOPPED: &str = "stopped";
const THEIR_KEY: &str = "the person holds a key down themselves, and with their own keyboard it would mix with yours. Nothing more was pressed: try again in a moment, or go on with other work";
/// A screen of the agent's own that has no real mouse and keyboard.
const BARE: &str = "this takes only a real mouse and keyboard, and this screen of your own has none. Nothing was done: look for another way, or go back to the person's desktop for it ({\"action\":\"screen\",\"do\":\"shared\"})";
/// How long a list that has no end is turned through for a row.
const LOOK: Duration = Duration::from_secs(20);
/// What a program can do there, said with the first look.
const WAYLAND: &str = "This desktop (Wayland) lets Meccha do less, and none of it is proven yet: what works beside the person is naming controls, pressing them and filling them in by their [index]. By point, by key or by scrolling it takes their real mouse and keyboard (needs ydotool). It shows no covered windows, no pointer of its own, and nobody tells where a window lies.\n";

/// How long the person must have been still before the shared mouse is used,
/// how long Meccha waits for that, and when they have left a window.
const STILL: u64 = 700;
const TURN: Duration = Duration::from_secs(8);
const LEFT: u64 = 4_000;
/// How long Meccha's own pointer stays after the last act.
const SEEN: Duration = Duration::from_secs(15);
/// Said by a step to whoever runs it, never to the model: only the real mouse
/// and keyboard reach this; the window has to be read again first.
const SHARED: &str = "\u{1}shared";
const AGAIN: &str = "\u{1}again";
/// The control meant is another by now: find it again.
const MOVED: &str = "\u{1}moved";
/// A value that was put in, and nobody can say whether it was taken.
const UNREAD: &str = "it does not say what it holds now: look whether it took it";

/// One call.
pub struct Ask {
    pub session: String,
    pub input: Value,
    /// The model takes pictures.
    pub sees: bool,
    /// Meccha's own pointer is drawn.
    pub pointer: bool,
    pub shared: Shared,
    /// Set when nobody waits for the answer any more.
    pub stop: Arc<AtomicBool>,
    /// Set when the person has written something: what goes on ends where
    /// nothing is left half done.
    pub hold: Arc<AtomicBool>,
    /// The call is still being written: what follows of it.
    pub more: Option<Receiver<Next>>,
}

/// What follows of a list of steps that is done while it is written.
pub enum Next {
    Step(Value),
    /// It ends here, for this reason.
    Not(String),
    /// The call as it is now that it is whole.
    Whole(Value),
}

/// Who watches over a call.
pub trait Watch {
    /// Whether Meccha may do this step in this program; else why not.
    fn may(&mut self, program: &str, step: &Value) -> Result<()>;
    /// Whether this may be pressed: asked right before it is, with what the
    /// control is called then. Else why not.
    fn press(&mut self, _press: &Press) -> Result<()> {
        Ok(())
    }
    /// What was just done, and where.
    fn shown(&mut self, shown: &Shown);
    /// The pointer is at this place of the desktop now, and presses or not.
    fn at(&mut self, _window: u64, _x: i32, _y: i32, _pressed: bool) {}
}

/// What a person who follows along is shown.
#[derive(Clone, Debug, Default)]
pub struct Shown {
    /// In words: `Click "Save"`.
    pub what: String,
    /// Where it acted, in the picture's pixels, or the desktop's where there
    /// is no picture.
    pub pointer: Option<(i32, i32)>,
    /// It pressed a button there.
    pub click: bool,
    pub picture: Option<Picture>,
    /// The program and the window worked in.
    pub app: String,
    pub window: u64,
    /// What is waited for: "pause", until the person pauses, or "window",
    /// until they have left this window.
    pub wait: Option<&'static str>,
}

#[derive(Clone, Debug, Default)]
pub struct Reply {
    pub text: String,
    pub error: bool,
    pub shown: Shown,
    /// More pictures, to be seen before the one that is shown.
    pub beside: Vec<Picture>,
    /// It holds words from the screen: somebody else's.
    pub quotes: bool,
    /// Every picture its text gives a number, whole.
    pub kept: Vec<Kept>,
}

impl Reply {
    /// The picture the call was for, and not the desktop beside it.
    pub fn asked(&self) -> Option<&Kept> {
        self.kept.iter().rev().find(|k| !k.aside)
    }
}

/// A picture as it was given out, every pixel of it.
#[derive(Clone, Debug, PartialEq)]
pub struct Kept {
    pub number: u32,
    pub picture: Picture,
    /// How large it was as the model saw it: places are said in these pixels.
    pub seen: (u32, u32),
    /// The program and the window, or nothing for a part of the desktop.
    pub of: String,
    /// What was read there then, and where it is in the seen picture.
    pub words: Vec<(String, Rect)>,
    /// Nobody asked for it: the desktop beside the picture that was.
    pub aside: bool,
}

/// The pixel of a picture that a step names: {"to":[10,20]},
/// {"to":{"x":10,"y":20}}, {"coordinate":[10,20]}, {"x":10,"y":20}.
fn pixel(step: &Value, slot: (&[&str], &str, &str)) -> Option<(f64, f64)> {
    let pair = get(step, slot.0).or_else(|| if slot.1 == "x" { get(step, &["coordinate", "point", "position"]) } else { None });
    match pair {
        Some(Value::Array(a)) if a.len() >= 2 => number(&a[0]).zip(number(&a[1])),
        Some(o @ Value::Object(_)) => num(o, "x").zip(num(o, "y")),
        _ => num(step, slot.1).zip(num(step, slot.2)),
    }
}

/// A small part is shown larger, so that it can be read.
fn legible(p: Picture) -> Picture {
    let long = p.w.max(p.h).max(1);
    if long < 500 { p.larger((1_000 / long).clamp(1, 4)) } else { p }
}

/// A picture that was given out: how its pixels lie on the desktop.
#[derive(Clone, Debug)]
struct Frame {
    area: Rect,
    w: u32,
    h: u32,
    /// The window it shows and where that was.
    window: Option<(u64, Rect)>,
}

impl Frame {
    fn point(&self, x: f64, y: f64, now: Option<Rect>) -> (i32, i32) {
        let (kx, ky) = (self.area.w as f64 / self.w.max(1) as f64, self.area.h as f64 / self.h.max(1) as f64);
        let (mut px, mut py) = (self.area.x + ((x + 0.5) * kx).floor() as i32, self.area.y + ((y + 0.5) * ky).floor() as i32);
        // The window has moved since.
        if let (Some((_, was)), Some(now)) = (self.window, now) {
            if (was.w, was.h) == (now.w, now.h) {
                (px, py) = (px + now.x - was.x, py + now.y - was.y);
            }
        }
        (px, py)
    }

    fn holds(&self, x: f64, y: f64) -> bool {
        x >= 0.0 && y >= 0.0 && x <= self.w as f64 && y <= self.h as f64
    }

    fn back(&self, x: i32, y: i32) -> (i32, i32) {
        let (kx, ky) = (self.w as f64 / self.area.w.max(1) as f64, self.h as f64 / self.area.h.max(1) as f64);
        (((x - self.area.x) as f64 * kx) as i32, ((y - self.area.y) as f64 * ky) as i32)
    }
}

/// What each session's model had read when it wrote its latest reply.
static READ: std::sync::Mutex<BTreeMap<String, String>> = std::sync::Mutex::new(BTreeMap::new());

/// The model of this session reads all that was given to it so far, and what
/// it writes next is said of that. `at` is another word for another reading;
/// asked the same again, it has read nothing new. Where this is never told,
/// every call is taken for a reply of its own.
pub fn has_read(session: &str, at: &str) {
    READ.lock().unwrap_or_else(|p| p.into_inner()).insert(session.into(), at.into());
}

/// The pictures of all agents of a chat are counted as one row: a number that
/// a helper names in its report means the same picture for whoever reads it.
/// Which chat a session belongs to, and the last number of each chat.
static ROWS: std::sync::Mutex<(BTreeMap<String, String>, BTreeMap<String, u32>)> = std::sync::Mutex::new((BTreeMap::new(), BTreeMap::new()));

/// This session belongs to this chat, whose pictures have numbers up to
/// `last` from before: a chat is taken up again, and they are still there.
pub fn counted(session: &str, chat: &str, last: u32) {
    let mut rows = ROWS.lock().unwrap_or_else(|p| p.into_inner());
    rows.0.insert(session.into(), chat.into());
    let row = rows.1.entry(chat.into()).or_default();
    *row = last.max(*row);
}

/// The number of a new picture of this session, whose last one had `had`.
fn next_number(session: &str, had: u32) -> u32 {
    let mut rows = ROWS.lock().unwrap_or_else(|p| p.into_inner());
    let Some(chat) = rows.0.get(session).cloned() else { return had + 1 };
    let row = rows.1.entry(chat).or_default();
    *row = had.max(*row) + 1;
    *row
}

/// What a session knows of the desktop.
#[derive(Default)]
struct Session {
    /// The window it works in.
    window: Option<u64>,
    /// `w1` is the first of these.
    order: Vec<u64>,
    /// Index by control, and the control and its window by index.
    numbers: HashMap<String, u32>,
    seen: HashMap<u32, (u64, Line)>,
    /// What of it has been read again since the model wrote what is done now,
    /// as it was then: an index means what the model saw.
    meant: HashMap<u32, (u64, Line)>,
    view: Option<View>,
    /// How the pictures given out lie on the desktop, by number.
    frames: VecDeque<(u32, Frame)>,
    /// The one places are said in: the last that the model had seen when it
    /// wrote what is done now, and at which reading that was.
    base: Option<(u32, Frame)>,
    read: Option<String>,
    /// The pictures given out last, by number, so that only what is new since
    /// one of them need be told.
    shots: VecDeque<Shot>,
    count: u32,
    /// Those of this answer, whole.
    kept: Vec<Kept>,
    /// The windows there were when the model was last told how things stand.
    met: HashSet<u64>,
    /// What it was told of all that happens on the desktop.
    told: eye::Told,
    /// Its model takes pictures.
    sees: bool,
    /// It was told how an order is written.
    taught: bool,
    /// When it was given a picture in which something moved.
    moved: Option<Instant>,
    /// The programs of which it was told that they name no controls.
    unnamed: HashSet<String>,
}

struct Shot {
    number: u32,
    picture: Picture,
    /// Every pixel of it, where it was made smaller.
    whole: Option<Picture>,
    frame: Frame,
    at: Instant,
    /// Which of several alike stood where when it was taken.
    names: meant::Names,
}

/// Where something is done.
struct Place {
    window: Window,
    line: Option<Line>,
    point: Option<(i32, i32)>,
}

/// What was the person's before the shared mouse was used.
struct Turn {
    pointer: Pointer,
    front: u64,
    /// The window worked in, and the one that lay right over it.
    window: u64,
    under: Option<u64>,
    since: Instant,
}

/// One call as it runs.
struct Run<'a> {
    ask: &'a Ask,
    watch: &'a mut dyn Watch,
    /// The window a step acts in, its program and the control its keys go to.
    window: u64,
    program: String,
    field: Option<String>,
    /// With the person's own mouse and keyboard, not beside them.
    shared: bool,
    turn: Option<Turn>,
    /// Handed to a window that may not heed it: what kind of input, and how
    /// the window looked before.
    unsure: Option<&'static str>,
    was: Option<(Picture, String, Vec<Rect>)>,
    /// This window takes such input as a rule: when nothing comes of it, that
    /// is said, and the shared mouse is not used unasked.
    rule: bool,
    /// A button is held down.
    dragging: bool,
    /// What follows of a drag once it is there, in ms: so near its end it is
    /// not held any more. And it is there.
    tail: Option<u64>,
    nearly: bool,
    /// A step within another one: a drag in it cannot stand still.
    within: bool,
    /// The window the person works in, as far as they chose it.
    theirs: u64,
    /// The windows there were before something is opened.
    known: Option<HashSet<u64>>,
    /// Where the pointer was left; elsewhere, the person moved it.
    at: Option<(i32, i32)>,
    /// Esc is held by Meccha itself.
    own_esc: bool,
    notes: Vec<String>,
    /// No control matched what a step named.
    missed: bool,
    /// Nothing was done before this step.
    first: bool,
    /// How often this step has clicked, whichever way it goes on.
    clicked: u32,
    /// Something is there that the model has not seen: this ends the call.
    surprised: bool,
    /// The answer itself says how to go on: the window is not read for it.
    knows: bool,
    /// It was read right before nothing was done.
    just_read: bool,
    /// Where the last step acted.
    pointer: Option<(i32, i32)>,
    /// The program an `open` of this very call brought up.
    opened: Vec<u32>,
    /// What has come of a call that is still being written.
    come: VecDeque<Next>,
    /// How the window looked before the last act: what a wait for a change
    /// compares with.
    looked: Option<(u64, Vec<u8>)>,
    /// The window as it was last seen at rest.
    glimpse: Option<(u64, Vec<u8>)>,
    /// Pictures that go along with the answer.
    beside: Vec<Picture>,
}

impl Run<'_> {
    /// Whether the next step waits for something itself.
    fn waits_next(&mut self) -> bool {
        if let Some(more) = &self.ask.more {
            self.come.extend(more.try_iter());
        }
        matches!(self.come.front(), Some(Next::Step(s)) if steps_of(&json!({"steps": [s]})).first().is_some_and(|s| action(s) == "wait"))
    }
}

pub struct Hands {
    desk: Box<dyn Desk>,
    sessions: HashMap<String, Session>,
    /// Which programs heed which kind of input when it is handed to them.
    heeds: HashMap<(String, &'static str), bool>,
    /// When the shared mouse and keyboard were last used, by Meccha and by
    /// the person.
    ours: Option<Instant>,
    theirs: Option<Instant>,
    /// Still to be put back: a menu is open that this would close.
    owed: Option<Turn>,
    /// A drag that stands still until the agent says what becomes of it, and
    /// what came of one, for the next answer of its session.
    hung: Option<hung::Hung>,
    later: Vec<(String, String)>,
    /// The step that is being done has done something already.
    acted: bool,
    /// Where Meccha's own pointer is, and since when.
    own: (i32, i32),
    drawn: Option<Instant>,
    moved: bool,
    /// The person pressed [`STOP`] while nothing was being done.
    halted: bool,
    last: Option<Instant>,
    /// When the call that is answered began.
    began: Instant,
    /// What watches the whole desktop, also between the calls.
    sight: eye::Sight,
    /// The field last worked in beside the person, and its window: letters
    /// without a named field go there.
    wrote: Option<(u64, String)>,
    /// The windows in which something always moves.
    lively: HashSet<u64>,
    /// The window went on while it was last read.
    went: bool,
    /// The window that was read last, while more of it can be read.
    unread: Option<u64>,
    /// Windows that name another control at a place than lies there.
    odd: HashSet<u64>,
    /// Which windows go on by themselves, and how.
    paces: HashMap<u64, same::Pace>,
    /// When Meccha last did something: what comes then may come of it.
    did: Option<Instant>,
    /// An act whose outcome was not waited for: its window, its place, when.
    quick: Option<(u64, Option<(i32, i32)>, Instant)>,
    /// Where something was last seen to move, and when.
    alive: Option<(Option<u64>, Instant)>,
    /// How long the last presses took from the last look on: those handed to
    /// the control itself, and those with the mouse.
    needed: [VecDeque<Duration>; 2],
    /// The order that runs, or the last one until it is told what came of it.
    playing: Option<play::Playing>,
}

fn text_of(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        v => v.to_string(),
    }
}

fn get<'v>(step: &'v Value, names: &[&str]) -> Option<&'v Value> {
    names.iter().find_map(|n| step.get(*n)).filter(|v| !v.is_null())
}

fn number(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_str()?.trim().parse().ok())
}

fn num(step: &Value, name: &str) -> Option<f64> {
    get(step, &[name]).and_then(number)
}

fn word(step: &Value, name: &str) -> Option<String> {
    get(step, &[name]).map(text_of).filter(|s| !s.trim().is_empty())
}

fn yes(step: &Value, name: &str) -> bool {
    get(step, &[name]).is_some_and(|v| v.as_bool().unwrap_or_else(|| matches!(v.as_str(), Some("true" | "yes" | "1"))))
}

/// `true`, `"on"`, `"checked"`.
fn on_off(v: &Value) -> Option<bool> {
    match v {
        Value::Bool(b) => Some(*b),
        Value::Number(n) => n.as_f64().map(|n| n != 0.0),
        Value::String(s) => match s.trim().to_lowercase().as_str() {
            "true" | "yes" | "on" | "checked" | "check" | "1" => Some(true),
            "false" | "no" | "off" | "unchecked" | "not checked" | "uncheck" | "0" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

/// `12`, `"[12]"`, `"12"`.
fn as_index(v: &Value) -> Option<u32> {
    match v {
        Value::Number(n) => n.as_f64().filter(|n| *n >= 1.0 && n.fract() == 0.0).map(|n| n as u32),
        Value::String(s) => s.trim().trim_start_matches('[').trim_end_matches(']').parse().ok().filter(|n| *n > 0),
        _ => None,
    }
}

fn args_of(step: &Value) -> Vec<String> {
    match get(step, &["args"]) {
        Some(Value::Array(a)) => a.iter().map(text_of).collect(),
        Some(v) => text_of(v).split_whitespace().map(str::to_string).collect(),
        None => Vec::new(),
    }
}

/// Said to [`Watch::may`] with a step: this very call opened the program.
pub const OPENED: &str = "opened";

/// Ask whether a step may act in `program`. What a call says of
/// [`OPENED`] itself never counts.
fn may(run: &mut Run, program: &str, step: &Value, opened: bool) -> Result<()> {
    let mut step = step.clone();
    if let Some(o) = step.as_object_mut() {
        o.insert(OPENED.into(), json!(opened));
    }
    run.watch.may(program, &step)
}

/// The names of what can be done, for a word that is none of them.
pub const ACTIONS: &[&str] = &[
    "state", "find", "screenshot", "click", "double", "right", "hover", "drag", "scroll", "type", "set", "key", "hold", "wait", "open", "window", "clipboard", "batch", "play", "watch",
];

/// What a call is, whichever of its many names it goes by, and what a name
/// says beyond that (`left_click`, `double_click`).
pub fn action(input: &Value) -> String {
    let said = input.get("action").and_then(Value::as_str).unwrap_or("").trim().to_lowercase().replace([' ', '-'], "_");
    let name = match said.as_str() {
        "" if input.get("steps").or(input.get("lines")).is_some() => "batch",
        "" => "state",
        "double_click" | "doubleclick" | "triple_click" => "double",
        "right_click" | "rightclick" | "context_menu" => "right",
        "left_click" | "press_button" | "tap" | "middle_click" => "click",
        "move" | "mouse_move" | "move_mouse" => "hover",
        "mouse_drag" | "left_click_drag" | "drag_and_drop" => "drag",
        "mouse_wheel" | "wheel" => "scroll",
        "type_text" | "input" | "write" => "type",
        "set_value" | "fill" | "select" | "choose" | "check" => "set",
        "press" | "keys" | "press_key" | "send_keys" | "hotkey" | "key_press" | "shortcut" => "key",
        "hold_key" | "key_hold" => "hold",
        "launch" | "start" | "open_application" | "open_app" | "run" => "open",
        "windows" | "list_windows" | "controls" | "read" => "state",
        "focus" | "activate" | "close" | "minimise" | "minimize" | "maximise" | "maximize" | "restore" | "resize" | "focus_window" | "close_window" => "window",
        "zoom" | "shot" | "capture" | "look" => "screenshot",
        "search" => "find",
        "sleep" | "wait_for" => "wait",
        "copy" | "read_clipboard" | "write_clipboard" => "clipboard",
        "cursor_position" => "cursor",
        "film" | "record" => "watch",
        "order" => "play",
        "steps" | "sequence" => "batch",
        other => other,
    };
    name.to_string()
}

/// The steps of a batch. Each may be a line ([`lines`]), and all of them one
/// text. A line that is no step stays as it is and says so when its turn comes.
fn steps_of(input: &Value) -> Vec<Value> {
    let line = |l: &str| match lines::step(l) {
        Ok(step) => step,
        Err(_) => Some(json!({"action": "line", "line": l})),
    };
    let picture = input.get("picture").filter(|p| !p.is_null());
    let mut all: Vec<Value> = as_written(input).iter().filter_map(|s| s.as_str().map_or_else(|| Some(s.clone()), line)).collect();
    // What the whole list says it speaks of holds for each of its steps.
    for step in all.iter_mut().filter_map(Value::as_object_mut) {
        if let Some(p) = picture.filter(|_| !step.contains_key("picture")) {
            step.insert("picture".into(), p.clone());
        }
    }
    all
}

/// The steps of a batch as they stand there, lines as lines.
pub fn as_written(input: &Value) -> Vec<Value> {
    match get(input, &["steps", "actions", "lines"]) {
        Some(Value::Array(a)) => a.clone(),
        Some(Value::String(s)) => serde_json::from_str::<Vec<Value>>(s).unwrap_or_else(|_| s.lines().map(Value::from).collect()),
        _ => Vec::new(),
    }
}

/// Whether a call only looks.
pub fn only_looks(input: &Value) -> bool {
    match action(input).as_str() {
        "state" | "find" | "screenshot" | "wait" | "cursor" | "watch" => true,
        // Looking at an order that runs, or ending it.
        "play" => get(input, &["code", "state", "start"]).is_none(),
        "clipboard" => get(input, &["text", "value"]).is_none(),
        "batch" => {
            let steps = steps_of(input);
            !steps.is_empty() && steps.iter().all(|s| action(s) != "batch" && only_looks(s))
        }
        _ => false,
    }
}

/// It is about every screen and every window.
fn all_of_it(step: &Value) -> bool {
    word(step, "screen").is_some_and(|s| s.trim().eq_ignore_ascii_case("all"))
}

fn target_of(step: &Value) -> Option<&Value> {
    get(step, &["target", "index", "element", "on"])
}

/// A step in words, for people: `Click "Save"`.
pub fn said(input: &Value) -> String {
    let act = action(input);
    let at = target_of(input).map(|v| as_index(v).map_or_else(|| format!("\"{}\"", cap(&squash(&text_of(v)), 60)), |i| format!("[{i}]"))).or_else(|| Some(format!("at {}, {}", num(input, "x")?, num(input, "y")?))).unwrap_or_default();
    let text = |n: &str| word(input, n).map(|t| format!("\"{}\"", cap(&squash(&t), 60))).unwrap_or_default();
    let put = |s: String| squash(&s);
    let often = num(input, "times").filter(|n| *n > 1.0).map(|n| format!(" {n} times")).unwrap_or_default();
    match act.as_str() {
        "click" => put(format!("Click {at}{often}")),
        "double" => put(format!("Double-click {at}")),
        "right" => put(format!("Right-click {at}")),
        "hover" => put(format!("Point {at}")),
        "drag" => put(format!("Drag {at} {}", get(input, &["to"]).map(|t| format!("to {}", cap(&text_of(t), 60))).unwrap_or_default())),
        "scroll" => put(format!("Scroll {} {at}", word(input, "direction").unwrap_or_else(|| "down".into()))),
        "type" => put(format!("Type {} {}", text("text"), if at.is_empty() { String::new() } else { format!("into {at}") })),
        "set" => match input.get("fields").and_then(Value::as_object) {
            Some(f) => format!("Fill in {}", f.keys().map(|k| cap(k, 30)).collect::<Vec<_>>().join(", ")),
            None => put(format!("Set {at} to {}", get(input, &["value", "text"]).map(|v| cap(&squash(&text_of(v)), 60)).unwrap_or_default())),
        },
        "key" => format!("Press {}", keys_of(input).map(|k| k.iter().map(|k| keys::said(k)).collect::<Vec<_>>().join(" ")).unwrap_or_default()) + &often,
        "hold" => put(format!("Hold {}", word(input, "keys").or_else(|| word(input, "key")).unwrap_or_else(|| "the mouse button".into()))),
        "open" => put(format!("Open {}", word(input, "name").or_else(|| word(input, "path")).or_else(|| word(input, "text")).unwrap_or_default())),
        "window" => put(format!("{} {}", { let d = doing(input); d[..1].to_uppercase() + &d[1..] }, word(input, "window").or_else(|| word(input, "name")).unwrap_or_else(|| "the window".into()))),
        "clipboard" if get(input, &["text", "value"]).is_some() => "Put text on the clipboard".into(),
        "clipboard" => "Read the clipboard".into(),
        "batch" => {
            let steps = steps_of(input);
            let mut said: Vec<String> = steps.iter().take(4).map(said).collect();
            if steps.len() > 4 {
                said.push(format!("{} more", steps.len() - 4));
            }
            said.join(", ")
        }
        "find" => put(format!("Find {}", text("query"))),
        "wait" => put(format!("Wait {}", ["text", "gone", "window"].iter().find_map(|k| word(input, k)).map(|t| format!("for \"{}\"", cap(&t, 60))).unwrap_or_default())),
        "screenshot" => "Look at the screen".into(),
        "state" => put(format!("Read {}", word(input, "window").unwrap_or_else(|| "the windows".into()))),
        "cursor" => "Find the pointer".into(),
        "watch" => put(format!("Watch {}", word(input, "window").unwrap_or_else(|| "the window".into()))),
        "play" if yes(input, "stop") => "End the order".into(),
        "play" => word(input, "order").map_or_else(|| "Look how the order goes".into(), |o| format!("Play: {}", cap(&squash(&o), 100))),
        other => other.into(),
    }
}

/// Whether a step presses a mouse button at its place.
fn clicks(step: &Value) -> bool {
    matches!(action(step).as_str(), "click" | "double" | "right")
}

/// What `window` does.
fn doing(step: &Value) -> String {
    let raw = step.get("action").and_then(Value::as_str).unwrap_or("").to_lowercase();
    let named = word(step, "do").or_else(|| word(step, "state")).unwrap_or_default().to_lowercase();
    let said = if named.is_empty() { raw.replace("_window", "") } else { named };
    match said.as_str() {
        "minimize" | "minimise" | "hide" => "minimise",
        "maximize" | "maximise" | "fullscreen" => "maximise",
        "restore" | "normal" => "restore",
        "close" | "quit" => "close",
        "resize" | "size" => "resize",
        "move" => "move",
        "front" | "raise" | "show" => "front",
        "focus" | "activate" => "focus",
        _ if num(step, "x").is_some() => "move",
        _ if num(step, "w").or_else(|| num(step, "width")).is_some() => "resize",
        _ => "focus",
    }
    .into()
}

fn keys_of(step: &Value) -> Result<Vec<Vec<String>>> {
    match get(step, &["keys", "key", "text"]) {
        Some(Value::Array(a)) => {
            // ["ctrl","s"] is one combination, ["down","enter"] two.
            let names: Vec<String> = a.iter().map(text_of).collect();
            let held = names.iter().take(names.len().saturating_sub(1)).all(|n| keys::key(n).is_ok_and(|k| keys::is_modifier(&k)));
            keys::sequence(&if held && names.len() > 1 { names.join("+") } else { names.join(" ") })
        }
        Some(v) => keys::sequence(&text_of(v)),
        None => Err("key needs keys, for example \"ctrl+s\" or \"down down enter\"".into()),
    }
}

/// What a list or a menu lets one choose.
fn entry(l: &Line) -> bool {
    matches!(l.role.as_str(), "list item" | "menu item" | "radio button" | "row")
}

/// The entry that is called so, else the first that begins so or has it.
fn called(options: &[&Line], text: &str) -> Option<Line> {
    let want = squash(text).to_lowercase();
    let fits = |f: &dyn Fn(&str) -> bool| options.iter().find(|l| f(&l.name.to_lowercase())).map(|l| (*l).clone());
    fits(&|n| n == want).or_else(|| fits(&|n| n.starts_with(&want))).or_else(|| fits(&|n| n.contains(&want)))
}

/// A path, or an address: opened by whatever program does that here.
fn is_document(name: &str) -> bool {
    name.contains("://") || name.contains(['/', '\\']) || name.starts_with('~') || name.starts_with("mailto:") || std::path::Path::new(name).extension().is_some_and(|e| !e.eq_ignore_ascii_case("exe") && !e.eq_ignore_ascii_case("app") && e.len() <= 5)
}

impl Hands {
    pub fn new(desk: Box<dyn Desk>) -> Hands {
        Hands { desk, sessions: HashMap::new(), heeds: HashMap::new(), ours: None, theirs: None, owed: None, hung: None, later: Vec::new(), acted: false, own: (0, 0), drawn: None, moved: false, halted: false, last: None, began: Instant::now(), sight: eye::Sight::default(), wrote: None, lively: HashSet::new(), went: false, unread: None, odd: HashSet::new(), paces: HashMap::new(), did: None, alive: None, quick: None, needed: Default::default(), playing: None }
    }

    pub fn desk(&mut self) -> &mut dyn Desk {
        self.desk.as_mut()
    }

    /// Forget a session that has ended.
    pub fn forget(&mut self, session: &str) {
        self.let_go(session, "the session ended");
        self.put_down(session, "the session ended");
        self.sessions.remove(session);
        if self.sessions.is_empty() {
            self.sight.rest("the session ended");
        }
    }

    fn session(&mut self, name: &str) -> &mut Session {
        self.sessions.entry(name.to_string()).or_default()
    }

    // ── What is there ──────────────────────────────────────────────────

    /// Every window, each with its number for this session.
    fn windows(&mut self, session: &str) -> Result<Vec<Window>> {
        let (at, all) = (Instant::now(), self.desk.windows()?);
        let own = self.desk.own();
        eye::lock(&self.sight.seen).list(&all, false, at, &own);
        let s = self.session(session);
        for w in all.iter().filter(|w| !w.popup) {
            if !s.order.contains(&w.id) {
                s.order.push(w.id);
            }
        }
        Ok(all)
    }

    fn mine(&mut self, w: &Window) -> bool {
        eye::mine(w, &self.desk.own())
    }

    /// The window being worked in: the one last worked in or the dialog it
    /// opened, else the front one, never Meccha's own.
    fn current(&mut self, session: &str) -> Result<Window> {
        let all = self.windows(session)?;
        self.current_of(session, &all)
    }

    fn current_of(&mut self, session: &str, all: &[Window]) -> Result<Window> {
        let was = self.session(session).window;
        let usable: Vec<Window> = all.iter().filter(|w| !w.popup).filter(|w| !self.mine(w)).cloned().collect();
        let front = usable.iter().find(|w| w.front);
        let mut chosen = None;
        if let Some(w) = was.and_then(|id| usable.iter().find(|w| w.id == id)).filter(|w| !w.minimised) {
            chosen = match front {
                Some(f) if f.pid == w.pid => Some(f),
                _ if w.blocked => usable.iter().find(|o| o.pid == w.pid && !o.blocked && !o.minimised).or(Some(w)),
                _ => Some(w),
            };
        }
        let chosen = chosen.or(front.filter(|w| !w.shell)).or_else(|| usable.iter().find(|w| !w.shell && !w.minimised)).or(front);
        match chosen {
            Some(w) => {
                self.session(session).window = Some(w.id);
                Ok(w.clone())
            }
            None => Err("there is no window to work in: open{\"name\":\"…\"} starts a program".into()),
        }
    }

    fn label(&mut self, session: &str, w: &Window) -> String {
        let n = self.session(session).order.iter().position(|id| *id == w.id).map_or(0, |i| i + 1);
        let mut out = format!("w{n} {}", if w.program.is_empty() { &w.file } else { &w.program });
        if !w.title.is_empty() && w.title != w.program {
            out.push_str(&format!(" \"{}\"", cap(&squash(&w.title), 100)));
        }
        out
    }

    /// The window a value names: `3`, `"w3"`, a title or a program.
    fn named(&mut self, session: &str, v: &Value) -> Result<Window> {
        let all = self.windows(session)?;
        let said = squash(&text_of(v));
        let digits = said.strip_prefix(['w', 'W']).unwrap_or(&said);
        let title = all.iter().any(|w| !w.popup && w.title.trim() == said);
        if let Some(n) = digits.parse::<usize>().ok().filter(|n| !title || *n >= 1 && *n <= self.session(session).order.len()) {
            let id = self.session(session).order.get(n.wrapping_sub(1)).copied();
            return match id.and_then(|id| all.iter().find(|w| w.id == id)) {
                Some(w) => Ok(w.clone()),
                None if id.is_some() => Err(format!("window w{n} is closed. {}", self.which_windows(session, &all))),
                None => Err(format!("there is no window w{n}. {}", self.which_windows(session, &all))),
            };
        }
        let low = said.to_lowercase();
        let open: Vec<&Window> = all.iter().filter(|w| !w.popup).collect();
        let tests: [&dyn Fn(&Window) -> bool; 5] = [
            &|w| w.title.to_lowercase() == low,
            &|w| w.program.to_lowercase() == low || w.file.to_lowercase() == low,
            &|w| guard::same_program(&said, &w.program) || guard::same_program(&said, &w.file),
            &|w| !low.is_empty() && w.title.to_lowercase().contains(&low),
            // "Notepad notes.txt": program and title together.
            &|w| low.split(' ').all(|x| w.title.to_lowercase().contains(x) || w.program.to_lowercase().contains(x)),
        ];
        for fits in tests {
            let hits: Vec<&&Window> = open.iter().filter(|w| fits(w)).collect();
            if let Some(first) = hits.first() {
                // Of several of one program the topmost; of several programs none.
                if hits.iter().all(|w| w.pid == first.pid || w.program == first.program) {
                    return Ok((**first).clone());
                }
                let hits: Vec<Window> = hits.into_iter().map(|w| (*w).clone()).collect();
                return Err(format!("several windows match \"{said}\". {}", self.which_windows(session, &hits)));
            }
        }
        Err(format!("no window matches \"{said}\". {}", self.which_windows(session, &all)))
    }

    fn which_windows(&mut self, session: &str, all: &[Window]) -> String {
        let list: Vec<String> = all.iter().filter(|w| !w.popup && !w.shell).cloned().map(|w| self.label(session, &w)).collect();
        if list.is_empty() { "No window is open.".into() } else { format!("Open are: {}", list.join(", ")) }
    }

    /// Its controls and those of its menus, unless it is the person's own.
    fn read(&mut self, w: &Window) -> Result<Tree> {
        if let Some(why) = guard::persons(w) {
            return Err(why);
        }
        if self.mine(w) {
            return Err(format!("{} is Meccha itself or the terminal it runs in: it is not worked in from here", w.program));
        }
        let popups: Vec<u64> = self.desk.windows()?.iter().filter(|p| p.popup && p.pid == w.pid && p.id != w.id).map(|p| p.id).collect();
        let began = Instant::now();
        let mut main = self.desk.tree(w.id, MOST)?;
        // What was not in view is read on between the calls.
        self.unread = Some(w.id);
        // One that could not even say all of it is not asked for more.
        self.went = !main.cut && main.old == 0 && began.elapsed() > ONE_MOMENT && self.of_one_moment(&mut main.nodes, began + AT_WORST)?;
        let mut had: HashSet<String> = main.nodes.iter().map(|n| n.id.clone()).collect();
        let mut tree = Tree { nodes: Vec::new(), cut: main.cut, old: main.old, went: self.went || main.went, mute: main.mute, rest: main.rest };
        for p in popups {
            if let Ok(t) = self.desk.tree(p, MOST) {
                tree.nodes.extend(t.nodes.into_iter().filter(|n| had.insert(n.id.clone())));
            }
        }
        tree.nodes.extend(main.nodes);
        Ok(tree)
    }

    /// Read on in a window until all of it is known, for so long at most.
    /// Whether it is.
    fn finish(&mut self, run: &Run, w: &Window, most: Duration) -> bool {
        let end = Instant::now() + most;
        while !run.ask.stop.load(Ordering::Relaxed) && !run.ask.hold.load(Ordering::Relaxed) && Instant::now() < end {
            match self.desk.more(w.id, Duration::from_millis(60)) {
                Ok(0) => return true,
                Ok(_) => {}
                Err(_) => break,
            }
        }
        false
    }

    /// The same as `look`, and with what is out of view: entries of a shut
    /// list or menu are, and which list one belongs to is known only then.
    fn look_far(&mut self, run: &Run, w: &Window, most: Duration) -> Result<View> {
        let session = run.ask.session.clone();
        let view = self.look(&session, w)?;
        if view.rest == 0 {
            return Ok(view);
        }
        self.finish(run, w, most);
        self.look(&session, w)
    }

    /// Read a window: its controls, those of its open menus first.
    fn look(&mut self, session: &str, w: &Window) -> Result<View> {
        let tree = self.read(w)?;
        let s = self.session(session);
        let mut next = s.numbers.len() as u32;
        let numbers = &mut s.numbers;
        let view = View::of(w.id, &tree, &mut |n| {
            *numbers.entry(n.id.clone()).or_insert_with(|| {
                next += 1;
                next
            })
        });
        for l in view.lines.iter().chain(&view.away) {
            if let Some(i) = l.index {
                if let Some(was) = s.seen.insert(i, (w.id, l.clone())) {
                    s.meant.entry(i).or_insert(was);
                }
            }
        }
        s.window = Some(w.id);
        s.view = Some(view.clone());
        self.went_on(w, &view);
        Ok(view)
    }

    // ── The person ─────────────────────────────────────────────────────

    /// Stop when the call is over or the person says so. While their mouse and
    /// keyboard are used they need only touch them.
    fn check(&mut self, run: &mut Run) -> Result<()> {
        if run.ask.stop.load(Ordering::Relaxed) {
            return Err(STOPPED.into());
        }
        if run.ask.hold.load(Ordering::Relaxed) && !run.nearly {
            return Err(HELD.into());
        }
        let (person, _) = self.person()?;
        if person.stop {
            return Err(taken(&format!("pressed {STOP}")));
        }
        // On a screen of the agent's own nobody else moves the mouse.
        if !run.shared || self.desk.sole().is_some() {
            return self.give_back(run, &person);
        }
        let p = self.desk.pointer()?;
        if p.esc && !run.own_esc {
            return Err(taken("pressed Esc"));
        }
        if let Some((x, y)) = run.at.filter(|_| !p.hidden) {
            if (p.x - x).abs().max((p.y - y).abs()) > NUDGE {
                // What Meccha sent may not have arrived yet.
                std::thread::sleep(Duration::from_millis(20));
                let p = self.desk.pointer()?;
                if !p.hidden && (p.x - x).abs().max((p.y - y).abs()) > NUDGE {
                    return Err(taken("moved the mouse"));
                }
            }
        }
        Ok(())
    }

    /// For how long the person has not touched mouse and keyboard; none where
    /// the system does not tell.
    pub(crate) fn untouched(&mut self) -> Option<Duration> {
        self.person().ok()?.1.map(Duration::from_millis)
    }

    /// What the person does, and for how many milliseconds they have not
    /// touched mouse and keyboard; none where the system does not tell.
    fn person(&mut self) -> Result<(Person, Option<u64>)> {
        let p = self.desk.person()?;
        if let Some(at) = p.theirs.and_then(|ms| Instant::now().checked_sub(Duration::from_millis(ms))) {
            self.theirs = Some(self.theirs.map_or(at, |t| t.max(at)));
        }
        let Some(idle) = p.idle else { return Ok((p, p.theirs)) };
        let last = Instant::now().checked_sub(Duration::from_millis(idle));
        // The last input may have been Meccha's own.
        if last.is_none_or(|l| self.ours.is_none_or(|o| l > o + Duration::from_millis(60))) {
            self.theirs = last;
        }
        Ok((p, Some(self.theirs.map_or(u64::MAX, |t| t.elapsed().as_millis() as u64))))
    }

    /// A program that came to the front because of what Meccha did there gives
    /// the front back to the window the person was in.
    fn give_back(&mut self, run: &mut Run, now: &Person) -> Result<()> {
        if now.window == run.theirs || now.window == 0 {
            return Ok(());
        }
        let all = self.desk.windows()?;
        let pid = |id: u64| all.iter().find(|w| w.id == id).map(|w| w.pid);
        let there = pid(run.theirs).is_some();
        let front = all.iter().find(|w| w.id == now.window);
        // Their own window opened a dialog: that is where they go on.
        if all.iter().any(|w| w.id == run.theirs && (w.blocked || front.is_some_and(|f| f.pid == w.pid))) {
            run.theirs = now.window;
            return Ok(());
        }
        let ours = front.is_some_and(|f| Some(f.pid) == pid(run.window) || run.opened.contains(&f.pid) || run.known.as_ref().is_some_and(|k| !k.contains(&f.id)));
        let p = self.desk.pointer()?;
        // They clicked into it themselves, or are only typing elsewhere.
        let clicked = front.is_some_and(|f| f.rect.holds(p.x, p.y)) && self.person()?.1.is_some_and(|i| i < now.pressed.map_or(400, |_| 1_000)) && now.pressed.is_none_or(|ms| ms < 1_000);
        if ours && there && run.theirs != 0 && !clicked {
            self.desk.window(run.theirs, WindowDo::Focus)?;
            self.ours = Some(Instant::now());
        } else {
            run.theirs = now.window;
        }
        Ok(())
    }

    /// Leave a window alone while the person works in it. When they have left
    /// it, it is read again: they may have changed it.
    fn keep_out(&mut self, run: &mut Run, w: &Window) -> Result<()> {
        let began = Instant::now();
        let mut told = false;
        loop {
            let (person, idle) = self.person()?;
            let theirs = person.window != 0 && (person.window == w.id || self.desk.windows()?.iter().any(|o| o.id == person.window && o.pid == w.pid && !o.shell));
            if !theirs || idle.is_none_or(|i| i >= LEFT) {
                return if !told {
                    Ok(())
                } else {
                    run.notes.push(format!("the person was working in {}, so this waited {:.0} s", w.program, began.elapsed().as_secs_f64()));
                    Err(AGAIN.into())
                };
            }
            if !std::mem::replace(&mut told, true) {
                run.watch.shown(&Shown { what: said(&run.ask.input), app: w.program.clone(), window: w.id, wait: Some("window"), ..Shown::default() });
            }
            if began.elapsed() > TURN {
                return Err(format!("the person is working in {} right now, so nothing was done there. Go on elsewhere, or try again in a while and look at it first: they may have changed it. If you both need it, tell them so in one line", w.program));
            }
            self.pause(run, 60)?;
        }
    }

    // ── Two ways to act ────────────────────────────────────────────────

    /// Hand steps to the window worked in, or use the shared mouse and
    /// keyboard when it is their turn.
    fn send(&mut self, run: &mut Run, steps: &[Step]) -> Result<()> {
        self.acted |= steps.iter().any(|s| !matches!(s, Step::Move { .. }));
        if let Some((x, y)) = run.pointer.filter(|_| steps.iter().any(|s| matches!(s, Step::Down { .. }))) {
            run.watch.at(run.window, x, y, true);
        }
        if run.shared {
            self.unmixed(steps)?;
            self.ours = Some(Instant::now());
            let done = self.desk.input(steps);
            self.ours = Some(Instant::now());
            return done;
        }
        if self.weigh(run, steps)? {
            self.desk.deliver(run.window, run.field.clone().as_deref(), steps)?;
        }
        Ok(())
    }

    /// With the person's own keyboard nothing is pressed while they hold a key
    /// themselves: the two would mix, and letting go of the same key would
    /// take it out of their hand.
    fn unmixed(&mut self, steps: &[Step]) -> Result<()> {
        if !steps.iter().any(|s| matches!(s, Step::Press { .. } | Step::Text { .. } | Step::Down { .. })) {
            return Ok(());
        }
        let end = Instant::now() + Duration::from_secs(1);
        while self.desk.person()?.key == Some(true) {
            if Instant::now() >= end {
                return Err(THEIR_KEY.into());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(())
    }

    /// Whether the window worked in takes such steps by itself, and how it
    /// looks before them where that is not known. This may take a while.
    fn weigh(&mut self, run: &mut Run, steps: &[Step]) -> Result<bool> {
        let kind = steps.iter().find_map(|s| match s {
            Step::Move { .. } => None,
            Step::MoveBy { .. } | Step::Down { .. } | Step::Up { .. } => Some("mouse"),
            Step::Wheel { .. } => Some("wheel"),
            Step::Press { .. } | Step::Let { .. } => Some("keys"),
            Step::Text { .. } => Some("text"),
        });
        if run.window == 0 {
            return Err(SHARED.into());
        }
        let known = kind.and_then(|k| self.heeds.get(&(run.program.clone(), k)).copied());
        if known == Some(false) {
            return Err(SHARED.into());
        }
        let field = run.field.clone();
        let takes = match steps.iter().find(|s| !matches!(s, Step::Move { .. })).or(steps.first()) {
            Some(step) => self.desk.takes(run.window, field.as_deref(), step)?,
            None => return Ok(false),
        };
        if takes == Sent::No {
            return if kind.is_some() { Err(SHARED.into()) } else { Ok(false) };
        }
        if let Some(kind) = kind.filter(|_| run.unsure.is_none()) {
            let rule = known == Some(true) || takes == Sent::Yes;
            let pressed = matches!(kind, "mouse" | "wheel");
            if known.is_none() && takes == Sent::Perhaps || rule && pressed && !self.desk.sure() {
                self.before(run, kind, rule);
            }
        }
        Ok(true)
    }

    /// Remember how the window looks before it is handed something, for
    /// `heeded` to tell whether that did anything.
    fn before(&mut self, run: &mut Run, kind: &'static str, rule: bool) {
        (run.unsure, run.rule) = (Some(kind), rule);
        // What moves by itself, a caret or a ring that fades, says nothing.
        let mut first = self.trace(run.window, !rule);
        let mut restless: Vec<Rect> = Vec::new();
        for _ in 0..if rule { 1 } else { 2 } {
            std::thread::sleep(Duration::from_millis(30));
            let next = self.trace(run.window, !rule);
            if let (Some(a), Some(b)) = (&first, &next) {
                restless.extend(b.0.changes(&a.0));
            }
            first = next;
        }
        let all = first.as_ref().map_or(0, |f| f.0.w as i64 * f.0.h as i64);
        if restless.iter().map(Rect::area).sum::<i64>() * 3 > all {
            run.notes.push("the window moves by itself, so it is not known whether this arrived: look; if not, \"by\":\"shared\" uses the real mouse and keyboard".into());
        } else if first.is_none() && !self.desk.sure() {
            run.notes.push("this window shows no picture of itself, so it is not known whether this arrived: look; if not, \"by\":\"shared\" uses the real mouse and keyboard".into());
        } else {
            run.was = first.map(|(p, l)| (p, l, restless));
        }
    }

    /// How a window looks, to tell later whether it did something. `deep`:
    /// also what it says of its controls.
    fn trace(&mut self, id: u64, deep: bool) -> Option<(Picture, String)> {
        let all = self.desk.windows().ok()?;
        let w = all.iter().find(|w| w.id == id)?.clone();
        let mut list: String = all.iter().map(|w| format!("{} {}\n", w.id, w.title)).collect();
        // What it says of itself is surer than its picture.
        let nodes = if deep { self.desk.tree(id, MOST).map(|t| t.nodes).unwrap_or_default() } else { Vec::new() };
        for n in nodes {
            list.push_str(&format!("{} {:?} {:?} {:?} {:?} {}\n", n.name, n.value, n.checked, n.selected, n.open, n.focused));
        }
        Some((self.window_picture(&w, &all).ok()?.0, list))
    }

    /// Whether a window did something with what it was handed.
    fn heeded(&mut self, run: &mut Run) -> Result<bool> {
        let (Some(kind), Some(was)) = (run.unsure.take(), run.was.take()) else { return Ok(true) };
        let end = Instant::now() + Duration::from_millis(450);
        loop {
            // A window that is gone did something too.
            let changed = match self.trace(run.window, !run.rule) {
                Some(now) => now.1 != was.1 || now.0.changes(&was.0).iter().any(|r| !was.2.iter().any(|m| !Rect::new(m.x - 4, m.y - 4, m.w + 8, m.h + 8).meet(r).empty())),
                None => true,
            };
            if changed {
                self.heeds.insert((run.program.clone(), kind), true);
                return Ok(true);
            }
            if Instant::now() > end {
                if run.rule {
                    run.notes.push("nothing changed there, so it is not known whether it arrived; if something should have, \"by\":\"shared\" does it with the real mouse".into());
                }
                return Ok(run.rule);
            }
            self.pause(run, 40)?;
        }
    }

    /// Do something the first way that works: beside the person, else with
    /// the shared mouse and keyboard.
    fn ways(&mut self, run: &mut Run, step: &Value, f: &mut dyn FnMut(&mut Self, &mut Run) -> Result<String>) -> Result<String> {
        let begun = run.shared;
        let mut only = begun || word(step, "by").as_deref() == Some("shared");
        // Why it was the shared ones.
        let mut why = "";
        let mut tries = 0;
        run.clicked = 0;
        while !only {
            (run.unsure, run.was, run.field) = (None, None, None);
            tries += 1;
            let done = f(self, run);
            self.loose();
            run.dragging = false;
            if !matches!(&done, Err(e) if e == MOVED || e == AGAIN) {
                self.did = Some(Instant::now());
            }
            match done {
                Err(e) if e == AGAIN && tries < 4 => {}
                Err(e) if e == MOVED && tries < 8 => self.pause(run, 15)?,
                Err(e) if e == MOVED => return Err(RESTLESS.into()),
                Err(e) if e == AGAIN => return Err(format!("the person keeps going back to {}, so nothing was done there. Go on elsewhere and try again later", run.program)),
                Err(e) if e == SHARED => (only, why) = (true, if self.desk.beside() { ": this window takes that from no other" } else { ": on this desktop there is no other way in this program" }),
                Ok(text) if self.heeded(run)? => return Ok(text),
                Ok(text) if self.desk.sole() == Some(false) => {
                    run.notes.push("nothing changed there, so it is not known whether it arrived: look".into());
                    return Ok(text);
                }
                Ok(_) => (only, why) = (true, ": handed to this window alone, it did nothing"),
                Err(e) => return Err(e),
            }
        }
        (run.unsure, run.was, run.field) = (None, None, None);
        let before = self.trace(run.window, true);
        self.by_turns(run, step)?;
        run.shared = true;
        let began = Instant::now();
        let mut done = f(self, run);
        for _ in 0..8 {
            if !matches!(&done, Err(e) if e == MOVED) {
                break;
            }
            self.desk.release();
            done = self.pause(run, 15).and_then(|()| f(self, run));
        }
        let done = done.map_err(|e| if e == MOVED { RESTLESS.into() } else { e });
        self.desk.release();
        self.did = Some(Instant::now());
        run.dragging = false;
        run.shared = begun;
        if !begun {
            if done.is_ok() {
                // Only a while that the person noticed is worth a number.
                let long = Some(began.elapsed().as_secs_f64()).filter(|s| *s >= 1.0).map(|s| format!(", for {s:.1} s")).unwrap_or_default();
                if self.desk.sole().is_none() {
                    run.notes.push(format!("with the shared mouse and keyboard{long}{why}"));
                }
                std::thread::sleep(Duration::from_millis(60));
                // Only this way did something happen: the next time at once.
                // Who chose this way has not tried the other.
                if let (Some(a), Some(b)) = (before.filter(|_| !why.is_empty()), self.trace(run.window, true)) {
                    if a.1 != b.1 || a.0.differs(&b.0) {
                        for kind in ["mouse", "wheel", "keys", "text"].into_iter().filter(|k| uses(step, k)) {
                            self.heeds.entry((run.program.clone(), kind)).or_insert(false);
                        }
                    }
                }
            }
            self.back(run, false);
        }
        done
    }

    /// Wait until the person is still, and remember how everything was.
    fn by_turns(&mut self, run: &mut Run, step: &Value) -> Result<()> {
        match self.desk.sole() {
            Some(true) => return Ok(()),
            Some(false) => return Err(BARE.into()),
            None => {}
        }
        let who = if run.program.is_empty() { "this".to_string() } else { run.program.clone() };
        let who = if self.desk.beside() { format!("{who} takes only the real mouse and keyboard for this") } else { format!("On this desktop Meccha cannot type or click beside the person in {who}") };
        match run.ask.shared {
            Shared::Idle => {}
            Shared::Never => return Err(format!("{who}, and the person keeps theirs to themselves (setting \"Shared mouse\"). Nothing was done: look for another way, or tell them what is left to do")),
            Shared::Ask => may(run, MOUSE, step, false).map_err(|_| format!("{who}. Nothing was done: make this step again with \"by\":\"shared\", and the person is asked for theirs"))?,
        }
        if run.turn.is_none() {
            run.turn = self.owed.take();
        }
        if let Some(why) = self.desk.closed() {
            return Err(format!("{why}. Only the person can go on from there: tell them"));
        }
        let began = Instant::now();
        let mut told = false;
        loop {
            let (_, idle) = self.person()?;
            match idle {
                Some(i) if i >= STILL => {
                    let p = self.desk.pointer()?;
                    run.at = Some((p.x, p.y));
                    break;
                }
                None => {
                    self.courteous(run)?;
                    break;
                }
                _ if began.elapsed() > TURN => {
                    return Err(format!("{who}, and the person is using their mouse and keyboard. Nothing was done: go on with other work and try it again later"));
                }
                _ => {
                    if !std::mem::replace(&mut told, true) {
                        run.watch.shown(&Shown { what: said(step), app: run.program.clone(), window: run.window, wait: Some("pause"), ..Shown::default() });
                    }
                    self.pause(run, 40)?;
                }
            }
        }
        if run.turn.is_none() {
            let all = self.desk.windows()?;
            let order: Vec<&Window> = all.iter().filter(|w| !w.popup && !w.shell && !w.minimised).collect();
            let under = order.iter().position(|w| w.id == run.window).and_then(|i| i.checked_sub(1)).map(|i| order[i].id);
            run.turn = Some(Turn { pointer: self.desk.pointer()?, front: run.theirs, window: run.window, under, since: Instant::now() });
        }
        Ok(())
    }

    /// Wait until the person does not type or point for a moment, for what is
    /// done beside them but would swallow a letter of theirs.
    fn lull(&mut self, run: &mut Run, why: &str) -> Result<()> {
        let began = Instant::now();
        let mut told = false;
        while self.person()?.1.is_some_and(|i| i < STILL) {
            if began.elapsed() > TURN {
                return Err(format!("{why}, and the person is using theirs. Nothing was done: go on with other work and try it again later"));
            }
            if !std::mem::replace(&mut told, true) {
                run.watch.shown(&Shown { what: said(&run.ask.input), app: run.program.clone(), window: run.window, wait: Some("pause"), ..Shown::default() });
            }
            self.pause(run, 30)?;
        }
        Ok(())
    }

    /// Put pointer, windows and focus back as they were before the turn. An
    /// open menu would close with that: it is put off, unless `now`.
    fn back(&mut self, run: &mut Run, now: bool) {
        let Some(turn) = run.turn.take() else { return };
        let all = self.desk.windows().unwrap_or_default();
        let pid = all.iter().find(|w| w.id == turn.window).map(|w| w.pid);
        if !now && all.iter().any(|w| w.popup && Some(w.pid) == pid) {
            run.turn = Some(turn);
            return;
        }
        // The person has gone on already: nothing is put where they do not
        // expect it.
        let p = self.desk.pointer().unwrap_or_default();
        let moved = run.at.is_some_and(|(x, y)| !p.hidden && (p.x - x).abs().max((p.y - y).abs()) > NUDGE);
        if !moved {
            if !turn.pointer.hidden {
                let _ = self.desk.input(&[Step::Move { x: turn.pointer.x, y: turn.pointer.y }]);
                run.at = Some((turn.pointer.x, turn.pointer.y));
            }
            if turn.front != turn.window && all.iter().any(|w| w.id == turn.front && !w.front) {
                if let Some(over) = turn.under.filter(|o| all.iter().any(|w| w.id == *o)) {
                    let _ = self.desk.window(turn.window, WindowDo::Behind { id: over });
                }
                let _ = self.desk.window(turn.front, WindowDo::Focus);
            }
        }
        self.ours = Some(Instant::now());
    }

    /// Between calls: hear the stop keys, put back what is owed, take the own
    /// pointer away, follow an order. When to come again; none: there is
    /// nothing to look after.
    pub fn tick(&mut self) -> Option<Duration> {
        if self.playing_on() {
            return Some(self.beat());
        }
        self.hangs();
        if self.last.is_some_and(|l| l.elapsed() > eye::IDLE) {
            self.sight.rest("the computer was not used for some minutes");
        }
        if self.sight.by_hand() {
            self.sight.step(self.desk.as_mut(), false);
        }
        if !self.sight.on() && self.last.is_none_or(|l| l.elapsed() > Duration::from_secs(120)) && self.owed.is_none() && self.drawn.is_none() {
            self.desk.rest();
            return None;
        }
        if !self.sight.by_hand() && self.last.is_none_or(|l| l.elapsed() > Duration::from_secs(10)) {
            self.desk.rest();
        }
        if self.desk.person().is_ok_and(|p| p.stop) {
            self.halted = true;
            self.sight.rest("the person stopped you");
            self.unhang(None, "the person stopped you");
        }
        // It stays while the agent thinks about its next step there.
        let idle = |at: Option<Instant>| at.is_none_or(|t| t.elapsed() > SEEN);
        if self.drawn.is_some() && (self.halted || idle(self.drawn) && idle(self.last)) {
            self.drawn = None;
            self.desk.cursor(None, 0);
        }
        if self.owed.as_ref().is_some_and(|t| t.since.elapsed() > Duration::from_secs(20)) && self.person().is_ok_and(|(_, i)| i.is_none_or(|i| i >= STILL)) {
            if let Some(turn) = self.owed.take() {
                let _ = self.desk.input(&[Step::Move { x: turn.pointer.x, y: turn.pointer.y }]);
                let _ = self.desk.window(turn.front, WindowDo::Focus);
                self.ours = Some(Instant::now());
            }
        }
        Some(self.read_on().unwrap_or(Duration::from_millis(80)))
    }

    /// Go on with the part of the window read last that was not in view, a
    /// little at a time: its program gets twice as long for itself. When to
    /// do so again; none: all is read.
    fn read_on(&mut self) -> Option<Duration> {
        let w = self.unread?;
        let began = Instant::now();
        match self.desk.more(w, READ_ON) {
            Ok(left) if left > 0 => Some((began.elapsed() * 2).clamp(Duration::from_millis(5), Duration::from_millis(80))),
            _ => {
                self.unread = None;
                None
            }
        }
    }

    /// Meccha's own pointer goes there.
    fn point(&mut self, run: &mut Run, x: i32, y: i32) {
        self.own = (x, y);
        run.pointer = Some((x, y));
        run.watch.at(run.window, x, y, run.dragging);
        if !run.shared && run.ask.pointer {
            self.drawn = Some(Instant::now());
            self.desk.cursor(Some((x, y)), run.window);
        }
    }

    fn pause(&mut self, run: &mut Run, ms: u64) -> Result<()> {
        let end = Instant::now() + Duration::from_millis(ms);
        loop {
            self.check(run)?;
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(());
            }
            std::thread::sleep(left.min(Duration::from_millis(15)));
        }
    }

    /// Before anything is done: nobody else can act now, or somebody is.
    fn courteous(&mut self, run: &mut Run) -> Result<()> {
        if let Some(why) = self.desk.closed() {
            return Err(format!("{why}. Only the person can go on from there: tell them"));
        }
        let began = Instant::now();
        let mut last = self.desk.pointer()?;
        let mut still = began;
        let mut need = Duration::from_millis(12);
        loop {
            std::thread::sleep(Duration::from_millis(6));
            let p = self.desk.pointer()?;
            if p.esc {
                return Err(taken("pressed Esc"));
            }
            if (p.x, p.y) != (last.x, last.y) && !p.hidden {
                (last, still, need) = (p, Instant::now(), Duration::from_millis(700));
            }
            if still.elapsed() >= need {
                run.at = Some((p.x, p.y));
                return Ok(());
            }
            if began.elapsed() > Duration::from_secs(6) {
                return Err("the person is using the mouse. Nothing was done: wait a little, or ask them".into());
            }
            if run.ask.stop.load(Ordering::Relaxed) {
                return Err(STOPPED.into());
            }
            if run.ask.hold.load(Ordering::Relaxed) {
                return Err(HELD.into());
            }
        }
    }

    // ── Hands ──────────────────────────────────────────────────────────

    /// Whether Meccha may work in this window at all, and in this program.
    fn allowed(&mut self, run: &mut Run, w: &Window, step: &Value) -> Result<()> {
        if self.mine(w) {
            return Err(format!("{} is Meccha itself or the terminal it runs in: only the person answers it", w.program));
        }
        if let Some(why) = guard::persons(w) {
            return Err(why);
        }
        if w.raised {
            return Err(format!("{} runs with administrator rights and Meccha does not: the system lets no other program act in it. The person can do this part, or start Meccha as administrator", w.program));
        }
        self.foreseen(run, w, step)?;
        self.still_so(run, w, step)?;
        let opened = run.opened.contains(&w.pid) && !guard::runs_commands(w);
        let program = if w.shell { DESKTOP } else { &w.program };
        may(run, program, step, opened)?;
        (run.window, run.program) = (w.id, program.to_string());
        if run.shared { Ok(()) } else { self.keep_out(run, w) }
    }

    /// Nothing is done blindly: a window of this program that came up after the
    /// model was last told how things stand ends the call, unless the step
    /// names it. What it says may change what is right to do.
    fn foreseen(&mut self, run: &mut Run, w: &Window, step: &Value) -> Result<()> {
        let session = run.ask.session.clone();
        if self.session(&session).met.is_empty() || action(step) == "window" {
            return Ok(());
        }
        let all = self.windows(&session)?;
        let met = &self.session(&session).met;
        let new: Vec<Window> = all.into_iter().filter(|o| o.pid == w.pid && !o.popup && !o.shell && !o.minimised && !met.contains(&o.id)).collect();
        if new.is_empty() {
            return Ok(());
        }
        if let Some(named) = get(step, &["window"]) {
            if let Ok(n) = self.named(&session, named) {
                if new.iter().any(|o| o.id == n.id) {
                    self.session(&session).met.insert(n.id);
                    return Ok(());
                }
            }
        }
        run.surprised = true;
        let names: Vec<String> = new.iter().map(|o| self.label(&session, o)).collect();
        Err(format!("something came up that you had not seen: {}. So this step was not done: look at it below and decide. (A list of steps goes on in a window that it names, with wait or \"window\")", names.join(", ")))
    }

    /// `if same`: done only where it still looks as it did in the picture the
    /// place was chosen in.
    fn still_so(&mut self, run: &mut Run, w: &Window, step: &Value) -> Result<()> {
        if word(step, "if").as_deref() != Some("same") {
            return Ok(());
        }
        let (x, y) = num(step, "x").zip(num(step, "y")).ok_or("\"if same\" is about a place in the latest picture: x and y")?;
        let session = run.ask.session.clone();
        let meant = self.base(&session, step)?.map(|b| b.0);
        let shot = self.session(&session).shots.iter().find(|o| Some(o.number) == meant);
        let (number, was, area, of) = shot.map(|o| (o.number, o.picture.clone(), o.frame.area, o.frame.window)).ok_or("there is no picture to compare with that you have just seen: take one first")?;
        let now = match of {
            Some((id, _)) if id == w.id => {
                let all = self.desk.windows()?;
                self.window_picture(w, &all)?.0
            }
            _ => self.desk.capture(area)?,
        };
        let now = now.within(SIDE);
        let here = Rect::new(x as i32 - 20, y as i32 - 20, 40, 40);
        if (now.w, now.h) == (was.w, was.h) && now.changes(&was).iter().all(|r| r.meet(&here).empty()) {
            return Ok(());
        }
        run.surprised = true;
        Err(format!("at {x}, {y} it no longer looks as in picture {number}. So this step was not done: look and decide"))
    }

    /// A step named what it goes on with: that is no surprise.
    fn expects(&mut self, session: &str) {
        if let Ok(all) = self.windows(session) {
            self.session(session).met = all.iter().map(|w| w.id).collect();
        }
    }

    /// Make a window ready to be worked in: beside the person it stays where it
    /// is, for the shared mouse it comes to the front. Whether it is.
    fn front(&mut self, run: &mut Run, w: &Window) -> Result<bool> {
        if w.id == 0 {
            return Ok(true);
        }
        if !run.shared {
            if w.minimised {
                self.desk.window(w.id, WindowDo::Restore)?;
                self.pause(run, 200)?;
                if run.theirs != 0 && run.theirs != w.id {
                    self.desk.window(w.id, WindowDo::Behind { id: run.theirs })?;
                }
            }
            return Ok(true);
        }
        let there = |all: &[Window]| all.iter().any(|o| o.front && (o.id == w.id || o.pid == w.pid && !w.blocked && o.popup));
        let all = self.desk.windows()?;
        if there(&all) && !w.minimised {
            if self.desk.kind() == "X11" && all.iter().any(|o| o.front && o.id == w.id) {
                self.desk.window(w.id, WindowDo::Focus)?;
            }
            return Ok(true);
        }
        self.desk.window(w.id, WindowDo::Focus)?;
        let end = Instant::now() + Duration::from_millis(800);
        while Instant::now() < end {
            self.pause(run, 20)?;
            if there(&self.desk.windows()?) {
                // It has only just come up: a window still being drawn
                // loses the first key.
                self.pause(run, 60)?;
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Move as a hand does, quickly but not at once: menus and drags follow.
    fn glide(&mut self, run: &mut Run, x: i32, y: i32, steps: i32, ms: u64) -> Result<()> {
        let from = if run.shared { self.desk.pointer().map(|p| (p.x, p.y))? } else { self.own };
        let steps = if from == (x, y) || !run.shared && !run.dragging { 1 } else { steps.max(1) };
        if run.shared && !run.dragging {
            run.watch.at(run.window, x, y, false);
        }
        for i in 1..=steps {
            // Slow at both ends.
            let t = i as f64 / steps as f64;
            let t = t * t * (3.0 - 2.0 * t);
            let to = (from.0 + ((x - from.0) as f64 * t).round() as i32, from.1 + ((y - from.1) as f64 * t).round() as i32);
            self.send(run, &[Step::Move { x: to.0, y: to.1 }])?;
            if run.shared {
                run.at = Some(to);
                if run.dragging {
                    run.watch.at(run.window, to.0, to.1, true);
                }
            } else {
                self.point(run, to.0, to.1);
            }
            if i < steps {
                std::thread::sleep(Duration::from_millis(ms));
                run.nearly = run.tail.is_some_and(|t| t + (steps - i) as u64 * ms < hung::NEARLY);
                self.check(run)?;
            }
        }
        if run.shared {
            // At the edge of a screen it stops short: that is where it is left.
            std::thread::sleep(Duration::from_millis(3));
            let p = self.desk.pointer()?;
            if !p.hidden && (p.x - x).abs().max((p.y - y).abs()) <= NUDGE * 4 {
                run.at = Some((p.x, p.y));
            }
        }
        run.pointer = Some((x, y));
        self.own = (x, y);
        self.moved = true;
        Ok(())
    }

    fn click_at(&mut self, run: &mut Run, x: i32, y: i32, button: Button, times: u8, with: &[String]) -> Result<()> {
        self.glide(run, x, y, 6, 2)?;
        // The person's pointer rests a moment before it presses; what is
        // handed to a window it takes in the order it came.
        self.pause(run, if run.shared { 8 } else { 0 })?;
        self.click_here(run, button, times, with)
    }

    /// The same where the pointer already is: nothing lies between the last
    /// look and the press.
    fn click_here(&mut self, run: &mut Run, button: Button, times: u8, with: &[String]) -> Result<()> {
        crate::mark("there");
        for k in with {
            self.send(run, &[Step::Press { key: k.clone() }])?;
        }
        for count in 1..=times {
            let down = Instant::now();
            self.send(run, &[Step::Down { button, count }])?;
            crate::mark("pressed");
            std::thread::sleep(Duration::from_millis(12).saturating_sub(down.elapsed()));
            self.send(run, &[Step::Up { button, count }])?;
            if count < times {
                std::thread::sleep(Duration::from_millis(40));
            }
        }
        for k in with.iter().rev() {
            self.send(run, &[Step::Let { key: k.clone() }])?;
        }
        Ok(())
    }

    fn press(&mut self, run: &mut Run, combo: &[String], ms: u64) -> Result<()> {
        run.own_esc = combo.iter().any(|k| k == "esc");
        for k in combo {
            self.send(run, &[Step::Press { key: k.clone() }])?;
            std::thread::sleep(Duration::from_millis(3));
        }
        let held = self.pause(run, ms);
        for k in combo.iter().rev() {
            self.send(run, &[Step::Let { key: k.clone() }])?;
        }
        if run.own_esc {
            std::thread::sleep(Duration::from_millis(20));
            run.own_esc = false;
        }
        held
    }

    /// The keyboard's place, unless a secret is typed there.
    fn keyboard(&mut self) -> Result<Focus> {
        let f = self.desk.focus()?;
        if f.secret || f.node.as_ref().is_some_and(|n| n.secret) {
            return Err(SECRET.into());
        }
        Ok(f)
    }

    /// Type text into `w`: into the field the keys go to, or whatever has the
    /// keyboard, as long as that is `w`.
    fn write(&mut self, run: &mut Run, w: &Window, text: &str) -> Result<()> {
        let mut since = Instant::now();
        let mut some = String::new();
        let all: Vec<char> = text.replace("\r\n", "\n").chars().collect();
        for (i, c) in all.iter().enumerate() {
            let key = match c {
                '\n' | '\r' => Some("enter"),
                '\t' => Some("tab"),
                _ => None,
            };
            if key.is_none() {
                some.push(*c);
            }
            if !some.is_empty() && (key.is_some() || some.chars().count() >= 16 || i + 1 == all.len()) {
                self.send(run, &[Step::Text { text: std::mem::take(&mut some) }])?;
                std::thread::sleep(Duration::from_millis(3));
                self.check(run).map_err(|e| if e == HELD { format!("{HELD}. Typed {} of {} characters", if key.is_some() { i } else { i + 1 }, all.len()) } else { e })?;
            }
            if let Some(key) = key {
                self.send(run, &[Step::Press { key: key.into() }, Step::Let { key: key.into() }])?;
                std::thread::sleep(Duration::from_millis(4));
            }
            // A window that comes up in between must not get the rest.
            if run.shared && since.elapsed() > Duration::from_millis(120) && i + 1 < all.len() {
                since = Instant::now();
                if let Some(f) = self.desk.windows()?.iter().find(|o| o.front).filter(|o| o.pid != w.pid) {
                    let rest: String = all[i + 1..].iter().collect();
                    return Err(format!("{} \"{}\" came to the front while typing; stopped before \"{}\"", f.program, cap(&f.title, 60), cap(&rest, 60)));
                }
            }
        }
        Ok(())
    }


    // ── Which one is meant ─────────────────────────────────────────────

    /// The control a value names, as it is now, and its window.
    fn meant(&mut self, run: &mut Run, step: &Value, v: &Value, want: Want) -> Result<(Window, Line)> {
        let session = run.ask.session.clone();
        if let Some(i) = as_index(v) {
            let s = self.session(&session);
            let Some((window, line)) = s.meant.get(&i).or(s.seen.get(&i)).cloned() else {
                return Err(format!("there is no control [{i}]: state lists them"));
            };
            let all = self.windows(&session)?;
            let Some(w) = all.iter().find(|w| w.id == window).cloned() else {
                return Err(format!("[{i}] {} was in a window that is closed. state shows what there is now", cap(&line.text, 80)));
            };
            let line = self.as_now(run, &w, &line)?;
            return Ok((w, line));
        }
        let q = v.as_str().map(squash).filter(|q| !q.is_empty()).ok_or("target must be an [index] or a description of the control")?;
        let w = match get(step, &["window"]) {
            Some(name) => self.named(&session, name)?,
            None => self.current(&session)?,
        };
        // What was read last may be behind the window.
        if let Some(view) = self.session(&session).view.clone().filter(|v| v.window == w.id) {
            if let Picked::One(l) = view.pick(&q, want).sure(&view, &q) {
                if let Some(n) = self.stands(l)?.filter(|n| squash(&n.name) == l.name || l.name.is_empty()) {
                    return Ok((w, Line { rect: n.rect, disabled: n.disabled, away: n.away, ..l.clone() }));
                }
            }
        }
        let mut end = Instant::now() + APPEAR;
        let (mut asked, mut unfolded, mut read) = (false, HashSet::new(), false);
        loop {
            let view = self.look(&session, &w)?;
            // One that fits better may be among what was not read yet.
            if view.rest > 0 && !read && view.pick(&q, want).sure(&view, &q) == Picked::None {
                let began = Instant::now();
                read = true;
                self.finish(run, &w, READ_ALL);
                end += began.elapsed();
                continue;
            }
            match view.pick(&q, want).sure(&view, &q) {
                Picked::One(l) => return Ok((w, l.clone())),
                Picked::Many(ls) => {
                    let list: Vec<String> = ls
                        .iter()
                        .take(10)
                        .map(|l| {
                            let near = l.with.first().filter(|_| l.alike).map_or_else(|| view.before(l), |w| cap(w, 60));
                            let near = if near.is_empty() { String::new() } else { format!(" (after \"{near}\")") };
                            format!("{}{near}", Line { depth: 0, ..(*l).clone() }.show())
                        })
                        .collect();
                    return Err(format!("{} controls match \"{q}\"; nothing done. Use one's index:\n{}", ls.len(), list.join("\n")));
                }
                Picked::None if Instant::now() > end => {
                    let close: Vec<String> = view.find(q.split(' ').max_by_key(|x| x.len()).unwrap_or(&q)).into_iter().take(6).map(|l| Line { depth: 0, ..l.clone() }.show()).collect();
                    if view.rest > 0 {
                        run.missed = true;
                        return Err(format!("nothing in {} is called \"{q}\" so far, and {} more of its controls are still being read. Nothing was done: use an [index], scroll to it, or try again in a moment.{}", self.label(&session, &w), view.rest, if close.is_empty() { String::new() } else { format!(" Close to it:\n{}", close.join("\n")) }));
                    }
                    let near = if close.is_empty() { format!("The window has:\n{}", view.show(0, CHANGED)) } else { format!("Close to it:\n{}", close.join("\n")) };
                    let near = if view.mute > 0 { format!("{}{near}", view.mutes()) } else { near };
                    run.missed = true;
                    return Err(format!("nothing in {} matches \"{q}\", and nothing was done. Look for it with find, or scroll to it and use its [index]. {near}", self.label(&session, &w)));
                }
                Picked::None => {
                    if self.unfolded(run, step, &w, &view, &q, &mut unfolded)? {
                        continue;
                    }
                    let brought = !std::mem::replace(&mut asked, true) && self.brought(run, step, &w, &view, &q)?;
                    self.pause(run, if brought { 60 } else { 200 })?;
                }
            }
        }
    }

    /// Whether `name` leads into a submenu that was not read yet: "File >
    /// Share > Mail". It is read now, each once.
    fn unfolded(&mut self, run: &mut Run, step: &Value, w: &Window, view: &View, name: &str, before: &mut HashSet<String>) -> Result<bool> {
        let name = name.split_once('"').map_or(name, |n| n.1).to_lowercase();
        let leads = |l: &&Line| l.role == "menu item" && !l.name.is_empty() && name.starts_with(&format!("{} > ", l.name.to_lowercase()));
        let Some(l) = view.away.iter().filter(leads).max_by_key(|l| l.name.len()) else { return Ok(false) };
        if !before.insert(l.node.clone()) {
            return Ok(false);
        }
        // Its program does something for it.
        self.allowed(run, w, step)?;
        self.desk.unfold(&l.node)
    }

    /// Whether a list of the window found an entry of this name by itself,
    /// and has it in view now.
    fn brought(&mut self, run: &mut Run, step: &Value, w: &Window, view: &View, name: &str) -> Result<bool> {
        let lists: Vec<&Line> = view.lines.iter().filter(|l| matches!(l.role.as_str(), "list" | "table" | "tree")).collect();
        if lists.is_empty() {
            return Ok(false);
        }
        self.allowed(run, w, step)?;
        for list in lists {
            if self.tell(&list.node, &Act::Bring(name.into()))? {
                self.did = Some(Instant::now());
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// A long list often holds only the rows in view: turn through each and
    /// look again. One without it is put back as it was, and what was looked
    /// through is told.
    fn turned_up(&mut self, run: &mut Run, step: &Value, v: &Value, want: Want) -> Result<std::result::Result<(Window, Line), String>> {
        let session = run.ask.session.clone();
        let q = v.as_str().map(squash).unwrap_or_default();
        let w = match get(step, &["window"]) {
            Some(name) => self.named(&session, name)?,
            None => self.current(&session)?,
        };
        let view = self.look(&session, &w)?;
        let lists: Vec<Line> = view.lines.iter().filter(|l| matches!(l.role.as_str(), "list" | "table" | "tree") && !l.rect.meet(&w.rect).empty()).cloned().collect();
        let mut looked = String::new();
        if lists.is_empty() {
            return Ok(Err(looked));
        }
        self.allowed(run, &w, step)?;
        self.front(run, &w)?;
        for list in lists {
            let (name, began) = (self.brief(&list), Instant::now());
            let mut own = true;
            // Down to its end, then up to its beginning.
            for way in [1, -1] {
                let mut turns = 0;
                let mut was = self.glance(&w);
                while own && began.elapsed() < LOOK && self.turn(run, &w, &list, way)? {
                    turns += 1;
                    let now = self.glance(&w);
                    if differing(&was, &now) == 0 {
                        turns -= 1;
                        break;
                    }
                    was = now;
                    // Not the list went on, but the page it stands on.
                    own = self.desk.node(&list.node)?.is_some_and(|n| n.rect == list.rect);
                    if !own {
                        break;
                    }
                    if let Picked::One(l) = self.look(&session, &w)?.pick(&q, want) {
                        return Ok(Ok((w, l.clone())));
                    }
                }
                if own && turns > 0 && !looked.contains(&name) {
                    looked.push_str(&format!("\nLooked through {name} too{}.", if began.elapsed() < LOOK { "" } else { ", though not to its end" }));
                }
                for _ in 0..turns {
                    self.turn(run, &w, &list, -way)?;
                }
            }
        }
        Ok(Err(looked))
    }

    /// Scroll a list by a part of what it shows. Whether it could be done
    /// beside the person, or with theirs when it is their turn.
    fn turn(&mut self, run: &mut Run, w: &Window, list: &Line, way: i32) -> Result<bool> {
        self.check(run)?;
        let pane = list.rect.meet(&w.rect);
        let ((x, y), some) = (pane.center(), (pane.h / 90).max(1));
        if !run.shared && self.tell(&list.node, &Act::Scroll { down: way * some, right: 0 })? {
            self.point(run, x, y);
        } else {
            let wheel = self.glide(run, x, y, 1, 0).and_then(|()| self.send(run, &[Step::Wheel { down: way * (pane.h / 180).max(1), right: 0 }]));
            // Only to look, nobody's mouse is asked for.
            if wheel.as_ref().is_err_and(|e| e == SHARED) {
                return Ok(false);
            }
            wheel?;
        }
        self.pause(run, 60)?;
        self.did = Some(Instant::now());
        Ok(true)
    }

    /// The model may have read more since the last call.
    fn catch_up(&mut self, session: &str) {
        let at = READ.lock().unwrap_or_else(|p| p.into_inner()).get(session).cloned();
        let s = self.session(session);
        if at.is_none() || at != s.read {
            (s.read, s.base, s.meant) = (at, s.frames.back().cloned(), HashMap::new());
        }
    }

    /// The picture whose pixels a step speaks in: the one it names, else the
    /// last that the model had seen when it wrote the step. What came since,
    /// from calls of the same reply, it cannot have meant.
    fn base(&mut self, session: &str, step: &Value) -> Result<Option<(u32, Frame)>> {
        let s = self.session(session);
        let Some(n) = get(step, &["picture"]).and_then(number) else { return Ok(s.base.clone()) };
        let known = s.frames.iter().find(|f| f.0 as f64 == n).cloned();
        known.map(Some).ok_or_else(|| match (s.frames.front(), s.frames.back()) {
            (Some(a), Some(b)) => format!("there is no picture {n}, only {} to {}: nothing was done there", a.0, b.0),
            _ => format!("there is no picture {n} yet: take a screenshot first"),
        })
    }

    /// Where a place of a picture is on the desktop now.
    fn on_screen(&mut self, session: &str, step: &Value, x: f64, y: f64) -> Result<(i32, i32)> {
        let Some((n, frame)) = self.base(session, step)? else {
            return Err("take a screenshot first and look at it: x and y are pixels of the last picture you have seen. Or name the control: {\"target\":\"Save\"}".into());
        };
        if !frame.holds(x, y) {
            let size = |f: &Frame| format!("{}x{}", f.w, f.h);
            let fits = self.session(session).frames.iter().rev().find(|f| f.1.holds(x, y)).map(|(n, f)| format!(" The numbers would fit picture {n} ({}): \"picture\":{n} says that they are meant there.", size(f))).unwrap_or_default();
            return Err(format!("{x}, {y} lies outside picture {n} ({}), so nothing was done there.{fits} x and y are pixels of the last picture you had seen when you wrote this: take a new screenshot of the window, or name the control", size(&frame)));
        }
        let now = self.now_at(&frame)?;
        Ok(frame.point(x, y, now))
    }

    /// Where the window of a picture is now.
    fn now_at(&mut self, frame: &Frame) -> Result<Option<Rect>> {
        Ok(match frame.window {
            Some((id, _)) => self.desk.windows()?.iter().find(|w| w.id == id).map(|w| w.rect),
            None => None,
        })
    }

    /// The part of the desktop a step means with `region`, in the pixels of
    /// the picture it speaks in; before the first one, in those of the window
    /// or the desktop itself. Who names a window and has seen another one or
    /// the whole desktop last means that window, where all of it lies in it.
    fn part(&mut self, session: &str, step: &Value, window: Option<&Window>) -> Result<Option<Rect>> {
        let Some(Rect { x, y, w, h }) = get(step, &["region", "clip"]).and_then(crate::order::place) else { return Ok(None) };
        let base = self.base(session, step)?;
        let named = window.filter(|_| get(step, &["window"]).is_some() && get(step, &["picture"]).is_none());
        if let Some(it) = named.filter(|it| base.as_ref().is_some_and(|b| b.1.window.map(|w| w.0) != Some(it.id))) {
            let now = it.rect;
            // As it was seen last, else as large as it is.
            let seen = self.session(session).frames.iter().rev().map(|f| &f.1).find(|f| f.window.is_some_and(|(id, was)| id == it.id && was == f.area && (was.w, was.h) == (now.w, now.h))).cloned();
            let own = seen.unwrap_or(Frame { area: now, w: now.w.max(1) as u32, h: now.h.max(1) as u32, window: Some((it.id, now)) });
            if own.holds(x as f64, y as f64) && own.holds((x + w) as f64, (y + h) as f64) {
                let (a, b) = (own.point(x as f64, y as f64, Some(now)), own.point((x + w) as f64, (y + h) as f64, Some(now)));
                return Ok(Some(Rect::new(a.0, a.1, b.0 - a.0, b.1 - a.1)));
            }
        }
        let Some((_, frame)) = base else {
            let o = window.map(|w| w.rect).unwrap_or_default();
            return Ok(Some(Rect::new(o.x + x, o.y + y, w, h)));
        };
        let a = self.on_screen(session, step, x as f64, y as f64)?;
        let now = self.now_at(&frame)?;
        let b = frame.point((x + w).min(frame.w as i32) as f64, (y + h).min(frame.h as i32) as f64, now);
        Ok(Some(Rect::new(a.0, a.1, b.0 - a.0, b.1 - a.1)))
    }

    /// The topmost window at a place.
    fn window_at(&mut self, session: &str, x: i32, y: i32) -> Result<Option<Window>> {
        let all = self.windows(session)?;
        if let Some(id) = self.desk.at(x, y)? {
            if let Some(w) = all.iter().find(|w| w.id == id) {
                return Ok(Some(w.clone()));
            }
        }
        Ok(all.into_iter().find(|w| !w.minimised && w.rect.holds(x, y)))
    }

    /// Where a step acts: the control or point it names. `slot`: the names of
    /// the target and of its x and y.
    fn place(&mut self, run: &mut Run, step: &Value, slot: (&[&str], &str, &str), want: Want) -> Result<Option<Place>> {
        let session = run.ask.session.clone();
        let named = get(step, slot.0).filter(|v| !v.is_array() && !v.is_object());
        if let Some(v) = named {
            run.missed = false;
            let (window, line) = match self.meant(run, step, v, want) {
                Err(e) if std::mem::take(&mut run.missed) => match self.turned_up(run, step, v, want)? {
                    Ok(found) => found,
                    Err(looked) => return Err(format!("{e}{looked}")),
                },
                found => found?,
            };
            return Ok(Some(Place { window, line: Some(line), point: None }));
        }
        self.point_of(&session, step, slot)
    }

    /// The point a step names, and the window it is in.
    fn point_of(&mut self, session: &str, step: &Value, slot: (&[&str], &str, &str)) -> Result<Option<Place>> {
        let Some((x, y)) = pixel(step, slot) else { return Ok(None) };
        let (px, py) = self.on_screen(session, step, x, y)?;
        // Where no window is, there is the desktop itself.
        let of = self.base(session, step)?.and_then(|f| f.1.window).map(|w| w.0);
        let window = match of {
            // A point of a window's picture is in that window, whatever lies
            // over it, or in a menu it has open.
            Some(id) => {
                let all = self.windows(session)?;
                let w = all.iter().find(|w| w.id == id).cloned();
                let menu = w.as_ref().and_then(|w| all.iter().find(|p| p.popup && p.pid == w.pid && p.rect.holds(px, py)).cloned());
                menu.or(w)
            }
            None => self.window_at(session, px, py)?,
        };
        let window = window.unwrap_or_else(|| Window { program: DESKTOP.into(), shell: true, rect: Rect::new(px, py, 1, 1), ..Window::default() });
        Ok(Some(Place { window, line: None, point: Some((px, py)) }))
    }

    /// Turn the wheel over a pane until a control in it is in view, for as
    /// long as that brings it nearer.
    fn wheel_to(&mut self, run: &mut Run, mut node: Node, pane: Rect) -> Result<Option<Node>> {
        let (x, y) = pane.center();
        self.glide(run, x, y, 4, 4)?;
        let far = |n: &Node| (n.rect.center().0 - x).abs() + (n.rect.center().1 - y).abs();
        // Some programs give what is out of view no place: down to the end,
        // then up to the other.
        let mut blind = 1;
        while node.away && node.rect.empty() {
            self.check(run)?;
            let was = self.desk.glimpse(pane)?;
            self.send(run, &[Step::Wheel { down: blind * 2, right: 0 }])?;
            self.pause(run, 80)?;
            match self.desk.node(&node.id)? {
                Some(n) => node = n,
                None => return Ok(None),
            }
            if node.rect.empty() && differing(&was, &self.desk.glimpse(pane)?) == 0 {
                if blind < 0 {
                    return Ok(Some(node));
                }
                blind = -1;
            }
        }
        while node.away {
            let (cx, cy) = node.rect.center();
            let (down, right) = if cy < pane.y + pane.h / 4 { (-1, 0) } else if cy >= pane.y + pane.h * 3 / 4 { (1, 0) } else { (0, if cx < pane.x { -1 } else { 1 }) };
            self.check(run)?;
            self.send(run, &[Step::Wheel { down, right }])?;
            self.pause(run, 80)?;
            let Some(now) = self.desk.node(&node.id)? else { return Ok(None) };
            let nearer = !now.rect.empty() && far(&now) < far(&node);
            node = now;
            if !nearer {
                break;
            }
        }
        Ok(Some(node))
    }

    /// A point of the control the mouse can reach, brought into view.
    fn reach(&mut self, run: &mut Run, place: &mut Place) -> Result<(i32, i32)> {
        let session = run.ask.session.clone();
        if let Some(line) = &mut place.line {
            if line.away || line.rect.empty() {
                self.tell(&line.node, &Act::Show)?;
                self.pause(run, 120)?;
                self.did = Some(Instant::now());
                let mut now = self.desk.node(&line.node)?;
                if let Some((n, pane)) = now.clone().and_then(|n| Some((n.clone(), n.within.filter(|_| n.away)?))) {
                    self.front(run, &place.window.clone())?;
                    now = self.wheel_to(run, n, pane)?;
                }
                match now {
                    Some(n) if !n.away && !n.rect.empty() => line.rect = n.rect,
                    _ => return Err(format!("{} is out of view and could not be brought into view: scroll to it first", cap(&line.text, 80))),
                }
            }
        }
        // Windows with nothing in front of them need not be moved.
        let was = place.window.clone();
        let up = self.front(run, &was)?;
        if let Some(w) = self.desk.windows()?.into_iter().find(|w| w.id == was.id) {
            place.window = w;
        }
        if let (Some(line), true) = (&mut place.line, place.window.rect != was.rect) {
            // It was minimised, or moved: the control is elsewhere now.
            if let Some(n) = self.desk.node(&line.node)? {
                line.rect = n.rect;
            }
        }
        let point = match (&place.line, place.point) {
            (Some(l), _) => {
                let seen = l.rect.meet(&place.window.rect);
                let r = if seen.empty() { l.rect } else { seen };
                // Long rows and links are reached near their words.
                if r.w > 400 && matches!(l.role.as_str(), "row" | "list item" | "tree item" | "link") { (r.x + 60, r.y + r.h / 2) } else { r.center() }
            }
            (None, Some(p)) => p,
            _ => place.window.rect.center(),
        };
        // Beside the person it does not matter what lies over it.
        if !run.shared {
            return Ok(point);
        }
        if let Some(top) = self.window_at(&session, point.0, point.1)? {
            if top.id != place.window.id && top.pid != place.window.pid {
                if self.mine(&top) {
                    return Err("Meccha's own window or terminal lies over that place, and only the person answers it. Move the other window away from under it (window with x and y)".into());
                }
                let how = if up { "covers" } else { "is in front and covers" };
                return Err(format!("{} {how} that place: minimise or move it first", self.label(&session, &top)));
            }
        }
        Ok(point)
    }

    // ── What is done ───────────────────────────────────────────────────

    /// One step; what was done, in words.
    fn step(&mut self, run: &mut Run, step: &Value) -> Result<String> {
        run.pointer = None;
        self.acted = false;
        self.check(run)?;
        if let Some(done) = self.onward(run, step) {
            return done;
        }
        self.ways(run, step, &mut |hands, run| hands.once(run, step))
    }

    /// One step, one way.
    fn once(&mut self, run: &mut Run, step: &Value) -> Result<String> {
        let act = action(step);
        match act.as_str() {
            "click" | "double" | "right" => self.click(run, step, &act),
            "hover" => self.hover(run, step),
            "drag" => self.drag(run, step),
            "scroll" => self.scroll(run, step),
            "type" => self.type_text(run, step),
            "set" => self.set(run, step),
            "key" => self.key(run, step),
            "hold" => self.hold(run, step),
            "open" => self.open(run, step),
            "window" => self.window(run, step),
            "clipboard" => self.put(run, step),
            "batch" => Err("a batch cannot hold another batch".into()),
            "play" | "watch" => Err(format!("{act} is a call of its own")),
            "line" => lines::step(&word(step, "line").unwrap_or_default()).map(|_| String::new()),
            other => Err(format!("there is no action \"{other}\". There are: {}", ACTIONS.join(", "))),
        }
    }

    /// Once, or `times` one after another: each looks again at what it
    /// presses, and what comes up in between ends it.
    fn click(&mut self, run: &mut Run, step: &Value, act: &str) -> Result<String> {
        let many = num(step, "times").filter(|_| act == "click" && step.get("clicks").is_none()).unwrap_or(1.0).max(1.0) as u32;
        if many == 1 {
            return self.click_once(run, step, act);
        }
        let mut said = String::new();
        let there: HashSet<u64> = self.desk.windows()?.iter().map(|w| w.id).collect();
        while run.clicked < many {
            let before = run.clicked;
            said = self.click_once(run, step, act).map_err(|e| if before == 0 || matches!(e.as_str(), STOPPED | SHARED | AGAIN | MOVED) { e } else { format!("{e}. Before that it was clicked {before} times") })?;
            run.clicked += 1;
            if before == 0 && !self.heeded(run)? {
                run.clicked = 0;
                return Err(SHARED.into());
            }
            self.pause(run, 25)?;
            let new = self.desk.windows()?.into_iter().find(|w| !w.shell && w.pid != 0 && !there.contains(&w.id));
            if let Some(w) = new.filter(|_| run.clicked < many) {
                run.surprised = true;
                return Err(format!("{said} {} of {many} times, then {} \"{}\" came up", run.clicked, w.program, cap(&w.title, 60)));
            }
        }
        Ok(format!("{said} {many} times"))
    }

    fn click_once(&mut self, run: &mut Run, step: &Value, act: &str) -> Result<String> {
        let mut place = self.place(run, step, (&["target", "index", "element", "on"], "x", "y"), Want::Any)?.ok_or("click needs a target (an [index] or a description), or x and y")?;
        crate::mark("place");
        self.allowed(run, &place.window.clone(), step)?;
        crate::mark("allowed");
        let raw = step.get("action").and_then(Value::as_str).unwrap_or("");
        let button = match word(step, "button").as_deref() {
            Some("right") => Button::Right,
            Some("middle") => Button::Middle,
            _ if act == "right" => Button::Right,
            _ if raw == "middle_click" => Button::Middle,
            _ => Button::Left,
        };
        let times = match num(step, "clicks") {
            Some(n) => n.clamp(1.0, 3.0) as u8,
            None if raw == "triple_click" => 3,
            None if act == "double" || yes(step, "double") => 2,
            None => 1,
        };
        let with = match word(step, "with") {
            Some(k) => keys::sequence(&k)?.concat(),
            None => Vec::new(),
        };
        // Letters go to what was clicked, as far as that is a field.
        self.wrote = place.line.as_ref().filter(|l| matches!(l.role.as_str(), "text box" | "document" | "combo box")).map(|l| (place.window.id, l.node.clone()));
        let how = match (button, times) {
            (Button::Right, _) => "Right-clicked",
            (Button::Middle, _) => "Middle-clicked",
            (_, 2) => "Double-clicked",
            (_, 3) => "Triple-clicked",
            _ => "Clicked",
        };
        // It is known already that the window is not as the picture shows it.
        let known_to_go = self.goes_on(&place.window) || self.paces.get(&place.window.id).is_some_and(|p| p.shifted);
        if place.line.is_none() {
            // The thing that was at that place of the picture, wherever it is.
            if let Meant::Line(l) = self.means(run, step, &place.window.clone())? {
                (place.line, place.point) = (Some(*l), None);
            }
        }
        let Some(mut line) = place.line.clone() else {
            let (mut x, mut y) = self.reach(run, &mut place)?;
            let (mut what, mut known) = match self.lies_now(run, &place.window, x, y) {
                // It goes on, which nobody knew: then its rows are looked for.
                Err(e) if e == RESTLESS && !self.goes_on(&place.window) => {
                    self.found_going(&run.ask.session, step, &place.window);
                    return Err(MOVED.into());
                }
                found => found?,
            };
            let mut spot = None;
            if let Some(l) = what.as_ref().filter(|l| l.role != "document") {
                if self.gone_on(&run.ask.session, step, &place.window, l)? {
                    if known_to_go {
                        run.surprised = true;
                        return Err(format!("the window went on since the picture you saw: at that place is {} now. Nothing was pressed. Take the one you mean by its [index], or by a new picture", self.brief(l)));
                    }
                    self.found_going(&run.ask.session, step, &place.window);
                    return Err(MOVED.into());
                }
            } else if let Meant::Spot(s) = self.by_sight(run, step, &place.window.clone())? {
                place.point = Some(s.at);
                (x, y) = self.reach(run, &mut place)?;
                (what, known) = self.lies_now(run, &place.window, x, y)?;
                spot = Some(s);
            }
            if button == Button::Left {
                let at = match &what {
                    Some(l) if known.is_none() => At::Line(l),
                    _ => At::Point(x, y),
                };
                self.pressing_seen(run, &place.window, step, at, true, known)?;
            }
            self.glide(run, x, y, 6, 2)?;
            self.pause(run, if run.shared { 8 } else { 0 })?;
            let looked_up = self.aim_at(run, step, &place.window, (x, y), what.as_ref())?;
            // As it was found by its look, so it is looked at last.
            if let Some(s) = &spot {
                if !self.yet_seen(&place.window, s)? {
                    return Err(MOVED.into());
                }
            }
            let looked = Instant::now();
            self.click_here(run, button, times, &with)?;
            if let Some(s) = &spot {
                if !self.yet_seen(&place.window, s)? {
                    run.notes.push("right after it that line looks different or is elsewhere: look at what came of it".into());
                }
            }
            if let Some(l) = &what {
                self.needed(l, For::Mouse, looked.elapsed());
                self.took(run, l, Some((x, y)))?;
            } else if spot.is_none() && self.goes_on(&place.window) && self.is_there(&place.window, x, y, None) == Some(false) {
                run.notes.push("nothing was at that place right before, but the window goes on by itself and a control is there now: it may have got this. Look at what came of it".into());
            }
            return Ok(match what {
                Some(line) => format!("{how} {}", self.brief(&line)),
                None if looked_up => format!("{how} in {}, where no control has a name", place.window.program),
                None => format!("{how} in {}. What lies at that place could not be looked up, and no control there was named when the window was read: look at what came of it", place.window.program),
            });
        };
        let mut what = format!("{how} {}", self.brief(&line));
        if line.disabled {
            return Err(format!("{} is disabled: nothing was clicked", self.brief(&line)));
        }
        // A menu need not open for its entries to be known, and an open one
        // would take the person's keyboard.
        let menu = matches!(line.role.as_str(), "menu item" | "menu") && button == Button::Left && !run.shared;
        let grabs = menu && self.desk.grabs(&line.node)?;
        let folded = line.role == "menu item" && button == Button::Left && line.away && self.desk.unfold(&line.node)?;
        if folded || menu && (grabs || !line.away) {
            let shut = folded || self.desk.node(&line.node)?.map_or(grabs, |n| n.open == Some(false) || grabs && n.open.is_none());
            if shut {
                let lead = format!("{} > ", line.name);
                let view = self.look_far(run, &place.window, if grabs { READ_SHUT } else { READ_ALL })?;
                let inside = if grabs { self.inside(&place.window, &line.node) } else { HashSet::new() };
                let below: Vec<String> = view.lines.iter().chain(&view.away).filter(|l| matches!(l.role.as_str(), "menu item" | "menu") && (l.away && l.name.starts_with(&lead) || inside.contains(&l.node))).map(|l| Line { depth: 0, ..l.clone() }.show()).collect();
                if !below.is_empty() {
                    return Ok(format!("{} holds these entries; click one of them, the menu need not open:\n{}\n", self.brief(&line), below.join("\n")));
                }
                if folded {
                    return Err(format!("{} holds no entries now", self.brief(&line)));
                }
                // Its entries come only when it opens, and it stays open after
                // that: a short pause of theirs is not enough.
                if grabs {
                    if self.person()?.1.is_some_and(|i| i < LEFT) {
                        return Err(format!("{} was not opened: its entries could not be read while it is shut, and the person is using their keyboard or mouse, so what they type would go into it. Nothing was done. Its entries may be read by now: click it again in a moment, or go on elsewhere. If it must be open, \"by\":\"shared\" opens it in a pause of theirs", self.brief(&line)));
                    }
                    return Err(SHARED.into());
                }
            }
        }
        if button == Button::Left && !run.shared && self.desk.grabs(&line.node)? && self.desk.node(&line.node)?.is_some_and(|n| n.open != Some(true)) {
            return Err(format!("{} takes the person's keyboard while it is open, so it is not left open: choose with {{\"action\":\"set\",\"target\":\"{}\",\"value\":\"the entry\"}}; a value it does not have tells which there are", self.brief(&line), cap(&squash(&line.name), 60)));
        }
        // The control does it by itself where it can: no aim, nothing in the way.
        if button == Button::Left && times == 1 && with.is_empty() && word(step, "by").is_none() {
            let row = matches!(line.role.as_str(), "row" | "list item" | "tree item" | "tab" | "radio button");
            let order: &[Can] = if row { &[Can::Select, Can::Press, Can::Toggle, Can::Open] } else { &[Can::Press, Can::Toggle, Can::Select, Can::Open] };
            let node = self.desk.node(&line.node)?;
            let can = node.as_ref().and_then(|n| order.iter().find(|c| n.can(**c)).copied());
            if let (Some(can), Some(n)) = (can, node.as_ref()) {
                self.front(run, &place.window)?;
                let act = match can {
                    Can::Press => Act::Press,
                    Can::Toggle => Act::Toggle,
                    Can::Select => Act::Select,
                    _ => Act::Open(n.open != Some(true)),
                };
                let was = if act == Act::Select && n.selected == Some(false) {
                    let all = self.desk.windows()?;
                    self.window_picture(&place.window, &all).ok().map(|p| p.0)
                } else {
                    None
                };
                self.pressing(run, &place.window, step, At::Line(&line), true)?;
                if act == Act::Press && !run.shared && !self.desk.sure() {
                    self.before(run, "press", true);
                }
                self.aim(run, &place.window, &mut line, if act == Act::Press { For::Press } else { For::Change })?;
                (what, place.line) = (format!("{how} {}", self.brief(&line)), Some(line.clone()));
                if !n.rect.empty() {
                    // Before it happens: a film shows first where.
                    let (x, y) = n.rect.center();
                    run.watch.at(run.window, x, y, false);
                }
                let looked = Instant::now();
                let done = self.tell(&line.node, &act)?;
                self.needed(&line, For::Press, looked.elapsed());
                if !done {
                    (run.unsure, run.was) = (None, None);
                } else {
                    if !n.rect.empty() {
                        let (x, y) = n.rect.center();
                        self.point(run, x, y);
                        run.watch.at(run.window, x, y, true);
                    }
                    let done = match &was {
                        Some(was) => self.selected(run, &line.node, &place.window, was)?,
                        None => true,
                    };
                    if done {
                        self.took(run, &line, None)?;
                        return Ok(what);
                    }
                }
            }
        }
        if button == Button::Left {
            self.pressing(run, &place.window, step, At::Line(&line), true)?;
        }
        self.click_on(run, &mut place, &line, button, times, &with)?;
        Ok(what)
    }

    /// Whether being told to select it did something: it is selected, it is
    /// gone, or the window looks different. Some say yes and do nothing.
    fn selected(&mut self, run: &mut Run, id: &str, w: &Window, was: &Picture) -> Result<bool> {
        let end = Instant::now() + Duration::from_millis(300);
        loop {
            if self.desk.node(id)?.is_none_or(|n| n.selected != Some(false)) {
                return Ok(true);
            }
            let all = self.desk.windows()?;
            if self.window_picture(w, &all).map_or(true, |p| p.0.differs(was)) {
                return Ok(true);
            }
            if Instant::now() >= end {
                return Ok(false);
            }
            self.pause(run, 20)?;
        }
    }

    fn brief(&self, line: &Line) -> String {
        let index = line.index.map(|i| format!("[{i}] ")).unwrap_or_default();
        // Which of several: the one of this row.
        let with = line.with.first().filter(|_| line.alike).map(|w| format!(" ({})", cap(w, 60))).unwrap_or_default();
        if line.name.is_empty() { format!("{index}{}{with}", line.role) } else { format!("{index}{} \"{}\"{with}", line.role, cap(&line.name, 60)) }
    }

    fn hover(&mut self, run: &mut Run, step: &Value) -> Result<String> {
        let mut place = self.place(run, step, (&["target", "index", "element", "on"], "x", "y"), Want::Any)?.ok_or("hover needs a target, or x and y")?;
        self.allowed(run, &place.window.clone(), step)?;
        let (x, y) = self.reach(run, &mut place)?;
        self.glide(run, x, y, 8, 4)?;
        // Nothing need come of it.
        (run.unsure, run.was) = (None, None);
        // Tooltips and menus come after a moment.
        self.pause(run, (num(step, "seconds").unwrap_or(0.5) * 1_000.0).max(0.0) as u64)?;
        Ok(match &place.line {
            Some(l) => format!("Pointed at {}", self.brief(l)),
            None => format!("Moved the pointer in {}", place.window.program),
        })
    }

    fn scroll(&mut self, run: &mut Run, step: &Value) -> Result<String> {
        let session = run.ask.session.clone();
        let mut place = match self.place(run, step, (&["target", "index", "element", "on"], "x", "y"), Want::Any)? {
            Some(p) => p,
            None => Place { window: if let Some(w) = get(step, &["window"]) { self.named(&session, w)? } else { self.current(&session)? }, line: None, point: None },
        };
        self.allowed(run, &place.window.clone(), step)?;
        let direction = word(step, "direction").unwrap_or_else(|| "down".into()).to_lowercase();
        if let (Some(line), "into view" | "here" | "to") = (&place.line, direction.as_str()) {
            self.tell(&line.node, &Act::Show)?;
            return Ok(format!("Brought {} into view", self.brief(line)));
        }
        let amount = num(step, "amount").or_else(|| num(step, "steps")).unwrap_or(3.0).abs().max(1.0) as i32;
        let (down, right) = match direction.as_str() {
            "up" => (-1, 0),
            "left" => (0, -1),
            "right" => (0, 1),
            "top" | "start" => (-1, 0),
            _ => (1, 0),
        };
        let amount = if matches!(direction.as_str(), "top" | "bottom" | "start" | "end") { 200 } else { amount };
        let (x, y) = self.reach(run, &mut place)?;
        let before = self.glance(&place.window);
        // What scrolls does it by itself where it can.
        let holder = match &place.line {
            Some(l) => Some(l.node.clone()),
            None => self.look(&session, &place.window)?.lines.iter().rev().find(|l| l.rect.holds(x, y)).map(|l| l.node.clone()),
        };
        if let Some(id) = holder.filter(|_| !run.shared) {
            if self.tell(&id, &Act::Scroll { down: down * amount, right: right * amount })? {
                self.point(run, x, y);
                self.pause(run, 60)?;
                if differing(&before, &self.glance(&place.window)) > 0 {
                    return Ok(format!("Scrolled {direction} in {}", place.line.as_ref().map_or_else(|| place.window.program.clone(), |l| self.brief(l))));
                }
            }
        }
        self.glide(run, x, y, 4, 2)?;
        let mut left = amount;
        while left > 0 {
            let some = left.min(if amount > 50 { 10 } else { 2 });
            self.send(run, &[Step::Wheel { down: down * some, right: right * some }])?;
            left -= some;
            self.pause(run, 12)?;
        }
        self.pause(run, 120)?;
        if differing(&before, &self.glance(&place.window)) == 0 {
            run.notes.push("nothing moved: it is at its end, or this part does not scroll".into());
        }
        Ok(format!("Scrolled {direction} in {}", place.line.as_ref().map_or_else(|| place.window.program.clone(), |l| self.brief(l))))
    }

    /// Have the keys go to a control: beside the person they are handed to it,
    /// else it gets the keyboard.
    fn enter(&mut self, run: &mut Run, place: &mut Place) -> Result<()> {
        let Some(line) = place.line.clone() else {
            let (x, y) = self.reach(run, place)?;
            return self.click_at(run, x, y, Button::Left, 1, &[]);
        };
        if line.disabled {
            return Err(format!("{} is disabled: nothing was typed", self.brief(&line)));
        }
        if line.role == "password box" || self.desk.node(&line.node)?.is_some_and(|n| n.secret) {
            return Err(SECRET.replace("the keyboard is in", "this is"));
        }
        self.front(run, &place.window)?;
        if !line.rect.empty() {
            let (x, y) = line.rect.center();
            self.point(run, x, y);
        }
        if !run.shared {
            self.wrote = Some((place.window.id, line.node.clone()));
            run.field = Some(line.node);
            return Ok(());
        }
        if self.tell(&line.node, &Act::Focus)? {
            self.pause(run, 30)?;
            if self.desk.node(&line.node)?.is_some_and(|n| n.focused) {
                return Ok(());
            }
        }
        let (x, y) = self.reach(run, place)?;
        self.click_at(run, x, y, Button::Left, 1, &[])?;
        self.pause(run, 50)
    }

    fn type_text(&mut self, run: &mut Run, step: &Value) -> Result<String> {
        let session = run.ask.session.clone();
        let text = get(step, &["text", "value"]).map(text_of).filter(|t| !t.is_empty()).ok_or("type needs text")?;
        let place = self.place(run, step, (&["target", "index", "element", "into", "on"], "x", "y"), Want::Field)?;
        let window = match (&place, get(step, &["window"])) {
            (Some(p), _) => p.window.clone(),
            (None, Some(w)) => self.named(&session, w)?,
            (None, None) => self.current(&session)?,
        };
        let step_said = json!({"action": "type", "text": text});
        self.allowed(run, &window, &step_said)?;
        let clear = yes(step, "clear") || yes(step, "replace");
        let (mut into, mut over) = (String::new(), false);
        let mut meant = place.as_ref().and_then(|p| p.line.clone());
        if let Some(mut p) = place {
            self.enter(run, &mut p)?;
            into = p.line.as_ref().map(|l| format!(" into {}", self.brief(l))).unwrap_or_default();
        } else if !self.front(run, &window)? {
            return Err(format!("{} could not be brought to the front: nothing was typed", self.label(&session, &window)));
        } else if let Some(id) = self.left_off(run, &window)? {
            // Only over what is marked: where else the letters belong, the
            // field alone knows.
            over = !clear && self.tell(&id, &Act::Write(text.clone()))?;
            if over || clear {
                run.field = Some(id);
            }
        }
        if run.shared {
            self.keyboard()?;
        }
        if let Some(l) = &mut meant {
            let was = l.node.clone();
            self.aim(run, &window, l, For::Change)?;
            if l.node != was {
                // The field of that row is another one now.
                if run.shared || run.field.as_ref() != Some(&was) {
                    return Err(MOVED.into());
                }
                (run.field, self.wrote) = (Some(l.node.clone()), Some((window.id, l.node.clone())));
                into = format!(" into {}", self.brief(l));
            }
        }
        let named = meant.as_ref().map(|l| l.node.clone());
        if !over && !self.filled(run, &text, clear)? {
            self.aimed(run)?;
            if clear {
                let field = if run.shared { self.held(run, named.as_deref())? } else { run.field.clone() };
                self.emptied(run, field.as_deref())?;
            }
            if yes(step, "paste") && run.shared {
                self.paste(run, &text)?;
            } else {
                if let Some(key) = press::typed(&text) {
                    let field = run.field.clone().or_else(|| named.clone());
                    self.pressing(run, &window, step, At::Keys(&key, field.as_deref()), true)?;
                }
                self.write(run, &window, &text)?;
            }
        }
        // Read back: a field that drops or changes letters is told of.
        self.pause(run, 30)?;
        if let Some(l) = meant.as_ref().filter(|l| l.alike) {
            if self.stands(l)?.is_none() {
                run.notes.push(format!("the window went on while this was typed: check that it stands in {}", self.brief(l)));
            }
        }
        let now = match run.field.clone() {
            Some(id) => self.desk.node(&id)?,
            None if run.shared => self.desk.focus()?.node,
            None => None,
        };
        let mut shows = false;
        if let Some(n) = now.filter(|n| n.role == "text box" || n.role == "combo box" || n.role == "document") {
            let last = text.trim_end().lines().last().unwrap_or("").trim().to_string();
            if let Some(v) = n.value.as_ref().filter(|v| !last.is_empty() && v.len() < 100_000) {
                shows = squash(v).contains(&squash(&last));
                if !shows && run.unsure.is_none() {
                    let mut end: Vec<char> = v.chars().rev().take(80).collect();
                    end.reverse();
                    run.notes.push(format!("the field does not show what was typed; it now reads \"{}\"", end.iter().collect::<String>()));
                }
            }
        }
        if yes(step, "enter") || yes(step, "submit") {
            // The text is in: only the key may have to go another way.
            if !shows && !self.heeded(run)? {
                return Err(SHARED.into());
            }
            let field = run.field.clone();
            self.ways(run, &json!({"action": "key"}), &mut |hands, run| {
                run.field = field.clone();
                hands.aimed(run)?;
                if run.shared {
                    hands.front(run, &window)?;
                    if let Some(id) = &field {
                        hands.desk.act(id, &Act::Focus)?;
                    }
                    hands.keyboard()?;
                }
                hands.pressing(run, &window, step, At::Keys(&["enter".to_string()], field.as_deref().or(named.as_deref())), true)?;
                hands.press(run, &["enter".into()], 8).map(|()| String::new())
            })?;
        }
        Ok(format!("Typed \"{}\"{}", cap(&squash(&text), 60), if into.is_empty() { format!(" in {}", window.program) } else { into }))
    }

    /// The field that was last worked in there, where letters without a name go
    /// when the window itself takes none.
    fn left_off(&mut self, run: &mut Run, w: &Window) -> Result<Option<String>> {
        let Some((_, id)) = self.wrote.clone().filter(|(at, _)| *at == w.id && !run.shared) else { return Ok(None) };
        if self.desk.takes(w.id, Some(&id), &Step::Text { text: String::new() })? != Sent::No {
            return Ok(None);
        }
        // Unless the window itself says that something else has its keyboard.
        if self.desk.tree(w.id, MOST)?.nodes.iter().any(|n| n.focused && n.id != id && n.role != "window") {
            return Ok(None);
        }
        Ok(self.desk.node(&id)?.filter(|n| !n.secret && !n.disabled).map(|_| id))
    }

    /// "Select all" for a field that keys do not reach: it does it itself.
    fn marked(&mut self, run: &mut Run, all: &[Vec<String>]) -> Result<bool> {
        let Some(id) = run.field.clone().filter(|_| !run.shared) else { return Ok(false) };
        let key = if self.desk.kind() == "macOS" { "win" } else { "ctrl" };
        if !matches!(all, [combo] if combo.len() == 2 && combo[0] == key && combo[1] == "a") {
            return Ok(false);
        }
        Ok(self.desk.takes(run.window, Some(&id), &Step::Press { key: "a".into() })? == Sent::No && self.tell(&id, &Act::Mark)?)
    }

    /// A field that is only drawn takes keys once a click put the program's own
    /// keyboard there.
    fn aimed(&mut self, run: &mut Run) -> Result<()> {
        let Some(id) = run.field.clone().filter(|_| !run.shared) else { return Ok(()) };
        if self.desk.takes(run.window, Some(&id), &Step::Text { text: String::new() })? == Sent::No {
            let rect = self.desk.node(&id)?.map(|n| n.rect).filter(|r| !r.empty()).ok_or(SHARED)?;
            let (x, y) = rect.center();
            self.click_at(run, x, y, Button::Left, 1, &[])?;
            self.pause(run, 40)?;
        } else {
            let _ = self.desk.ready(run.window, &id);
        }
        Ok(())
    }

    /// Put text into a field through the field itself, where that is surer
    /// than handing it letters. Whether it is in.
    fn filled(&mut self, run: &mut Run, text: &str, clear: bool) -> Result<bool> {
        let Some(id) = run.field.clone().filter(|_| !run.shared) else { return Ok(false) };
        if self.desk.takes(run.window, Some(&id), &Step::Text { text: String::new() })? == Sent::Yes {
            return Ok(false);
        }
        let Some(node) = self.desk.node(&id)?.filter(|n| n.can(Can::Set) && !n.fixed && !n.disabled) else { return Ok(false) };
        if !clear && self.tell(&id, &Act::Write(text.into()))? {
            for _ in 0..10 {
                if self.desk.node(&id)?.and_then(|n| n.value).is_some_and(|v| squash(&v).contains(&squash(text))) {
                    return Ok(true);
                }
                self.pause(run, 30)?;
            }
            return Ok(false);
        }
        let whole = if clear { text.to_string() } else { node.value.unwrap_or_default() + text };
        if !self.tell(&id, &Act::Set(whole.clone()))? {
            return Ok(false);
        }
        for _ in 0..10 {
            if self.desk.node(&id)?.and_then(|n| n.value).is_some_and(|v| squash(&v) == squash(&whole)) {
                return Ok(true);
            }
            self.pause(run, 30)?;
        }
        Ok(false)
    }

    /// The control that has the real keyboard. Some programs say so a moment
    /// after a click only, and some of several: then it is the one meant.
    fn held(&mut self, run: &mut Run, named: Option<&str>) -> Result<Option<String>> {
        let end = Instant::now() + Duration::from_millis(400);
        loop {
            let node = self.keyboard()?.node.map(|n| n.id);
            if let Some(id) = named {
                if self.desk.node(id)?.is_some_and(|n| n.focused) {
                    return Ok(named.map(str::to_string));
                }
            }
            if node.is_some() || Instant::now() >= end {
                return Ok(node);
            }
            self.pause(run, 30)?;
        }
    }

    /// Take everything out of the field: by itself, or with the keyboard. Not
    /// every program marks all with the same keys, so it is looked whether it
    /// is empty.
    fn emptied(&mut self, run: &mut Run, node: Option<&str>) -> Result<()> {
        // Marking all and deleting it may only ever hit a field: elsewhere it
        // takes files, mails or a whole drawing.
        let Some(had) = node.map(|id| self.desk.node(id)).transpose()?.flatten().filter(|n| ["text box", "combo box", "document", "spinner", "cell"].contains(&n.role.as_str())) else {
            return Err("clear needs a text field, and none that can be read has the keyboard: nothing was deleted. Name the field with target, or look first and mark the text yourself (key ctrl+a)".into());
        };
        let had = squash(had.value.as_deref().unwrap_or(""));
        // Some programs say what is in it now a moment later.
        let left = |hands: &mut Self, run: &mut Run, wait: u64| -> Result<bool> {
            let Some(id) = node else { return Ok(false) };
            let end = Instant::now() + Duration::from_millis(wait);
            while hands.desk.node(id)?.and_then(|n| n.value).is_some_and(|v| !v.trim().is_empty()) {
                if Instant::now() >= end {
                    return Ok(true);
                }
                hands.pause(run, 20)?;
            }
            Ok(false)
        };
        if let Some(id) = node {
            if !left(self, run, 0)? || self.tell(id, &Act::Set(String::new()))? && !left(self, run, 150)? {
                return Ok(());
            }
        }
        let mac = self.desk.kind() == "macOS";
        let ways: [&[&[&str]]; 2] = if mac { [&[&["win", "a"]], &[&["win", "up"], &["win", "shift", "down"]]] } else { [&[&["ctrl", "a"]], &[&["ctrl", "home"], &["ctrl", "shift", "end"]]] };
        for marks in ways {
            for combo in marks {
                self.press(run, &combo.iter().map(|k| k.to_string()).collect::<Vec<_>>(), 5)?;
            }
            self.press(run, &["delete".into()], 5)?;
            if !left(self, run, 400)? {
                return Ok(());
            }
        }
        // What an empty field says of itself ("Search") is no text of its own.
        let still = node.map(|id| self.desk.node(id)).transpose()?.flatten().and_then(|n| n.value).map(|v| squash(&v)).unwrap_or_default();
        if !still.is_empty() && had.contains(&still) {
            return Err(format!("the field could not be emptied, so nothing was typed: it still reads \"{}\"", cap(&still, 80)));
        }
        Ok(())
    }

    fn paste(&mut self, run: &mut Run, text: &str) -> Result<()> {
        let had = self.desk.clipboard().ok();
        self.desk.set_clipboard(text)?;
        let key = if self.desk.kind() == "macOS" { "win" } else { "ctrl" };
        let done = self.press(run, &[key.into(), "v".into()], 20);
        // The program fetches it only now.
        std::thread::sleep(Duration::from_millis(250));
        if let Some(had) = had {
            let _ = self.desk.set_clipboard(&had);
        }
        done
    }

    fn set(&mut self, run: &mut Run, step: &Value) -> Result<String> {
        if let Some(fields) = step.get("fields").and_then(Value::as_object) {
            let mut done = Vec::new();
            for (name, value) in fields {
                let mut one = Map::new();
                one.insert("target".into(), json!(name));
                one.insert("value".into(), value.clone());
                if let Some(w) = step.get("window") {
                    one.insert("window".into(), w.clone());
                }
                match self.set_one(run, &Value::Object(one)) {
                    Ok(said) => done.push(said),
                    Err(e) if done.is_empty() || e == SHARED || e == AGAIN || e == MOVED => return Err(e),
                    Err(e) => return Err(format!("\"{name}\": {e}. Before that: {}", done.join("; "))),
                }
            }
            if done.is_empty() {
                return Err("fields is empty: {\"fields\":{\"Name\":\"Ada\",\"Wrap lines\":true}}".into());
            }
            return Ok(done.join("; "));
        }
        self.set_one(run, step)
    }

    fn set_one(&mut self, run: &mut Run, step: &Value) -> Result<String> {
        let value = get(step, &["value", "text", "option", "checked", "to"]).cloned().ok_or("set needs a value")?;
        let mut place = self.place(run, step, (&["target", "index", "element", "on"], "x", "y"), Want::Set)?.ok_or("set needs a target: an [index] or a description")?;
        self.allowed(run, &place.window.clone(), step)?;
        let mut line = place.line.clone().ok_or("set needs a control: use its [index] or a description, or click the place and type")?;
        let mut brief = self.brief(&line);
        let node = self.desk.node(&line.node)?.ok_or_else(|| format!("{brief} is gone"))?;
        if node.disabled {
            return Err(format!("{brief} is disabled: nothing was changed"));
        }
        if node.secret {
            return Err(SECRET.replace("the keyboard is in", "this is"));
        }
        if !node.rect.empty() {
            let (x, y) = node.rect.center();
            self.point(run, x, y);
        }
        let text = text_of(&value);
        if line.role != "combo box" {
            self.pressing(run, &place.window, step, At::Line(&line), true)?;
        }
        let was = line.node.clone();
        self.aim(run, &place.window, &mut line, For::Change)?;
        if line.node != was {
            (brief, place.line) = (self.brief(&line), Some(line.clone()));
        }
        // On or off.
        if node.checked.is_some() || node.can(Can::Toggle) {
            let want = on_off(&value).ok_or_else(|| format!("{brief} is on or off: set it to true or false"))?;
            let word = if want { "checked" } else { "not checked" };
            // One with three states may need two steps.
            for turn in 0..4 {
                let now = self.desk.node(&line.node)?.ok_or_else(|| format!("{brief} is gone"))?;
                if now.checked == Some(want) && !now.mixed {
                    self.took(run, &line, None)?;
                    return Ok(format!("{brief} is {word}"));
                }
                if turn == 3 {
                    break;
                }
                let act = if now.can(Can::Toggle) { Act::Toggle } else if now.can(Can::Select) { Act::Select } else { Act::Press };
                if !self.tell(&line.node, &act)? {
                    let (x, y) = self.reach(run, &mut place)?;
                    self.click_at(run, x, y, Button::Left, 1, &[])?;
                }
                // A slow program shows it only after a while. Done again before
                // that, it would be turned back.
                let end = Instant::now() + Duration::from_millis(2_000);
                loop {
                    self.pause(run, 80)?;
                    let is = self.desk.node(&line.node)?.ok_or_else(|| format!("{brief} is gone"))?;
                    if (is.checked, is.mixed) != (now.checked, now.mixed) {
                        break;
                    }
                    if Instant::now() >= end {
                        return Err(format!("{brief} was pressed once, and it is not known whether it changed: after 2 s it does not say that it is {word}. Its program may be slow, and a second press could turn it back: look with state in a moment before you do it again"));
                    }
                }
            }
            return Err(format!("{brief} does not stay {word}"));
        }
        let got = |hands: &mut Self| -> Result<Option<String>> { Ok(hands.desk.node(&line.node)?.and_then(|n| n.value)) };
        // Whether the program holds it now, not only shows it; none where
        // nobody can tell.
        let held = |n: &Node| match (n.number.zip(amount(&text)), &n.value) {
            (Some((now, want)), _) => Some((now - want).abs() < 1e-6),
            (None, Some(v)) => Some(alike(v, &text)),
            _ => None,
        };
        let same = |v: &Option<String>| v.as_ref().is_some_and(|v| squash(v) == squash(&text) || v.trim().parse::<f64>().ok().zip(text.trim().parse::<f64>().ok()).is_some_and(|(a, b)| (a - b).abs() < 1e-6));
        // One of several.
        if node.role == "combo box" && (node.can(Can::Open) || !node.can(Can::Set)) {
            if same(&node.value) {
                return Ok(format!("{brief} is \"{}\"", cap(&text, 60)));
            }
            self.pressing(run, &place.window, step, At::Words(&text), true)?;
            // The list need not be opened where it takes a choice by itself.
            if self.tell(&line.node, &Act::Set(text.clone()))? {
                self.pause(run, 40)?;
                if same(&got(self)?) {
                    self.took(run, &line, None)?;
                    return Ok(format!("Chose \"{}\" in {brief}", cap(&text, 60)));
                }
            }
            match self.choose(run, &mut place, &text) {
                Err(why) if why == SHARED || why == AGAIN || why == MOVED => return Err(why),
                Ok(()) => {
                    self.took(run, &line, None)?;
                    return Ok(format!("Chose \"{}\" in {brief}", cap(&text, 60)));
                }
                Err(why) if node.fixed || !node.can(Can::Set) => return Err(why),
                Err(_) => {}
            }
        }
        if node.fixed {
            return Err(format!("{brief} is read-only: nothing was changed"));
        }
        // Programs read numbers with a point.
        let put = node.number.and(amount(&text)).map_or_else(|| text.clone(), |n| n.to_string());
        if node.can(Can::Set) && self.tell(&line.node, &Act::Set(put))? {
            self.pause(run, 40)?;
            let now = self.desk.node(&line.node)?;
            let took = now.as_ref().and_then(&held);
            if took != Some(false) {
                match now.filter(|n| took.is_some() && n.number.is_none() && !same(&n.value)) {
                    Some(n) => run.notes.push(format!("{brief} now reads \"{}\"", cap(&squash(n.value.as_deref().unwrap_or_default()), 100))),
                    None if took.is_none() => run.notes.push(UNREAD.into()),
                    None => {}
                }
                self.took(run, &line, None)?;
                return Ok(format!("Set {brief} to \"{}\"", cap(&squash(&text), 60)));
            }
        }
        // As a person does it: into the field, everything out, the new text in.
        self.enter(run, &mut place)?;
        if run.shared {
            self.keyboard()?;
        }
        self.aimed(run)?;
        self.emptied(run, Some(&line.node))?;
        if text.contains('\n') {
            self.pressing(run, &place.window, step, At::Keys(&["enter".to_string()], Some(&line.node)), true)?;
        }
        if !text.is_empty() {
            self.write(run, &place.window.clone(), &text)?;
        }
        self.pause(run, 60)?;
        let mut now = self.desk.node(&line.node)?;
        // Some take a number over only when the field is left.
        if now.as_ref().is_some_and(|n| n.number.is_some() && held(n) == Some(false)) {
            self.press(run, &["tab".into()], 5)?;
            self.pause(run, 60)?;
            now = self.desk.node(&line.node)?;
        }
        match now.as_ref().map(|n| (held(n), n)) {
            Some((Some(false), n)) if line.role != "document" => {
                // It may take letters only from the real keyboard.
                if !run.shared && !self.heeded(run)? {
                    return Err(SHARED.into());
                }
                let holds = n.number.map_or_else(|| cap(&squash(n.value.as_deref().unwrap_or_default()), 100), |v| v.to_string());
                let takes = n.range.filter(|(l, h)| h > l).map(|(l, h)| format!(" It takes {l} to {h}.")).unwrap_or_default();
                return Err(format!("{brief} did not take over \"{}\": it still holds \"{holds}\".{takes}", cap(&squash(&text), 60)));
            }
            Some((Some(_), n)) if n.number.is_none() && !same(&n.value) => run.notes.push(format!("{brief} now reads \"{}\"", cap(&squash(n.value.as_deref().unwrap_or_default()), 100))),
            Some((None, _)) => run.notes.push(UNREAD.into()),
            _ => {}
        }
        self.took(run, &line, None)?;
        Ok(format!("Typed \"{}\" into {brief}", cap(&squash(&text), 60)))
    }

    /// Open a list and take the entry that is called so.
    fn choose(&mut self, run: &mut Run, place: &mut Place, text: &str) -> Result<()> {
        let mut left = false;
        let done = self.choose_from(run, place, text, &mut left);
        if left {
            // It does not stay open, however this ended.
            if let (Err(_), Some(line)) = (&done, &place.line) {
                let _ = self.desk.act(&line.node, &Act::Open(false));
            }
            self.desk.leave_keys(None)?;
        }
        done
    }

    /// `left`: what the person types goes to their own window meanwhile.
    fn choose_from(&mut self, run: &mut Run, place: &mut Place, text: &str, left: &mut bool) -> Result<()> {
        let session = run.ask.session.clone();
        let line = place.line.clone().unwrap_or_default();
        // Some have what is chosen as their name.
        let shows = |hands: &mut Self| -> Result<(String, bool)> {
            let Some(n) = hands.desk.node(&line.node)? else { return Ok(Default::default()) };
            let value = squash(&n.value.unwrap_or_default().replace('\u{fffc}', ""));
            Ok(if value.is_empty() { (squash(&n.name), true) } else { (value, false) })
        };
        let (mut had, named) = shows(self)?;
        // Entries of other lists are none of this one's, whatever their name.
        let open = self.desk.node(&line.node)?.is_some_and(|n| n.open == Some(true));
        let grabs = !run.shared && self.desk.grabs(&line.node)?;
        let before = if open { View::default() } else { self.look_far(run, &place.window, if grabs { READ_SHUT } else { READ_ALL })? };
        // One out of view may have been there all along, in another list.
        let unread = before.rest > 0;
        // Where an open list would take the person's keys and its entries are
        // known while it is shut, it is chosen from without opening it.
        if grabs && !open {
            let inside = self.inside(&place.window, &line.node);
            let options: Vec<&Line> = before.lines.iter().chain(&before.away).filter(|l| entry(l) && inside.contains(&l.node)).collect();
            if let Some(hit) = called(&options, text) {
                if squash(&hit.name).to_lowercase() != squash(text).to_lowercase() {
                    self.pressing(run, &place.window, &Value::Null, At::Words(&hit.name), false)?;
                }
                let press = self.desk.node(&hit.node)?.is_some_and(|n| n.can(Can::Press));
                if self.tell(&hit.node, &if press { Act::Press } else { Act::Select })? {
                    let end = Instant::now() + Duration::from_millis(300);
                    while Instant::now() < end {
                        self.pause(run, 30)?;
                        if shows(self)?.0 == squash(&hit.name) {
                            return Ok(());
                        }
                    }
                }
            }
        }
        let (seen, hidden): (HashSet<String>, HashSet<String>) = (before.lines.into_iter().map(|l| l.node).collect(), before.away.into_iter().map(|l| l.node).collect());
        self.front(run, &place.window)?;
        if grabs {
            *left = self.desk.leave_keys(Some(place.window.id))?;
        }
        if grabs && !*left {
            self.lull(run, &format!("{} takes the keyboard for a moment to be chosen from", self.brief(&line)))?;
        }
        // Without the keyboard in it an opened list takes no choice. One that
        // does not take it when asked gets it with a click.
        let has_keys = !run.shared || self.tell(&line.node, &Act::Focus)?;
        if !has_keys || !self.tell(&line.node, &Act::Open(true))? {
            let (x, y) = self.reach(run, place)?;
            self.click_at(run, x, y, Button::Left, 1, &[])?;
        }
        let (mut end, mut read) = (Instant::now() + Duration::from_millis(1_500), false);
        let want = squash(text).to_lowercase();
        let nothing = Value::Null;
        loop {
            self.pause(run, 80)?;
            let view = self.look(&session, &place.window)?;
            let inside = self.inside(&place.window, &line.node);
            let came = |l: &Line| inside.contains(&l.node) || !seen.contains(&l.node) && !(l.away && (unread || hidden.contains(&l.node)));
            let options: Vec<&Line> = view.lines.iter().chain(&view.away).filter(|l| entry(l) && l.node != line.node && came(l)).collect();
            // A long list, not all of it read: one that fits better may come.
            if view.rest > 0 && !options.is_empty() && !options.iter().any(|o| squash(&o.name).to_lowercase() == want) && !std::mem::replace(&mut read, true) {
                let began = Instant::now();
                self.finish(run, &place.window, READ_ALL);
                end += began.elapsed();
                continue;
            }
            if let Some(hit) = called(&options, text) {
                if named && !options.iter().any(|o| squash(&o.name) == had) {
                    had.clear();
                }
                if squash(&hit.name).to_lowercase() != squash(text).to_lowercase() {
                    self.pressing(run, &place.window, &nothing, At::Words(&hit.name), false)?;
                }
                let can = self.desk.node(&hit.node)?;
                let mut done = false;
                // Some that can do neither by their word can be chosen all the same.
                if can.as_ref().is_none_or(|n| n.can(Can::Select) || !n.can(Can::Press)) {
                    done = self.tell(&hit.node, &Act::Select)?;
                }
                if !done && can.as_ref().is_some_and(|n| n.can(Can::Press)) {
                    done = self.tell(&hit.node, &Act::Press)?;
                }
                // What is seen may be a mere picture of what the list holds.
                if !done {
                    done = self.tell(&line.node, &Act::Set(hit.name.clone()))?;
                }
                if !done {
                    let mut at = Place { window: place.window.clone(), line: Some(hit.clone()), point: None };
                    let (x, y) = self.reach(run, &mut at)?;
                    self.click_at(run, x, y, Button::Left, 1, &[])?;
                }
                self.pause(run, 60)?;
                // Some lists stay open until they are told.
                for close in 0..3 {
                    if self.desk.node(&line.node)?.is_none_or(|n| n.open != Some(true)) {
                        // Some say yes to a choice and keep what they had: they
                        // take its name from the keyboard.
                        // Others show it only when they are done closing.
                        let end = Instant::now() + Duration::from_millis(if *left { 1_000 } else { 250 });
                        let mut now = shows(self)?.0;
                        while now == had && squash(&hit.name) != had && Instant::now() < end {
                            self.pause(run, 30)?;
                            now = shows(self)?.0;
                        }
                        let another = |now: &str| !now.is_empty() && now != squash(&hit.name) && options.iter().any(|o| squash(&o.name) == now);
                        if now == squash(&hit.name) || self.desk.node(&hit.node)?.is_some_and(|n| n.selected == Some(true)) {
                            return Ok(());
                        }
                        if (had.is_empty() || now != had) && !another(&now) {
                            run.notes.push(UNREAD.into());
                            return Ok(());
                        }
                        run.field = Some(line.node.clone());
                        if !has_keys || !self.tell(&line.node, &Act::Open(true))? {
                            let (x, y) = self.reach(run, place)?;
                            self.click_at(run, x, y, Button::Left, 1, &[])?;
                        }
                        self.pause(run, 80)?;
                        self.send(run, &[Step::Text { text: hit.name.clone() }])?;
                        self.press(run, &["enter".into()], 5)?;
                        self.pause(run, 100)?;
                        let now = shows(self)?.0;
                        if now == squash(&hit.name) || now != had && !another(&now) {
                            return Ok(());
                        }
                        return Err(if run.shared { format!("{} holds \"{now}\": \"{}\" was not chosen", self.brief(&line), cap(&hit.name, 60)) } else { SHARED.into() });
                    }
                    if close == 1 && !self.tell(&line.node, &Act::Open(false))? {
                        self.press(run, &["enter".into()], 5)?;
                    }
                    self.pause(run, 80)?;
                }
                return Err(format!("{} stayed open: nothing was chosen", self.brief(&line)));
            }
            if Instant::now() > end {
                let names: Vec<String> = options.iter().take(40).map(|l| format!("\"{}\"", cap(&l.name, 40))).collect();
                let _ = self.tell(&line.node, &Act::Open(false));
                // It shows its entries to nobody, but goes to the one whose
                // name is typed, as a web page's lists do.
                if names.len() < 2 && self.tell(&line.node, &Act::Focus)? {
                    self.pause(run, 60)?;
                    if self.desk.node(&line.node)?.is_some_and(|n| n.focused && n.open != Some(true)) {
                        run.field = Some(line.node.clone());
                        self.send(run, &[Step::Text { text: text.into() }])?;
                        let end = Instant::now() + Duration::from_millis(500);
                        let mut now = shows(self)?.0;
                        while now.to_lowercase() != want && Instant::now() < end {
                            self.pause(run, 40)?;
                            now = shows(self)?.0;
                        }
                        if now.to_lowercase() == want {
                            return Ok(());
                        }
                        if now != had {
                            return Err(format!("{} does not tell what it holds. Typing \"{text}\" made it \"{now}\", so it may have no such entry", self.brief(&line)));
                        }
                    }
                }
                return Err(if names.is_empty() { format!("{} showed no entries to choose from", self.brief(&line)) } else { format!("{} has no \"{text}\". It has: {}", self.brief(&line), names.join(", ")) });
            }
        }
    }

    /// What a control holds, whether in view or not.
    fn inside(&mut self, w: &Window, node: &str) -> HashSet<String> {
        let nodes = self.desk.tree(w.id, MOST).map(|t| t.nodes).unwrap_or_default();
        let Some(at) = nodes.iter().position(|n| n.id == node) else { return HashSet::new() };
        nodes[at + 1..].iter().take_while(|n| n.depth > nodes[at].depth).map(|n| n.id.clone()).collect()
    }

    fn key(&mut self, run: &mut Run, step: &Value) -> Result<String> {
        let session = run.ask.session.clone();
        let all = keys_of(step)?;
        let times = num(step, "times").or_else(|| num(step, "repeat")).unwrap_or(1.0).max(1.0) as u32;
        let ms = num(step, "seconds").map_or(8, |s| (s * 1_000.0).max(0.0) as u64);
        let program = self.for_keys(run, step, &all, &session)?;
        let quiet = ["tab", "enter", "esc", "up", "down", "left", "right", "home", "end", "f5", "pageup", "pagedown"];
        if all.iter().any(|c| c.last().is_some_and(|k| !quiet.contains(&k.as_str()))) && run.shared && !global(&all) {
            self.keyboard()?;
        }
        let marked = self.marked(run, &all)?;
        let (field, nothing) = (run.field.clone(), Value::Null);
        for i in 0..if marked { 0 } else { times } {
            for (n, combo) in all.iter().enumerate() {
                if let Some(w) = &program {
                    self.pressing(run, w, if n == 0 { step } else { &nothing }, At::Keys(combo, field.as_deref()), i == 0 && n == 0)?;
                }
                self.press(run, combo, ms)?;
                self.pause(run, 15)?;
            }
            if i % 8 == 7 && run.shared && !global(&all) {
                self.still_there(&program)?;
            }
        }
        let said = all.iter().map(|k| keys::said(k)).collect::<Vec<_>>().join(" ");
        Ok(format!("Pressed {said}{}{}", if times > 1 { format!(" {times} times") } else { String::new() }, program.map_or_else(String::new, |w| format!(" in {}", w.program))))
    }

    /// The window keys go to, brought to the front; none for what the desktop
    /// itself takes.
    fn for_keys(&mut self, run: &mut Run, step: &Value, all: &[Vec<String>], session: &str) -> Result<Option<Window>> {
        if global(all) {
            if all.iter().any(|c| c.contains(&"delete".to_string()) && c.contains(&"alt".to_string()) && c.contains(&"ctrl".to_string())) {
                return Err("only the person can press Ctrl+Alt+Delete".into());
            }
            may(run, DESKTOP, step, false)?;
            return if run.shared { Ok(None) } else { Err(SHARED.into()) };
        }
        if let Some(mut p) = self.place(run, step, (&["target", "index", "element", "on"], "x", "y"), Want::Any)? {
            self.allowed(run, &p.window.clone(), step)?;
            self.enter(run, &mut p)?;
            if !self.marked(run, all)? {
                self.aimed(run)?;
            }
            return Ok(Some(p.window));
        }
        let w = match get(step, &["window"]) {
            Some(w) => self.named(session, w)?,
            None => self.current(session)?,
        };
        self.allowed(run, &w, step)?;
        if !self.front(run, &w)? {
            return Err(format!("{} could not be brought to the front: no key was pressed", self.label(session, &w)));
        }
        run.field = self.left_off(run, &w)?;
        if run.field.is_some() && !self.marked(run, all)? {
            run.field = None;
        }
        Ok(Some(w))
    }

    fn still_there(&mut self, w: &Option<Window>) -> Result<()> {
        let Some(w) = w else { return Ok(()) };
        match self.desk.windows()?.iter().find(|o| o.front) {
            Some(f) if f.pid != w.pid => Err(format!("{} \"{}\" came to the front: stopped", f.program, cap(&f.title, 60))),
            _ => Ok(()),
        }
    }

    /// Keep keys or a mouse button down for a time, or while other steps run.
    fn hold(&mut self, run: &mut Run, step: &Value) -> Result<String> {
        let session = run.ask.session.clone();
        let seconds = num(step, "seconds");
        let steps = steps_of(step);
        if seconds.is_none() && steps.is_empty() {
            return Err("hold needs seconds, or steps to do meanwhile".into());
        }
        let keys = get(step, &["keys", "key"]).map(|_| keys_of(step)).transpose()?.map(|k| k.concat());
        let said = match &keys {
            Some(k) => {
                let w = self.for_keys(run, step, std::slice::from_ref(k), &session)?;
                if run.shared {
                    self.keyboard()?;
                }
                if let Some(w) = &w {
                    let field = run.field.clone();
                    self.pressing(run, w, step, At::Keys(k, field.as_deref()), true)?;
                }
                for k in k {
                    self.send(run, &[Step::Press { key: k.clone() }])?;
                }
                run.own_esc = k.iter().any(|k| k == "esc");
                keys::said(k)
            }
            None => {
                let mut place = self.place(run, step, (&["target", "index", "element", "on"], "x", "y"), Want::Any)?.ok_or("hold needs keys, or a place to hold the mouse button at (target, or x and y)")?;
                self.allowed(run, &place.window.clone(), step)?;
                let (x, y) = self.reach(run, &mut place)?;
                self.glide(run, x, y, 6, 2)?;
                let button = if word(step, "button").as_deref() == Some("right") { Button::Right } else { Button::Left };
                if button == Button::Left {
                    let line = place.line.clone();
                    self.pressing(run, &place.window, step, line.as_ref().map_or(At::Point(x, y), At::Line), true)?;
                }
                self.send(run, &[Step::Down { button, count: 1 }])?;
                run.dragging = true;
                "the mouse button".into()
            }
        };
        let mut done = Vec::new();
        let mut went = Ok(());
        run.first = false;
        run.within = true;
        for s in &steps {
            if action(s) == "hold" || action(s) == "batch" {
                went = Err("steps of a hold are single steps".into());
                break;
            }
            match if action(s) == "wait" { self.pause(run, (num(s, "seconds").unwrap_or(0.5) * 1_000.0) as u64).map(|_| "waited".to_string()) } else { self.once(run, s) } {
                Ok(s) => done.push(s),
                Err(e) => {
                    went = Err(e);
                    break;
                }
            }
        }
        if went.is_ok() {
            went = self.pause(run, (seconds.unwrap_or(0.0) * 1_000.0).max(0.0) as u64);
        }
        self.desk.release();
        run.dragging = false;
        run.own_esc = false;
        run.within = false;
        went?;
        Ok(format!("Held {said}{}{}", seconds.map(|s| format!(" for {s} s")).unwrap_or_default(), if done.is_empty() { String::new() } else { format!(" and meanwhile: {}", done.join("; ")) }))
    }

    fn open(&mut self, run: &mut Run, step: &Value) -> Result<String> {
        let session = run.ask.session.clone();
        let name = get(step, &["name", "path", "url", "program", "text", "target"]).map(text_of).map(|n| n.trim().to_string()).filter(|n| !n.is_empty()).ok_or("open needs a name: a program, a file or an address")?;
        let args = args_of(step);
        let called = self.called(&name, &args);
        may(run, &called, step, false)?;
        let before = self.windows(&session)?;
        let known: HashSet<u64> = before.iter().map(|w| w.id).collect();
        let front = before.iter().find(|w| w.front).map(|w| w.id);
        run.known = Some(known.clone());
        self.desk.open(&name, &args)?;
        self.acted = true;
        let began = Instant::now();
        let document = is_document(&name);
        loop {
            self.pause(run, 60)?;
            let all = self.windows(&session)?;
            let mut hit = None;
            for w in all.iter().filter(|w| !w.popup && !w.shell && !w.minimised && !w.rect.empty()) {
                let ours = document || guard::same_program(&name, &w.program) || guard::same_program(&name, &w.file) || w.title.to_lowercase().contains(&name.to_lowercase());
                let new = !known.contains(&w.id);
                // A new window, or the one that program had already.
                if !self.mine(w) && (new && (ours || began.elapsed() > Duration::from_secs(1)) || ours && (w.front && Some(w.id) != front || began.elapsed() > Duration::from_millis(2_500))) {
                    hit = Some(w.clone());
                    break;
                }
            }
            if let Some(w) = hit {
                self.session(&session).window = Some(w.id);
                if !self.session(&session).met.is_empty() {
                    // All that this program shows was asked for.
                    self.session(&session).met.extend(all.iter().filter(|o| o.pid == w.pid).map(|o| o.id));
                }
                run.opened.push(w.pid);
                run.window = w.id;
                // Until it has drawn itself.
                self.settle(run, Some(&w), Duration::from_millis(400))?;
                // It does not lie over what the person is doing.
                let (person, idle) = self.person()?;
                if idle.is_some_and(|i| i < LEFT * 4) && person.window != w.id && all.iter().any(|o| o.id == person.window && !o.shell) {
                    self.desk.window(w.id, WindowDo::Behind { id: person.window })?;
                }
                return Ok(format!("Opened {}", self.label(&session, &w)));
            }
            if let Some(why) = self.desk.closed() {
                return Err(format!("{why}. The person has to answer it"));
            }
            if began.elapsed() > START {
                run.notes.push(format!("no window came up within {} seconds: it may still be starting (wait{{\"window\":\"{name}\"}}), or it has none{}", START.as_secs(), if self.desk.sole() == Some(false) { ", or it ran on the person's screen already and showed itself there" } else { "" }));
                return Ok(format!("Started {name}"));
            }
        }
    }

    fn window(&mut self, run: &mut Run, step: &Value) -> Result<String> {
        let session = run.ask.session.clone();
        let w = match get(step, &["window", "name", "target"]) {
            Some(w) => self.named(&session, w)?,
            None => self.current(&session)?,
        };
        self.allowed(run, &w, step)?;
        let label = self.label(&session, &w);
        let what = doing(step);
        let int = |n: &str, m: &str| num(step, n).or_else(|| num(step, m)).map(|v| v as i32);
        match what.as_str() {
            "focus" => {
                self.front(run, &w)?;
                self.session(&session).window = Some(w.id);
                return Ok(format!("{label} is the window worked in now; it need not be in front for that ({{\"do\":\"front\"}} shows it to the person)"));
            }
            "front" => {
                if self.desk.sole().is_none() {
                    self.by_turns(run, step)?;
                }
                run.shared = true;
                let up = self.front(run, &w);
                run.shared = false;
                // This is to stay.
                run.turn = None;
                run.theirs = w.id;
                self.ours = Some(Instant::now());
                self.session(&session).window = Some(w.id);
                return if up? { Ok(format!("{label} is in front")) } else { Err(format!("{label} could not be brought to the front")) };
            }
            "move" | "resize" => {
                self.acted = true;
                if w.maximised || w.minimised {
                    self.desk.window(w.id, WindowDo::Restore)?;
                    self.pause(run, 200)?;
                }
                if let (Some(x), Some(y)) = (int("x", "left"), int("y", "top")) {
                    self.desk.window(w.id, WindowDo::Move { x, y })?;
                }
                if let (Some(a), Some(b)) = (int("w", "width"), int("h", "height")) {
                    self.desk.window(w.id, WindowDo::Size { w: a.max(1), h: b.max(1) })?;
                } else if what == "resize" {
                    return Err("resize needs w and h".into());
                }
            }
            "minimise" => self.desk.window(w.id, WindowDo::Minimise)?,
            "maximise" => self.desk.window(w.id, WindowDo::Maximise)?,
            "restore" => self.desk.window(w.id, WindowDo::Restore)?,
            _ => self.desk.window(w.id, WindowDo::Close)?,
        }
        // Animations of the desktop.
        self.acted = true;
        self.pause(run, 250)?;
        let now = self.desk.windows()?.into_iter().find(|o| o.id == w.id);
        Ok(match (what.as_str(), now) {
            ("close", None) => format!("Closed {label}"),
            ("close", Some(_)) => {
                self.session(&session).window = Some(w.id);
                run.notes.push("it is still open: it may be asking something".into());
                format!("Asked {label} to close")
            }
            (_, Some(n)) if n.minimised => format!("{label} is minimised"),
            (_, Some(n)) if n.maximised => format!("{label} is maximised"),
            (_, Some(n)) => format!("{label} is at {}, {}, {} wide and {} high", n.rect.x, n.rect.y, n.rect.w, n.rect.h),
            (_, None) => format!("{label} is gone"),
        })
    }

    fn put(&mut self, run: &mut Run, step: &Value) -> Result<String> {
        match get(step, &["text", "value"]) {
            Some(v) => {
                may(run, CLIPBOARD, step, false)?;
                let text = text_of(v);
                self.desk.set_clipboard(&text)?;
                Ok(format!("Put {} characters on the clipboard", text.chars().count()))
            }
            None => {
                let text = self.desk.clipboard()?;
                Ok(if text.is_empty() { "The clipboard holds no text".into() } else { format!("The clipboard holds:\n{}", cap(&text, WHOLE)) })
            }
        }
    }

    // ── Waiting and telling ────────────────────────────────────────────

    /// Wait until a window is at rest. Whether it was still moving at the end.
    fn settle(&mut self, run: &mut Run, w: Option<&Window>, patience: Duration) -> Result<bool> {
        let Some(w) = w else { return Ok(false) };
        let began = Instant::now();
        let mut last = self.glance(w);
        // A control that did it at once has changed before this look.
        let mut moved = run.glimpse.as_ref().is_some_and(|(id, was)| *id != w.id || differing(was, &last) > 2);
        let mut since = began;
        loop {
            // It has said what it waits for.
            if run.waits_next() {
                return Ok(false);
            }
            self.pause(run, 0)?;
            self.desk.next(Duration::from_millis(12));
            let now = self.glance(w);
            // A blinking caret is no movement.
            if differing(&last, &now) > 2 {
                (last, since, moved) = (now, Instant::now(), true);
            }
            if since.elapsed() >= REST && (moved || began.elapsed() >= patience) {
                self.lively.remove(&w.id);
                run.glimpse = Some((w.id, last));
                return Ok(false);
            }
            if began.elapsed() > if self.lively.contains(&w.id) { LIVELY } else { LONGEST } && moved {
                self.lively.insert(w.id);
                run.glimpse = Some((w.id, last));
                return Ok(true);
            }
        }
    }

    /// Whether other windows lie over this one.
    fn covered(w: &Window, all: &[Window]) -> bool {
        !w.popup && all.iter().take_while(|o| o.id != w.id).any(|o| !o.minimised && !(o.popup && o.pid == w.pid) && !o.rect.meet(&w.rect).empty())
    }

    /// A small, coarse picture of a window by itself.
    fn glance(&mut self, w: &Window) -> Vec<u8> {
        let all = self.desk.windows().unwrap_or_default();
        let w = all.iter().find(|o| o.id == w.id).unwrap_or(w);
        if Self::covered(w, &all) {
            if let Ok(Some(p)) = self.desk.portrait(w.id) {
                return p.coarse();
            }
        }
        self.desk.glimpse(w.rect).unwrap_or_default()
    }

    /// A window with its open menus, also where others lie over it, and the
    /// place on the desktop this shows.
    fn window_picture(&mut self, w: &Window, all: &[Window]) -> Result<(Picture, Rect)> {
        let area = self.window_area(w)?;
        if !Self::covered(w, all) {
            return Ok((self.desk.capture(area)?, area));
        }
        let Some(alone) = self.desk.portrait(w.id)?.filter(|p| !p.plain()) else {
            return Ok((self.desk.capture(area)?, area));
        };
        let menus: Vec<Rect> = all.iter().filter(|p| p.popup && p.pid == w.pid).map(|p| p.rect.meet(&area)).filter(|r| !r.empty()).collect();
        if menus.is_empty() || (alone.w as i32, alone.h as i32) != (w.rect.w, w.rect.h) {
            return Ok((alone, w.rect));
        }
        let mut whole = Picture::new(area.w as u32, area.h as u32);
        whole.lay(&alone, w.rect.x - area.x, w.rect.y - area.y);
        for r in menus {
            // Menus lie over everything.
            let p = self.desk.capture(r)?;
            whole.lay(&p, r.x - area.x, r.y - area.y);
        }
        Ok((whole, area))
    }

    fn wait(&mut self, run: &mut Run, step: &Value) -> Result<String> {
        let session = run.ask.session.clone();
        let seconds = num(step, "seconds").or_else(|| num(step, "timeout"));
        let limit = Duration::from_secs_f64(seconds.unwrap_or(10.0).clamp(0.0, 86_400.0));
        let began = Instant::now();
        let took = |b: Instant| format!("after {:.1} s", b.elapsed().as_secs_f64());
        let stopped = |run: &Run| if run.ask.stop.load(Ordering::Relaxed) { Err(STOPPED.to_string()) } else if run.ask.hold.load(Ordering::Relaxed) { Err(format!("{HELD}. The wait ended before its time")) } else { Ok(()) };
        let nap = |run: &Run, ms: u64| -> Result<()> {
            let end = Instant::now() + Duration::from_millis(ms);
            while Instant::now() < end {
                stopped(run)?;
                std::thread::sleep(Duration::from_millis(ms.min(25)));
            }
            Ok(())
        };
        let (text, gone, window) = (word(step, "text"), word(step, "gone"), word(step, "window"));
        // For anything, on any screen, in any window.
        if all_of_it(step) && gone.is_none() {
            // The whole wait may come in pieces: from when it goes on.
            let waited = Duration::from_secs_f64(num(step, "waited").unwrap_or(0.0).clamp(0.0, 86_400.0));
            let since = self.began.checked_sub(waited).unwrap_or(self.began);
            loop {
                stopped(run)?;
                if self.anywhere(since, text.as_deref()) {
                    return Ok(match &text {
                        Some(t) => format!("\"{}\" is there {}", cap(t, 60), took(began)),
                        None => format!("Something happened {}", took(began)),
                    });
                }
                if began.elapsed() >= limit {
                    let what = text.as_ref().map_or_else(|| "nothing happened anywhere".to_string(), |t| format!("\"{}\" came up nowhere", cap(t, 60)));
                    return Err(format!("{what} after {} s", limit.as_secs_f64()));
                }
                std::thread::sleep(Duration::from_millis(if self.sight.by_hand() { 200 } else { 25 }));
            }
        }
        if text.is_some() || gone.is_some() {
            let said = text.clone().or(gone.clone()).unwrap_or_default();
            // What was there before is waited for in its own window only.
            let had: HashSet<u64> = self.session(&session).met.clone();
            loop {
                let w = match &window {
                    Some(w) => self.named(&session, &json!(w)),
                    None => self.current(&session),
                };
                let there = match w.and_then(|w| Ok((self.look(&session, &w)?.says(&said), w))) {
                    // A question of that program comes in a window of its own.
                    Ok((says, w)) => says || w.title.to_lowercase().contains(&said.to_lowercase()) || self.asked_in(&w, &had, &said),
                    Err(e) if e == STOPPED => return Err(e),
                    Err(e) if e.starts_with(HELD) => {
                        stopped(run)?;
                        false
                    }
                    Err(_) => false,
                };
                if there == text.is_some() {
                    return Ok(format!("\"{}\" is {} {}", cap(&said, 60), if there { "there" } else { "gone" }, took(began)));
                }
                if began.elapsed() >= limit {
                    return Err(format!("\"{}\" is {} after {} s", cap(&said, 60), if there { "still there" } else { "not there" }, limit.as_secs_f64()));
                }
                nap(run, 250)?;
            }
        }
        if let Some(name) = window {
            loop {
                if let Ok(w) = self.named(&session, &json!(name)) {
                    self.session(&session).window = Some(w.id);
                    return Ok(format!("{} is there {}", self.label(&session, &w), took(began)));
                }
                if began.elapsed() >= limit {
                    return Err(format!("no window \"{name}\" after {} s", limit.as_secs_f64()));
                }
                nap(run, 200)?;
            }
        }
        if yes(step, "change") || yes(step, "still") {
            let w = self.current(&session)?;
            // The act before it may have shown its effect already.
            let before = run.looked.take().filter(|(id, _)| *id == w.id && yes(step, "change")).map(|(_, seen)| seen);
            let mut last = before.unwrap_or_else(|| self.glance(&w));
            let mut since = Instant::now();
            loop {
                stopped(run)?;
                // Where the system tells of nothing this is how often it is looked.
                self.desk.next(Duration::from_millis(if yes(step, "change") && began.elapsed() < Duration::from_secs(1) { 6 } else { 30 }));
                let now = self.glance(&w);
                let moved = differing(&last, &now) > 2;
                if yes(step, "change") && moved {
                    crate::mark("changed");
                    return Ok(format!("It changed {}", took(began)));
                }
                if moved {
                    (last, since) = (now, Instant::now());
                }
                if yes(step, "still") && since.elapsed() >= Duration::from_millis(800) {
                    return Ok(format!("It is still {}", took(began)));
                }
                if began.elapsed() >= limit {
                    return Err(format!("{} after {} s", if yes(step, "change") { "nothing changed" } else { "it still moves" }, limit.as_secs_f64()));
                }
            }
        }
        let seconds = seconds.unwrap_or(1.0).max(0.0);
        while began.elapsed().as_secs_f64() < seconds {
            nap(run, (((seconds - began.elapsed().as_secs_f64()) * 1_000.0) as u64).clamp(1, 50))?;
            if self.sight.by_hand() {
                self.sight.step(self.desk.as_mut(), false);
            }
            if self.stirs(&session, None) {
                return Ok(format!("Waited {:.1} of {seconds} s: then something came up", began.elapsed().as_secs_f64()));
            }
        }
        Ok(format!("Waited {seconds} s"))
    }

    /// Whether another window of that program, which the model has not been
    /// told of yet, has these words.
    fn asked_in(&mut self, w: &Window, had: &HashSet<u64>, said: &str) -> bool {
        let all = self.desk.windows().unwrap_or_default();
        let new: Vec<Window> = all.into_iter().filter(|o| o.pid == w.pid && o.id != w.id && !o.popup && !had.contains(&o.id)).collect();
        new.iter().any(|o| o.title.to_lowercase().contains(&said.to_lowercase()) || self.read(o).is_ok_and(|t| View::of(o.id, &t, &mut |_| 0).says(said)))
    }

    /// A picture of a window with its open menus, as it lies on the screen.
    fn window_area(&mut self, w: &Window) -> Result<Rect> {
        let screens = self.desk.screens()?;
        let whole = screens.iter().fold(Rect::default(), |a, s| a.join(&s.rect));
        let popups = self.desk.windows()?.into_iter().filter(|p| p.popup && p.pid == w.pid).fold(Rect::default(), |a, p| a.join(&p.rect));
        Ok(w.rect.join(&popups).meet(&whole))
    }

    /// On this part of the desktop a window lies that is only the person's.
    fn private(&mut self, area: &Rect) -> bool {
        self.desk.windows().map_or(true, |all| all.iter().any(|w| !w.minimised && !w.rect.meet(area).empty() && guard::persons(w).is_some()))
    }

    /// Give a picture out: from now on places are said in its pixels. Its
    /// number is the session's `count`.
    fn give(&mut self, session: &str, picture: Picture, area: Rect, window: Option<&Window>) -> Picture {
        let whole = (picture.w.max(picture.h) > SIDE).then(|| picture.clone());
        let small = picture.within(SIDE);
        let names = window.map(|w| self.names(w)).unwrap_or_default();
        let frame = Frame { area, w: small.w, h: small.h, window: window.map(|w| (w.id, w.rect)) };
        let private = window.is_none() && self.private(&area);
        let of = window.map_or(String::new(), |w| if w.title.is_empty() { w.program.clone() } else { format!("{} \"{}\"", w.program, cap(&w.title, 80)) });
        let s = self.session(session);
        s.count = next_number(session, s.count);
        if !private {
            let there = s.view.iter().filter(|v| window.is_some_and(|w| w.id == v.window)).flat_map(|v| &v.lines);
            let words = there.filter(|l| !l.name.trim().is_empty() && !l.away && !l.rect.meet(&area).empty()).map(|l| {
                let (a, b) = (frame.back(l.rect.x, l.rect.y), frame.back(l.rect.x + l.rect.w, l.rect.y + l.rect.h));
                (l.name.clone(), Rect::new(a.0, a.1, b.0 - a.0, b.1 - a.1))
            });
            let words = words.collect();
            s.kept.push(Kept { number: s.count, picture: whole.clone().unwrap_or_else(|| small.clone()), seen: (small.w, small.h), of, words, aside: false });
        }
        s.shots.push_back(Shot { number: s.count, picture: small.clone(), whole, frame: frame.clone(), at: Instant::now(), names });
        // Whoever looks often still means one of half a minute ago.
        let bytes = |o: &Shot| o.picture.rgb.len() + o.whole.as_ref().map_or(0, |p| p.rgb.len());
        let mut size: usize = s.shots.iter().map(bytes).sum();
        // The large ones of long ago go first.
        for o in s.shots.iter_mut().rev().skip(1).rev() {
            if size > 160_000_000 {
                size -= o.whole.take().map_or(0, |p| p.rgb.len());
            }
        }
        while s.shots.len() > 6 && (size > 160_000_000 || s.shots[0].at.elapsed() > Duration::from_secs(30)) {
            size -= s.shots.pop_front().map_or(0, |o| bytes(&o));
        }
        s.frames.push_back((s.count, frame));
        if s.frames.len() > 200 {
            s.frames.pop_front();
        }
        small
    }

    /// Of a new picture only what is different since an earlier one, in full
    /// detail. Its places are said in the pixels of both. None: it cannot be
    /// told apart, and the whole is given.
    fn since(&mut self, session: &str, step: &Value, new: &Picture, area: Rect, window: Option<&Window>) -> Option<(String, Option<Picture>)> {
        let v = get(step, &["since"])?;
        let s = self.session(session);
        let old = match v.as_bool() {
            Some(false) => return None,
            Some(true) => s.shots.iter().find(|o| s.base.as_ref().is_some_and(|b| b.0 == o.number)).or(s.shots.back())?,
            None => s.shots.iter().find(|o| number(v) == Some(o.number as f64))?,
        };
        if (old.frame.area.w, old.frame.area.h) != (area.w, area.h) || old.frame.window.map(|w| w.0) != window.map(|w| w.id) {
            return None;
        }
        let (n, age) = (old.number, old.at.elapsed().as_millis());
        let was = old.picture.clone();
        let small = self.give(session, new.clone(), area, window);
        let mut parts = small.changes(&was);
        parts.sort_by_key(|r| std::cmp::Reverse(r.area()));
        let whole = Rect::new(0, 0, small.w as i32, small.h as i32);
        let all = parts.iter().fold(Rect::default(), |a, r| a.join(r));
        let count = self.session(session).count;
        if all.empty() {
            return Some((format!("Picture {count}: nothing has changed since picture {n}, {age} ms ago.\n"), None));
        }
        let mut list: Vec<String> = parts.iter().take(8).map(|r| format!("[{},{},{},{}]", r.x, r.y, r.w, r.h)).collect();
        if parts.len() > 8 {
            list.push(format!("and {} smaller places, all in the picture", parts.len() - 8));
        }
        if all.area() * 10 > whole.area() * 6 {
            return Some((format!("Picture {count}, whole: most of it changed since picture {n}, {age} ms ago.\n"), Some(small)));
        }
        // A little around it, so that it can be recognized.
        let r = Rect::new(all.x - 16, all.y - 16, all.w + 32, all.h + 32).meet(&whole);
        let (kx, ky) = (new.w as f64 / small.w as f64, new.h as f64 / small.h as f64);
        let part = new.cut(Rect::new((r.x as f64 * kx) as i32, (r.y as f64 * ky) as i32, (r.w as f64 * kx) as i32, (r.h as f64 * ky) as i32)).within(SIDE);
        let scale = if part.w as i32 == r.w { String::new() } else { format!(", {:.1} times as large", part.w as f64 / r.w as f64) };
        Some((format!("Since picture {n}, {age} ms ago, this changed: {}. The picture shows the part of picture {count} whose corner is at {}, {}{scale}; x and y stay pixels of the whole.\n", list.join(" "), r.x, r.y), Some(part)))
    }

    fn screenshot(&mut self, run: &mut Run, step: &Value) -> Result<(String, Option<Picture>)> {
        let session = run.ask.session.clone();
        if let Some(why) = self.desk.closed() {
            return Err(why);
        }
        let screens = self.desk.screens()?;
        let whole = screens.iter().fold(Rect::default(), |a, s| a.join(&s.rect));
        let mut window = match get(step, &["window"]) {
            Some(w) => Some(self.named(&session, w)?),
            None => None,
        };
        if all_of_it(step) && window.is_none() {
            // Each by itself, the main one last: that is where x and y are.
            let mut out = String::new();
            let mut last = None;
            for (i, s) in screens.iter().enumerate().rev() {
                let p = self.desk.capture(s.rect)?;
                if p.plain() {
                    out.push_str(&format!("Screen {} is all one color: it is off, or a program keeps itself out of pictures.\n", i + 1));
                }
                let p = self.give(&session, p, s.rect, None);
                let n = self.session(&session).count;
                let small = if p.w < s.rect.w as u32 { format!(" Small text there: screenshot{{\"region\":[x,y,w,h],\"picture\":{n}}}.") } else { String::new() };
                out.push_str(&format!("Picture {n} is screen {} ({}x{} at {}, {}, shown at {}x{}).{small}\n", i + 1, s.rect.w, s.rect.h, s.rect.x, s.rect.y, p.w, p.h));
                run.beside.extend(last.replace(p));
            }
            out.push_str(&format!("x and y of the next action are pixels of picture {}; name another with \"picture\".", self.session(&session).count));
            return Ok((out, last));
        }
        let region = if target_of(step).is_none() { self.part(&session, step, window.as_ref())? } else { None };
        let (mut area, mut what) = (whole, String::from("the whole desktop"));
        let mut portrait = None;
        let late = self.drawn_since(run, window.as_ref())?;
        if let Some(v) = target_of(step) {
            let (w, line) = self.meant(run, step, v, Want::Any)?;
            let r = line.rect;
            area = Rect::new(r.x - 12, r.y - 12, r.w + 24, r.h + 24).meet(&whole);
            what = self.brief(&line);
            window = Some(w);
        } else if let Some(r) = region {
            area = r.meet(&whole);
            what = window.as_ref().map_or_else(|| "that part".into(), |w| format!("that part of {}", self.label(&session, w)));
        } else if let Some(w) = &window {
            if w.minimised {
                return Err(format!("{} is minimised: bring it back with window{{\"window\":\"{}\",\"do\":\"restore\"}}", w.program, cap(&w.title, 60)));
            }
            what = self.label(&session, w);
            let all = self.desk.windows()?;
            let (p, r) = self.window_picture(w, &all)?;
            (portrait, area) = (Some(p), r);
        } else if let Some(n) = num(step, "screen") {
            let s = screens.get((n as usize).saturating_sub(1)).ok_or_else(|| format!("there are {} screens", screens.len()))?;
            (area, what) = (s.rect, format!("screen {}", n as usize));
        }
        if let Some(w) = window.as_ref() {
            if let Some(why) = guard::persons(w) {
                return Err(why);
            }
        }
        if area.empty() {
            return Err("that place is outside the screens".into());
        }
        let mut pic = match (portrait, &window) {
            (Some(p), _) => p,
            // A part of a window that others lie over: out of its own picture.
            (None, Some(w)) if !w.minimised => {
                let all = self.desk.windows()?;
                let (p, r) = self.window_picture(w, &all)?;
                let part = area.meet(&r);
                if part.empty() {
                    return Err(format!("that part is not in {}: region is in pixels of the last picture you had seen when you wrote this", self.label(&session, w)));
                }
                area = part;
                p.of(&r, &area)
            }
            _ => self.desk.capture(area)?,
        };
        if pic.plain() && region.is_none() && target_of(step).is_none() {
            let empty = window.is_none() && self.desk.sole().is_some() && self.desk.windows()?.is_empty();
            run.notes.push(if empty { "nothing is open on this screen" } else { "it is all one color: a program can keep itself out of pictures, or the screen is off" }.into());
        }
        // What is drawn into it is no change of the window.
        let mut clean = None;
        if yes(step, "marks") {
            clean = Some(pic.clone());
            let w = match &window {
                Some(w) => w.clone(),
                None => self.current(&session)?,
            };
            let view = self.look(&session, &w)?;
            let f = Frame { area, w: pic.w, h: pic.h, window: None };
            for l in &view.lines {
                if let Some(i) = l.index.filter(|_| !l.rect.empty() && !l.rect.meet(&area).empty()) {
                    let (a, b) = (f.back(l.rect.x, l.rect.y), f.back(l.rect.x + l.rect.w, l.rect.y + l.rect.h));
                    pic.mark(Rect::new(a.0, a.1, b.0 - a.0, b.1 - a.1), i);
                }
            }
        }
        // A small part is shown larger, so that it can be read.
        let long = pic.w.max(pic.h).max(1);
        let times = if long < 500 { (1_000 / long).clamp(1, 4) } else { 1 };
        // A second look tells whether anything moves, and then what. While an
        // order runs its hands need the time, and it tells that itself.
        let mut facts = late.unwrap_or_default();
        if region.is_none() && target_of(step).is_none() && !yes(step, "marks") && !self.playing_on() && get(step, &["wait"]).is_none_or(|v| on_off(v) != Some(false)) {
            let mut again = |h: &mut Self| -> Result<Picture> {
                let Some(w) = &window else { return h.desk.capture(area) };
                let all = h.desk.windows()?;
                Ok(h.window_picture(w, &all)?.0)
            };
            let taken = Instant::now();
            self.desk.next(Duration::from_millis(35));
            let (at, now) = (Instant::now(), again(self)?);
            if now != pic {
                // One change right after an act is what the act did, and
                // nobody waits for it to go on. Where things are known to
                // move, or nothing was done, it is looked at for longer.
                let of = window.as_ref().map(|w| w.id);
                let once = self.did.is_some_and(|d| d.elapsed() < Duration::from_secs(1)) && !self.alive.is_some_and(|(w, when)| w == of && when.elapsed() < Duration::from_secs(10));
                let (last, moves) = self.motion(run, (taken, pic), Some((at, now)), once, |p| if times > 1 { p.larger(times) } else { p.within(SIDE) }, &mut again)?;
                pic = last;
                let moves = moves.said();
                if !moves.is_empty() {
                    facts.push_str(&format!("\n{moves}"));
                    self.session(&session).moved = Some(Instant::now());
                    self.alive = Some((of, Instant::now()));
                }
            }
        }
        if times > 1 {
            pic = pic.larger(times);
        }
        let size = (area.w, area.h);
        if let Some((text, part)) = self.since(&session, step, &pic, area, window.as_ref()) {
            return Ok((text + facts.trim_start(), part));
        }
        let pic = self.give(&session, pic, area, window.as_ref());
        if let Some(clean) = clean.map(legible) {
            let s = self.session(&session);
            if let Some(shot) = s.shots.back_mut() {
                shot.whole = (clean.w.max(clean.h) > SIDE).then(|| clean.clone());
                shot.picture = clean.clone().within(SIDE);
            }
            let number = s.count;
            if let Some(kept) = s.kept.last_mut().filter(|k| k.number == number) {
                kept.picture = clean;
            }
        }
        let n = self.session(&session).count;
        let shown = if (pic.w as i32, pic.h as i32) == size { String::new() } else { format!(", shown at {}x{}", pic.w, pic.h) };
        let hint = if pic.w < size.0 as u32 { " Small text: screenshot{\"region\":[x,y,w,h]} shows a part in full." } else { "" };
        Ok((format!("Picture {n} of {what} (screen {}x{}{shown}). x and y of the next action are pixels of this picture.{hint}{}", size.0, size.1, facts.trim_end()), Some(pic)))
    }

    fn state(&mut self, run: &mut Run, step: &Value) -> Result<String> {
        let session = run.ask.session.clone();
        let mut out = String::new();
        if let Some(why) = self.desk.closed() {
            out.push_str(&format!("{why}.\n"));
        }
        let from = num(step, "from").unwrap_or(0.0).max(0.0) as usize;
        let named = get(step, &["window"]).or_else(|| get(step, &["target"]));
        let current = match named {
            Some(w) => Ok(self.named(&session, w)?),
            None => self.current(&session),
        };
        if named.is_none() && from == 0 {
            let (person, idle) = self.person()?;
            let all = self.windows(&session)?;
            if let Some(w) = all.iter().find(|w| w.id == person.window && !w.shell) {
                let label = self.label(&session, w);
                let when = match idle {
                    Some(i) if i < LEFT => ", now: leave it to them".into(),
                    Some(i) if i < 3_600_000 => format!(", last {} s ago", i / 1_000),
                    _ => String::new(),
                };
                out.push_str(&format!("The person is in {label}{when}. {STOP} stops Meccha.\n"));
            }
            if self.desk.kind() == "Wayland" {
                out.push_str(WAYLAND);
            }
            let screens = self.desk.screens()?;
            if screens.len() > 1 {
                let list: Vec<String> = screens.iter().enumerate().map(|(i, s)| format!("{} is {}x{} at {}, {}", i + 1, s.rect.w, s.rect.h, s.rect.x, s.rect.y)).collect();
                out.push_str(&format!("Screens: {}\n", list.join("; ")));
            }
            out.push_str("Windows, the topmost first:\n");
            let all = self.windows(&session)?;
            for w in all.iter().filter(|w| !w.popup && !w.shell) {
                let label = self.label(&session, w);
                let mut more = String::new();
                for (is, word) in [(w.front, "in front"), (w.minimised, "minimised"), (w.blocked, "waits for its dialog"), (w.raised, "runs as administrator: only the person works in it")] {
                    if is {
                        more.push_str(&format!(", {word}"));
                    }
                }
                if self.mine(w) {
                    more.push_str(", Meccha itself: not to be worked in");
                } else if guard::persons(w).is_some() {
                    more.push_str(", only the person works in it");
                }
                out.push_str(&format!("  {label}{more}\n"));
            }
        }
        match current {
            Ok(w) => {
                let label = self.label(&session, &w);
                match self.look(&session, &w) {
                    Ok(view) => {
                        out.push_str(&format!("Controls of {label}:\n{}", view.show(from, WHOLE)));
                        // Browsers and what is made like them ask only once.
                        if view.lines.is_empty() && view.away.is_empty() && matches!(self.desk.kind(), "X11" | "Wayland") {
                            out.push_str("(some programs name them only when Meccha opened them: once this one is closed, open it with open)\n");
                        }
                    }
                    Err(e) => out.push_str(&format!("{label}: {e}\n")),
                }
            }
            Err(e) => out.push_str(&format!("Now {e}\n")),
        }
        Ok(out)
    }

    fn find(&mut self, run: &mut Run, step: &Value) -> Result<String> {
        let session = run.ask.session.clone();
        let q = get(step, &["query", "text", "target", "name"]).map(text_of).filter(|q| !q.trim().is_empty()).ok_or("find needs a query")?;
        let limit = num(step, "limit").unwrap_or(25.0).max(1.0) as usize;
        let from = num(step, "from").unwrap_or(0.0).max(0.0) as usize;
        let first = match get(step, &["window"]) {
            Some(w) => self.named(&session, w)?,
            None => self.current(&session)?,
        };
        let mut look = vec![first.clone()];
        if get(step, &["window"]).is_none() {
            let all = self.windows(&session)?;
            look.extend(all.into_iter().filter(|w| !w.shell && !w.minimised && w.id != first.id && !(w.popup && w.pid == first.pid)));
        }
        let mut left: Vec<String> = Vec::new();
        let mut shut: Vec<String> = Vec::new();
        let (mut out, mut unread) = (String::new(), String::new());
        let mut found = first.id;
        let began = Instant::now();
        for (i, w) in look.iter().enumerate() {
            // The others only when the one worked in has nothing.
            if i > 0 && (!out.is_empty() || run.ask.stop.load(Ordering::Relaxed)) {
                break;
            }
            if i > 0 && began.elapsed() > Duration::from_secs(4) {
                left.push(self.label(&session, w));
                continue;
            }
            let Ok(mut view) = self.look(&session, w) else {
                left.push(self.label(&session, w));
                continue;
            };
            // Whoever searches wants all there is, not what is in view.
            // It is over with the first ones: the others are said to be coming.
            let end = Instant::now() + SEARCH;
            while view.rest > 0 && view.find(&q).is_empty() && Instant::now() < end {
                let all = self.finish(run, w, READ_ALL);
                view = self.look(&session, w).unwrap_or(view);
                if all || run.ask.stop.load(Ordering::Relaxed) || run.ask.hold.load(Ordering::Relaxed) {
                    break;
                }
            }
            if view.rest > 0 {
                unread.push_str(&format!("{} more controls of {} are still being read: find again in a moment for those.\n", view.rest, self.label(&session, w)));
            }
            if view.mute > 0 {
                unread.push_str(&view.mutes());
            }
            let hits = view.find(&q);
            // Of a single one all is told, however long it is.
            if let [l] = hits.as_slice() {
                if let Some(all) = &l.whole {
                    found = w.id;
                    let more = all.chars().count().saturating_sub(from + WHOLE);
                    let part: String = all.chars().skip(from).take(WHOLE).collect();
                    out.push_str(&format!("In {}:\n{}all of its text:\n{part}\n", self.label(&session, w), l.index.map_or(String::new(), |i| format!("[{i}] {}, ", l.role))));
                    if more > 0 {
                        out.push_str(&format!("… {more} more characters: find with \"from\":{}\n", from + WHOLE));
                    }
                    continue;
                }
            }
            if hits.is_empty() {
                let read = |l: &Line| view.away.iter().any(|o| o.name.starts_with(&format!("{} > ", l.name)));
                shut.extend(view.away.iter().filter(|l| l.role == "menu item" && l.name.contains(" > ") && l.text.ends_with(" closed") && !read(l)).map(|l| Line { depth: 0, ..l.clone() }.show()));
                continue;
            }
            found = w.id;
            out.push_str(&format!("In {}:\n", self.label(&session, w)));
            for l in hits.iter().skip(from).take(limit) {
                let near = view.before(l);
                let near = if near.is_empty() || near == l.text { String::new() } else { format!(" (after \"{near}\")") };
                out.push_str(&format!("  {}{}{near}\n", Line { depth: 0, ..(*l).clone() }.show(), if l.away { ", out of view" } else { "" }));
            }
            if hits.len() > from + limit {
                out.push_str(&format!("  … {} more (find with \"from\":{} shows them)\n", hits.len() - from - limit, from + limit));
            }
        }
        self.session(&session).window = Some(found);
        if out.is_empty() {
            let shut = if shut.is_empty() { String::new() } else { format!("\nThese submenus were not looked into; click tells what one holds:\n{}", shut.join("\n")) };
            if !left.is_empty() {
                return Err(format!("nothing found so far that matches \"{q}\". {unread}Not looked into: {}. find with \"window\" looks into one of them; what names no controls is seen with screenshot{shut}", left.join(", ")));
            }
            if !unread.is_empty() {
                return Err(format!("nothing found so far that matches \"{q}\". {}{shut}", unread.trim_end()));
            }
            return Err(format!("nothing on the screen matches \"{q}\". A program that draws everything itself names no controls: look with screenshot{shut}"));
        }
        Ok(out + &unread)
    }

    /// What is different on the desktop since `before`.
    fn news(&mut self, run: &mut Run, input: &Value, before: &Before) -> Result<(String, Option<Window>)> {
        let session = run.ask.session.clone();
        let all = self.windows(&session)?;
        let within = self.current_of(&session, &all).ok().map(|w| (w.id, self.began));
        // What comes up from here on is for the next time.
        let (mut out, now) = self.heard(run, within);
        let quiet = now.is_empty();
        out.push_str(&now);
        let Ok(now) = self.current_of(&session, &all) else { return Ok((out, None)) };
        if let Some(why) = guard::persons(&now) {
            out.push_str(&format!("In front now: {why}\n"));
            return Ok((out, None));
        }
        // What was read on the way is told the next time.
        if run.knows {
            if let Some(v) = &before.view {
                self.session(&session).view = Some(v.clone());
            }
            return Ok((out, Some(now)));
        }
        // Who asks for what is new in the picture works by picture.
        if run.ask.sees && get(input, &["since"]).is_some_and(|v| v.as_bool() != Some(false)) {
            return Ok((out, Some(now)));
        }
        // It was read a moment ago, and nothing was done since.
        let known = if run.just_read { self.session(&session).view.clone().filter(|v| v.window == now.id) } else { None };
        let view = match known.map_or_else(|| self.look(&session, &now), Ok) {
            Ok(v) => v,
            Err(e) => {
                out.push_str(&format!("{e}\n"));
                return Ok((out, Some(now)));
            }
        };
        match before.view.as_ref().filter(|v| v.window == now.id) {
            Some(old) => match view.since(old, CHANGED) {
                Some(changes) => out.push_str(&changes),
                None if quiet => {
                    let moved = before.window == Some(now.id) && differing(&before.glimpse, &self.glance(&now)) > 2;
                    out.push_str(if moved { "The picture changed, though no named control did: look with screenshot.\n" } else { "Nothing changed that can be seen. If something should have: wait, or act another way (click with \"by\":\"mouse\").\n" });
                }
                None => {}
            },
            None => out.push_str(&format!("Controls of {}:\n{}", self.label(&session, &now), view.show(0, FRESH))),
        }
        Ok((out, Some(now)))
    }

    /// Which programs a call acts in, for the person who is asked; `None`
    /// where it cannot be known yet.
    pub fn programs(&mut self, session: &str, input: &Value, shared: Shared) -> Vec<Option<String>> {
        let steps = if action(input) == "batch" { steps_of(input) } else { vec![input.clone()] };
        let mut out: Vec<Option<String>> = Vec::new();
        let mut now: Option<String> = None;
        for step in &steps {
            if only_looks(step) {
                continue;
            }
            let place = match action(step).as_str() {
                "open" => {
                    let name = get(step, &["name", "path", "url", "program", "text", "target"]).map(text_of).unwrap_or_default();
                    now = Some(self.called(&name, &[]));
                    Some(self.called(&name, &args_of(step)))
                }
                "clipboard" => Some(CLIPBOARD.into()),
                "key" | "hold" if keys_of(step).is_ok_and(|k| global(&k)) => Some(DESKTOP.into()),
                // In whatever the call itself has opened by then.
                _ if now.is_some() && target_of(step).and_then(as_index).is_none() && get(step, &["window", "x"]).is_none() => now.clone(),
                _ => self.program_of(session, step),
            };
            // The person's own mouse is asked for along with it.
            let theirs = word(step, "by").as_deref() == Some("shared") || place.as_deref() == Some(DESKTOP) || action(step) == "window" && doing(step) == "front";
            for p in [Some(place), (theirs && shared == Shared::Ask).then(|| Some(MOUSE.into()))].into_iter().flatten() {
                if !out.contains(&p) {
                    out.push(p);
                }
            }
        }
        out
    }

    /// What an `open` is asked for under: the program by the name it has, a
    /// file or an address as it is, and what it is started with.
    fn called(&mut self, name: &str, args: &[String]) -> String {
        let running = self.desk.windows().ok().and_then(|all| all.into_iter().find(|w| !is_document(name) && !w.shell && (guard::same_program(name, &w.program) || guard::same_program(name, &w.file))));
        let mut out = running.map_or_else(|| opened_as(name), |w| w.program);
        for a in args {
            out.push(' ');
            out.push_str(a);
        }
        out
    }

    fn program_of(&mut self, session: &str, step: &Value) -> Option<String> {
        let called = |w: &Window| if w.shell { DESKTOP.to_string() } else { w.program.clone() };
        if let Some(i) = target_of(step).and_then(as_index) {
            let id = self.session(session).seen.get(&i)?.0;
            return self.desk.windows().ok()?.iter().find(|w| w.id == id).map(called);
        }
        if let Some(w) = get(step, &["window"]) {
            return self.named(session, w).ok().map(|w| called(&w));
        }
        if action(step) == "window" {
            if let Some(w) = get(step, &["name", "target"]) {
                return self.named(session, w).ok().map(|w| called(&w));
            }
        }
        if target_of(step).is_none() {
            if let Some((x, y)) = num(step, "x").zip(num(step, "y")).filter(|_| action(step) != "window") {
                let (x, y) = self.on_screen(session, step, x, y).ok()?;
                return Some(self.window_at(session, x, y).ok()?.map_or_else(|| DESKTOP.into(), |w| called(&w)));
            }
        }
        self.current(session).ok().map(|w| called(&w))
    }

    // ── The call ───────────────────────────────────────────────────────

    /// Bring a window to the front because the person clicked on it in
    /// Meccha; nothing that is done by itself comes here. `id`: its number as
    /// in [`Shown`].
    pub fn come_forward(&mut self, id: u64) -> Result<()> {
        if !self.desk.windows()?.iter().any(|w| w.id == id) {
            return Err("This window is no longer there.".into());
        }
        let done = self.desk.window(id, WindowDo::Focus);
        self.ours = Some(Instant::now());
        done
    }

    pub fn run(&mut self, ask: &Ask, watch: &mut dyn Watch) -> Reply {
        self.began = Instant::now();
        self.sight.wake();
        self.session(&ask.session).sees = ask.sees;
        let mut run = Run { ask, watch, window: 0, program: String::new(), field: None, shared: false, turn: None, unsure: None, was: None, rule: false, dragging: false, tail: None, nearly: false, within: false, theirs: 0, known: None, at: None, own_esc: false, notes: Vec::new(), missed: false, first: true, clicked: 0, surprised: false, knows: false, just_read: false, pointer: None, opened: Vec::new(), come: VecDeque::new(), looked: None, glimpse: None, beside: Vec::new() };
        self.last = Some(Instant::now());
        // An order goes on only while it is looked at: hands cannot do two
        // things.
        self.catch_up(&ask.session);
        let act = action(&ask.input);
        // What only looks is finished as it is.
        run.nearly = only_looks(&ask.input) && !matches!(act.as_str(), "wait" | "batch");
        if self.playing_on() && !(matches!(act.as_str(), "play" | "state" | "find" | "screenshot" | "cursor") || act == "clipboard" && only_looks(&ask.input)) {
            let own = self.playing.as_ref().is_some_and(|p| p.session == ask.session);
            if own { self.over(false, "you went on to something else") } else { self.ends(false, "another session needed the hands") }
        }
        // While a drag stands still one may look, and say what becomes of it.
        let onward = |s: &Value| action(s) == "drag" && get(s, &["do"]).is_some();
        if !only_looks(&ask.input) && !onward(&ask.input) && !steps_of(&ask.input).first().is_some_and(onward) {
            self.unhang(Some(&ask.session), "you went on to something else");
            self.unhang(None, "another session needed the hands");
        }
        // What moves does not wait while the model thinks.
        let playing = self.playing_on();
        let gone = self.session(&ask.session).moved.take().map(|m| m.elapsed().as_secs_f64()).filter(|s| *s >= 2.0 && !playing);
        let mut reply = self.answer(&mut run);
        if let Some(s) = gone {
            reply.text.insert_str(0, &format!("{s:.0} s went by since your last picture; it went on without you.\n"));
        }
        if !self.playing_on() {
            self.loose();
        }
        self.back(&mut run, false);
        if let Some(turn) = run.turn.take() {
            self.owed = Some(turn);
        }
        if let Some(note) = if act == "play" { None } else { self.ended(&ask.session) } {
            reply.text.insert_str(0, &note);
        }
        if let Some(trouble) = self.desk.trouble() {
            reply.text = and(std::mem::take(&mut reply.text), &trouble);
        }
        let since = self.meanwhile(&ask.session);
        if !since.is_empty() {
            let at = if reply.text.starts_with("Held:") { reply.text.len() } else { 0 };
            reply.text.insert_str(at, &since);
        }
        reply.beside = run.beside;
        reply.kept = std::mem::take(&mut self.session(&ask.session).kept);
        // What its own acts still change in there is no news of others.
        let acted = self.did.is_some_and(|d| d >= self.began);
        let s = self.session(&ask.session);
        s.told.done = s.window.map(|w| (w, Instant::now()));
        if acted {
            s.told.acted = Some(Instant::now());
        }
        self.last = Some(Instant::now());
        reply
    }

    /// Wait for what follows of a call that is still being written; false when
    /// it is whole.
    fn next(&mut self, run: &mut Run, steps: &mut Vec<Value>, input: &mut Value) -> Result<bool> {
        let ask = run.ask;
        let Some(more) = &ask.more else { return Ok(false) };
        let had = steps.len();
        while steps.len() == had {
            match run.come.pop_front().map_or_else(|| more.recv_timeout(Duration::from_millis(15)), Ok) {
                Ok(Next::Step(step)) => steps.extend(steps_of(&json!({"steps": [step], "picture": input.get("picture")}))),
                Ok(Next::Not(why)) => return Err(why),
                Ok(Next::Whole(whole)) => {
                    let elsewhere = ["backend", "display"].iter().find(|k| whole.get(**k) != input.get(**k));
                    let elsewhere = elsewhere.map(|k| format!("\"{k}\" has to stand before the steps: they were done without it"));
                    *input = whole;
                    return elsewhere.map_or(Ok(false), Err);
                }
                Err(RecvTimeoutError::Timeout) => self.check(run)?,
                Err(RecvTimeoutError::Disconnected) => return Ok(false),
            }
        }
        Ok(true)
    }

    fn answer(&mut self, run: &mut Run) -> Reply {
        let mut input = run.ask.input.clone();
        let act = action(&input);
        let what = said(&input);
        let session = run.ask.session.clone();
        let fine = |text: String| Reply { text, quotes: true, shown: Shown { what: what.clone(), ..Shown::default() }, ..Reply::default() };
        let bad = |text: String| Reply { error: true, ..fine(sentence(&text)) };
        match act.as_str() {
            "state" | "find" => {
                let done = if act == "state" { self.state(run, &input) } else { self.find(run, &input) };
                return done.map_or_else(bad, |text| {
                    let (before, now) = self.heard(run, None);
                    fine(format!("{before}{}", and(text, &now)))
                });
            }
            "clipboard" if only_looks(&input) => return self.put(run, &input).map_or_else(bad, fine),
            "cursor" => {
                // Meccha's own, once it has one.
                let p = match self.desk.pointer() {
                    Ok(p) if self.moved => Pointer { x: self.own.0, y: self.own.1, ..p },
                    Ok(p) => p,
                    Err(e) => return bad(e),
                };
                let (x, y) = self.session(&session).frames.back().map_or((p.x, p.y), |f| f.1.back(p.x, p.y));
                return Reply { quotes: false, ..fine(format!("Cursor at {x}, {y} (in the latest picture; on the desktop {}, {}).", p.x, p.y)) };
            }
            "play" => {
                if std::mem::take(&mut self.halted) && !only_looks(&input) {
                    return bad(taken(&format!("pressed {STOP}")));
                }
                match self.person() {
                    Ok((p, _)) => run.theirs = p.window,
                    Err(e) => return bad(e),
                }
                return self.play(run, &input);
            }
            "screenshot" | "watch" => {
                return match if act == "watch" { self.film(run, &input) } else { self.screenshot(run, &input) } {
                    Ok((text, picture)) => {
                        let (before, now) = self.heard(run, None);
                        let shown = Shown { what: what.clone(), picture, ..Shown::default() };
                        run.watch.shown(&shown);
                        let text = with_notes(text, &mut run.notes);
                        Reply { shown, ..fine(format!("{before}{}", and(text, &now))) }
                    }
                    Err(e) => bad(e),
                };
            }
            _ => {}
        }
        // Everything else may change something: what was there before it.
        let mut steps = if act == "batch" { steps_of(&input) } else { vec![input.clone()] };
        // It is done while it is written: more may follow.
        let going = run.ask.more.is_some();
        if steps.is_empty() {
            return bad("batch needs steps: [{\"action\":\"click\",\"target\":\"File\"},{\"action\":\"click\",\"target\":\"Save\"}]".into());
        }
        let acts = going || !only_looks(&input);
        // Done and told at once: the next call follows before it matters.
        let brief = acts && get(&input, &["wait"]).is_some_and(|v| on_off(v) == Some(false));
        if acts {
            if std::mem::take(&mut self.halted) {
                return bad(taken(&format!("pressed {STOP}")));
            }
            match self.person() {
                Ok((p, _)) => run.theirs = p.window,
                Err(e) => return bad(e),
            }
        }
        let mut before = Before { view: self.session(&session).view.clone(), ..Before::default() };
        let all = match self.windows(&session) {
            Ok(w) => w,
            Err(e) => return bad(e),
        };
        if let Some(w) = if brief { None } else { self.current_of(&session, &all).ok() } {
            before.window = Some(w.id);
            before.glimpse = self.glance(&w);
            run.glimpse = Some((w.id, before.glimpse.clone()));
            // The first call of a session: what is there now is what changes.
            // Whoever works by picture is shown pictures.
            let by_picture = get(&input, &["since"]).is_some_and(|v| on_off(v) != Some(false));
            if acts && !by_picture && before.view.as_ref().is_none_or(|v| v.window != w.id) && action(&steps[0]) != "open" {
                before.view = self.look(&session, &w).ok();
            }
        }
        let mut told = Vec::new();
        let mut picture = None;
        let mut failed = None;
        let mut stays = None;
        let mut i = 0;
        crate::mark("hands ready");
        loop {
            if i < steps.len() && acts && run.ask.hold.load(Ordering::Relaxed) {
                stays = Some(hung::held(None, i, steps.len(), going));
                break;
            }
            if i == steps.len() {
                match self.next(run, &mut steps, &mut input) {
                    Ok(true) => {}
                    Ok(false) => break,
                    Err(e) if e == HELD => {
                        stays = Some(hung::held(None, i, steps.len(), true));
                        break;
                    }
                    Err(e) => {
                        told.push(sentence(&e));
                        failed = Some(e);
                        break;
                    }
                }
            }
            let step = &steps[i].clone();
            run.first = steps.iter().position(|s| !only_looks(s)) == Some(i);
            let name = action(step);
            crate::mark("step");
            let waits = |s: Option<&Value>| s.is_some_and(|s| action(s) == "wait");
            if !only_looks(step) && (going || waits(steps.get(i + 1))) {
                run.looked = self.current(&session).ok().map(|w| (w.id, self.glance(&w)));
                crate::mark("seen before");
            }
            let done = match name.as_str() {
                "state" => self.state(run, step),
                "find" => self.find(run, step),
                "wait" => self.wait(run, step).inspect(|_| {
                    // It named what it goes on with; the news tell of it.
                    if ["text", "window"].iter().any(|k| get(step, &[k]).is_some()) {
                        self.expects(&session);
                    }
                }),
                "clipboard" if only_looks(step) => self.put(run, step),
                "screenshot" => self.screenshot(run, step).map(|(text, p)| {
                    picture = p;
                    text
                }),
                _ => self.step(run, step),
            };
            let nth = if going || steps.len() > 1 { format!("{}. ", i + 1) } else { String::new() };
            match done {
                Ok(text) => {
                    told.push(format!("{nth}{}", with_notes(sentence(&text), &mut run.notes)));
                    if going || steps.len() > 1 {
                        run.watch.shown(&Shown { what: said(step), pointer: run.pointer, click: clicks(step), app: run.program.clone(), window: run.window, ..Shown::default() });
                    }
                }
                Err(e) if e.starts_with(HELD) => {
                    let how = e[HELD.len()..].trim_start_matches(['.', ' ']);
                    let how = if !how.is_empty() {
                        how.to_string()
                    } else if self.acted {
                        format!("\"{}\" had begun: look what came of it", said(step))
                    } else {
                        format!("\"{}\" was not done", said(step))
                    };
                    stays = Some(hung::held(Some(with_notes(how, &mut run.notes)), i, steps.len(), going));
                    break;
                }
                Err(e) => {
                    let left = steps.len() - i - 1;
                    let rest = if going { " Nothing after it was done.".into() } else if left > 0 { format!(" The {left} steps after it were not done.") } else { String::new() };
                    told.push(format!("{nth}{}{rest}", with_notes(sentence(&e), &mut run.notes)));
                    failed = Some(e);
                    break;
                }
            }
            // The next step finds what this one brought up.
            if (going || i + 1 < steps.len()) && !only_looks(step) && !brief && !waits(steps.get(i + 1)) {
                let w = self.current(&session).ok();
                match self.settle(run, w.as_ref(), Duration::from_millis(150)) {
                    // The next step is not begun.
                    Err(e) if e != HELD => {
                        failed = Some(e);
                        break;
                    }
                    _ => {}
                }
            }
            i += 1;
        }
        let what = if going { said(&json!({"action": "batch", "steps": steps})) } else { what.clone() };
        let brief = brief || acts && get(&input, &["wait"]).is_some_and(|v| on_off(v) == Some(false));
        self.loose();
        // At once: what the person wrote is waiting.
        if let Some(mut text) = stays {
            let done = merged(&told).join("\n");
            if !done.is_empty() {
                text.push_str(&format!("Before that:\n{done}\n"));
            }
            let shown = Shown { what, pointer: run.pointer, app: run.program.clone(), window: run.window, ..Shown::default() };
            run.watch.shown(&shown);
            return Reply { text, shown, quotes: true, ..Reply::default() };
        }
        let click = steps.iter().take(told.len()).rev().find(|s| !only_looks(s)).is_some_and(clicks);
        let mut text = merged(&told).join("\n");
        text.push('\n');
        let waited = steps.get(i.min(steps.len() - 1)).is_some_and(|s| action(s) == "wait");
        // Stopped, taken over, or nothing was done: nothing to look for. Who
        // waited in vain has to see why.
        if failed.as_deref().is_some_and(|e| e.starts_with(STOPPED) || e.starts_with("the person took over") || told.len() == 1 && run.pointer.is_none() && !waited && !run.surprised) {
            return Reply { error: true, ..fine(text) };
        }
        if brief && !run.surprised {
            self.quick = failed.is_none().then(|| (run.window, run.pointer, Instant::now()));
            // Nothing is looked for, but what came up by itself is said.
            if self.stirs(&session, None) {
                let (before, now) = self.heard(run, None);
                text.push_str(&before);
                text.push_str(&now);
            }
            let shown = Shown { what, pointer: run.pointer, click, picture, app: run.program.clone(), window: run.window, wait: None };
            run.watch.shown(&shown);
            return Reply { text, error: failed.is_some(), shown, quotes: true, ..Reply::default() };
        }
        // Whoever asked waits on: what has changed is told at the end.
        if act == "wait" && failed.is_some() && yes(&input, "more") {
            return Reply { error: true, ..fine(text) };
        }
        let mut shown = Shown { what: what.clone(), pointer: run.pointer, click, app: run.program.clone(), window: run.window, ..Shown::default() };
        let mut moving = false;
        if acts || waited {
            let w = self.current(&session).ok();
            // A list that ends with a wait is over when that is.
            if acts && !waited && !run.knows {
                match self.settle(run, w.as_ref(), PATIENCE) {
                    Ok(still) => moving = still,
                    // All was done; it only was not waited for what comes of it.
                    Err(e) if e == HELD => {}
                    Err(_) => return Reply { error: true, ..fine(text) },
                }
            }
            // Waited for something else, and it moves on: that is told too.
            if let Some(w) = w.as_ref().filter(|_| waited && failed.is_none() && !steps.iter().any(|s| yes(s, "change"))) {
                let was = self.glance(w);
                self.desk.next(Duration::from_millis(35));
                moving = differing(&was, &self.glance(w)) > 2;
            }
            // Only looked at from here on, and not for long when the person
            // has written.
            run.nearly = true;
            moving &= !run.ask.hold.load(Ordering::Relaxed);
            crate::mark("at rest");
            match self.news(run, &input, &before) {
                Ok((news, now)) => {
                    crate::mark("news");
                    text.push_str(&news);
                    let wanted = picture.is_none() && get(&input, &["screenshot_after"]).is_none_or(|v| on_off(v) != Some(false));
                    let mut facts = String::new();
                    // Who cannot see is told what moves all the same.
                    if let Some(w) = now.filter(|_| wanted && (run.ask.sees || moving)) {
                        let all = self.desk.windows().unwrap_or_default();
                        if let Ok((mut p, area)) = self.window_picture(&w, &all) {
                            if moving {
                                let first = (Instant::now(), p.clone());
                                match self.motion(run, first, None, false, |p| p.within(SIDE), &mut |h: &mut Self| h.window_picture(&w, &all).map(|p| p.0)) {
                                    Ok((last, moves)) => (p, facts) = (last, moves.said()),
                                    Err(e) if e == STOPPED => return Reply { error: true, ..fine(text) },
                                    // It is gone meanwhile: the last picture tells.
                                    Err(_) => {}
                                }
                                crate::mark("what moves");
                                text.push_str(&facts);
                                if !facts.is_empty() {
                                    self.session(&session).moved = Some(Instant::now());
                                    self.alive = Some((Some(w.id), Instant::now()));
                                }
                            }
                            if !run.ask.sees {
                                let p = self.give(&session, p, area, Some(&w));
                                text.push_str(&format!("Places are pixels of the window's picture ({}x{}).\n", p.w, p.h));
                            } else if let Some((news, part)) = self.since(&session, &input, &p, area, Some(&w)) {
                                text.push_str(&news);
                                picture = part;
                            } else {
                                let p = self.give(&session, p, area, Some(&w));
                                text.push_str(&format!("Picture {} of the window is attached ({}x{}): x and y are its pixels.\n", self.session(&session).count, p.w, p.h));
                                picture = Some(p);
                            }
                        }
                    }
                    if moving && facts.is_empty() {
                        text.push_str("(still moving)\n");
                    }
                }
                Err(e) => text.push_str(&format!("{e}\n")),
            }
        }
        if let (Some(p), Some(f)) = (shown.pointer, self.session(&session).frames.back().filter(|_| picture.is_some())) {
            shown.pointer = Some(f.1.back(p.0, p.1));
        }
        shown.picture = picture;
        crate::mark("picture");
        if !acts && !waited {
            let (before, now) = self.heard(run, None);
            text.push_str(&before);
            text.push_str(&now);
        }
        run.watch.shown(&shown);
        Reply { text, error: failed.is_some(), shown, quotes: true, ..Reply::default() }
    }
}

/// What a call finds before it acts.
#[derive(Default)]
struct Before {
    window: Option<u64>,
    view: Option<View>,
    glimpse: Vec<u8>,
}

/// Whether a step uses this kind of input.
fn uses(step: &Value, kind: &str) -> bool {
    match action(step).as_str() {
        "click" | "double" | "right" | "drag" => kind == "mouse",
        "scroll" => kind == "wheel",
        "key" => kind == "keys",
        "type" | "set" => kind == "text",
        _ => false,
    }
}

/// Keys the desktop takes, whatever is in front.
fn global(all: &[Vec<String>]) -> bool {
    let mac = cfg!(target_os = "macos");
    all.iter().any(|c| {
        let has = |k: &str| c.iter().any(|x| x == k);
        !mac && has("win") || has("alt") && (has("tab") || has("esc")) || has("ctrl") && has("alt") && has("delete") || mac && has("win") && (has("tab") || has("space")) || c.len() == 1 && has("printscreen")
    })
}

/// The name a program goes by before it runs.
fn opened_as(name: &str) -> String {
    if is_document(name) {
        return cap(name, 120);
    }
    let bare = name.trim_end_matches(".exe").trim_end_matches(".app");
    let mut c = bare.chars();
    c.next().map_or_else(String::new, |f| f.to_uppercase().collect::<String>() + c.as_str())
}

fn taken(how: &str) -> String {
    format!("the person took over: they {how}. Stopped, and every key and button is let go. Their work comes first: ask them, or wait until they are done, before you go on")
}

fn sentence(s: &str) -> String {
    let mut c = s.chars();
    let mut out = c.next().map_or_else(String::new, |f| f.to_uppercase().collect::<String>() + c.as_str());
    if !out.ends_with(['.', '\n', ':', '!', '?', ')', '"']) {
        out.push('.');
    }
    out
}

/// `more` on lines of its own.
fn and(text: String, more: &str) -> String {
    if more.is_empty() { text } else { format!("{}\n{more}", text.trim_end()) }
}

/// The number a text says, however it writes the point and whatever unit
/// stands behind it; none where it says something else ("10:30").
fn amount(text: &str) -> Option<f64> {
    let t = text.trim();
    let end = t.char_indices().find(|(i, c)| !(c.is_ascii_digit() || matches!(c, '.' | ',') || *i == 0 && matches!(c, '-' | '+'))).map_or(t.len(), |(i, _)| i);
    if t[end..].contains(|c: char| c.is_ascii_digit() || matches!(c, '%' | ':' | '/' | '-')) {
        return None;
    }
    let n = &t[..end];
    // A thousand and more, or one and a part: nobody can tell.
    if n.rsplit_once(',').is_some_and(|(_, after)| after.len() == 3) {
        return None;
    }
    if n.contains('.') { n.parse().ok() } else { n.replacen(',', ".", 1).parse().ok() }
}

/// Whether a field holds what was meant for it: fields write dates, numbers
/// and cards their own way, and some go on by themselves.
fn alike(now: &str, want: &str) -> bool {
    let bare = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect::<String>();
    let (n, w) = (bare(now), bare(want));
    if w.is_empty() || want.trim_start().starts_with('-') && !now.contains(['-', '\u{2212}']) {
        return squash(now) == squash(want);
    }
    if n == w {
        return true;
    }
    if w.contains(char::is_alphabetic) {
        return n.starts_with(&w);
    }
    // 3.2.2027 and 03.02.2027, 14 and 14.00.
    let groups = |s: &str| s.split(|c: char| !c.is_ascii_digit()).filter(|g| !g.is_empty()).map(|g| g.trim_start_matches('0').to_string()).collect::<Vec<_>>();
    let (n, w) = (groups(now), groups(want));
    n.len() >= w.len() && n[..w.len()] == w[..] && n[w.len()..].iter().all(String::is_empty)
}

/// Steps in a row that did the same are one line: `3 to 19. Clicked …`.
fn merged(told: &[String]) -> Vec<String> {
    let parts = |s: &str| s.split_once(". ").and_then(|(n, rest)| Some((n.parse::<usize>().ok()?, rest.to_string())));
    let mut out = Vec::new();
    let mut i = 0;
    while i < told.len() {
        let one = parts(&told[i]);
        let same = one.as_ref().map_or(1, |(_, rest)| told[i..].iter().take_while(|t| parts(t).is_some_and(|(_, r)| r == *rest)).count());
        match one {
            Some((n, rest)) if same > 2 => out.push(format!("{n} to {}. {rest}", n + same - 1)),
            _ => out.extend(told[i..i + same.max(1)].iter().cloned()),
        }
        i += same.max(1);
    }
    out
}

fn with_notes(mut text: String, notes: &mut Vec<String>) -> String {
    for n in notes.drain(..) {
        if text.ends_with('\n') {
            text.pop();
        }
        text.push_str(&format!(" ({n})"));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Pointer, Screen};
    use std::cell::RefCell;
    use std::rc::Rc;

    /// A desktop in memory: a window with a field and a button, and what is
    /// done to it.
    #[derive(Default)]
    struct State {
        windows: Vec<Window>,
        nodes: Vec<Node>,
        at: (i32, i32),
        steps: Vec<Step>,
        acts: Vec<String>,
        released: usize,
        /// The person's hand: the pointer jumps when this many questions
        /// about it have been asked.
        grabs: Option<usize>,
        clip: String,
        /// What windows make of input that is handed to them.
        takes: Option<Sent>,
        handed: Vec<Step>,
        /// Since when the person has been still, in milliseconds.
        idle: Option<u64>,
        stop: bool,
        /// The person holds a key.
        key: bool,
        /// A box shows only after so many ms that it was turned; and those
        /// that are still to show it.
        slow: u64,
        turned: Vec<(Instant, String)>,
        /// A click handed to a window is heeded.
        heeds: bool,
        /// Nobody tells whether what was handed over got there.
        vague: bool,
        /// Where a ball is, and a paddle that goes by the arrow keys.
        game: Option<(i32, i32)>,
        /// What came up in the game's picture and is no control yet.
        new: Option<Rect>,
        /// How far the list is rolled down that holds only what it shows.
        rolled: i32,
        /// A window that comes up when the list was asked for this often.
        late: Option<(usize, Window)>,
        /// What a slow reading gives: the rows of several moments.
        torn: Option<Vec<Node>>,
        /// Submenus that were not read, with what they hold; and which were.
        folds: Vec<(String, Vec<Node>)>,
        unfolded: Vec<String>,
        trouble: Option<String>,
        /// How the window is once something was pressed in it.
        next: Option<Vec<Node>>,
        /// An open list takes the person's keyboard.
        greedy: bool,
        /// What the person types can go its own way then, and whether it does.
        leaves: bool,
        left: bool,
        /// So many pictures more still show these controls.
        undrawn: (usize, Vec<Node>),
        /// A list that gets a new row every so many milliseconds, whose rows
        /// hand their controls on; since when, and how many so far.
        beat: Option<(Instant, u64, i32)>,
        /// The rows whose button was pressed.
        rows: Vec<String>,
        /// There are eighty rows with controls of their own, and reading them
        /// takes so many milliseconds.
        crowd: Option<u64>,
        /// The window tells what lies at a place.
        tells: bool,
        /// A row comes at the bottom in the middle of this reading from now.
        comes: usize,
        /// Below the view, and not read yet: one more is with every question.
        unread: Vec<Node>,
        /// The person writes after so many pieces of text, or moves of a drag.
        holds: Option<(usize, Arc<AtomicBool>)>,
        /// The screens, where there is not just one.
        screens: Vec<Rect>,
        /// Notices, and what windows other than the first say.
        hints: Vec<Window>,
        says: HashMap<u64, String>,
        /// What is painted on the desktop.
        paint: Vec<(Rect, [u8; 3])>,
        /// How bright a window is by itself.
        portraits: HashMap<u64, u8>,
        /// One more, from that moment on.
        drawn: Option<(Instant, (Rect, [u8; 3]))>,
        /// How often a window was read.
        reads: u32,
        /// From then on the picture is another one.
        turns: Option<Instant>,
    }

    impl State {
        /// Something is done; `had`: what was before it.
        fn went_on(&mut self, handed: bool, step: &Step) {
            let had = if handed { &self.handed } else { &self.steps };
            let drags = had.iter().rev().find(|s| matches!(s, Step::Down { .. } | Step::Up { .. })).is_some_and(|s| matches!(s, Step::Down { .. }));
            if let Some((n, hold)) = self.holds.as_mut().filter(|h| h.0 > 0 && (matches!(step, Step::Text { .. }) || drags && matches!(step, Step::Move { .. }))) {
                *n -= 1;
                hold.store(*n == 0, Ordering::Relaxed);
            }
        }
    }

    #[derive(Clone, Default)]
    struct Fake(Rc<RefCell<State>>);

    impl Desk for Fake {
        fn kind(&self) -> &'static str {
            "fake"
        }
        fn screens(&mut self) -> Result<Vec<Screen>> {
            let all = self.0.borrow().screens.clone();
            let all = if all.is_empty() { vec![Rect::new(0, 0, 2_000, 1_000)] } else { all };
            Ok(all.into_iter().enumerate().map(|(i, rect)| Screen { rect, main: i == 0, ..Screen::default() }).collect())
        }
        fn windows(&mut self) -> Result<Vec<Window>> {
            let mut s = self.0.borrow_mut();
            if let Some((left, w)) = s.late.take() {
                match left {
                    0 => s.windows.insert(0, w),
                    _ => s.late = Some((left - 1, w)),
                }
            }
            Ok(s.windows.clone())
        }
        fn tree(&mut self, window: u64, _: usize) -> Result<Tree> {
            self.goes_on();
            self.0.borrow_mut().reads += 1;
            let slow = self.0.borrow().crowd;
            if let Some(ms) = slow.filter(|_| window == 1) {
                // What comes meanwhile is not in it.
                let nodes = self.0.borrow().nodes.clone();
                std::thread::sleep(Duration::from_millis(ms));
                let mut s = self.0.borrow_mut();
                if s.comes == 1 {
                    s.nodes.extend(row(60, 80));
                }
                s.comes = s.comes.saturating_sub(1);
                return Ok(Tree { nodes, ..Tree::default() });
            }
            if let Some(nodes) = self.0.borrow().torn.clone().filter(|_| window == 1) {
                std::thread::sleep(ONE_MOMENT * 2);
                return Ok(Tree { nodes, ..Tree::default() });
            }
            let s = self.0.borrow();
            let said = s.says.get(&window).map(|t| Node { id: format!("says {window}"), role: "text".into(), name: t.clone(), ..Node::default() });
            let rest = if window == 1 { s.unread.len() } else { 0 };
            Ok(Tree { nodes: if window == 1 { s.nodes.clone() } else { said.into_iter().collect() }, rest, ..Tree::default() })
        }
        fn more(&mut self, window: u64, _: Duration) -> Result<usize> {
            let mut s = self.0.borrow_mut();
            if window == 1 && !s.unread.is_empty() {
                let one = s.unread.remove(0);
                s.nodes.push(one);
            }
            Ok(s.unread.len())
        }
        fn notices(&mut self) -> Result<Vec<Window>> {
            Ok(self.0.borrow().hints.clone())
        }
        fn unfold(&mut self, id: &str) -> Result<bool> {
            let mut s = self.0.borrow_mut();
            let Some(inside) = s.folds.iter().find(|f| f.0 == id).map(|f| f.1.clone()) else { return Ok(false) };
            if !s.unfolded.iter().any(|u| u == id) {
                s.nodes.extend(inside);
            }
            s.unfolded.push(id.into());
            Ok(true)
        }
        fn trouble(&mut self) -> Option<String> {
            self.0.borrow_mut().trouble.take()
        }
        fn portrait(&mut self, window: u64) -> Result<Option<Picture>> {
            Ok(self.0.borrow().portraits.get(&window).map(|b| {
                let mut p = Picture::new(300, 300);
                p.rgb[..30_000].fill(*b);
                p
            }))
        }
        fn node(&mut self, id: &str) -> Result<Option<Node>> {
            self.goes_on();
            Ok(self.0.borrow().nodes.iter().find(|n| n.id == id).cloned())
        }
        fn under(&mut self, window: u64, x: i32, y: i32, _: &str) -> Result<Option<Vec<Node>>> {
            self.goes_on();
            let s = self.0.borrow();
            Ok((s.tells && window == 1).then(|| s.nodes.iter().rev().chain(&s.nodes[..1]).filter(|n| n.id == "w" || n.rect.holds(x, y)).cloned().collect()))
        }
        fn focus(&mut self) -> Result<Focus> {
            Ok(Focus { window: 1, node: self.0.borrow().nodes.iter().find(|n| n.focused).cloned(), secret: false })
        }
        fn grabs(&mut self, id: &str) -> Result<bool> {
            Ok(self.0.borrow().greedy && matches!(id, "m" | "c"))
        }
        fn leave_keys(&mut self, opens: Option<u64>) -> Result<bool> {
            let mut s = self.0.borrow_mut();
            s.left = s.leaves && opens.is_some();
            Ok(s.leaves)
        }
        fn act(&mut self, id: &str, act: &Act) -> Result<bool> {
            self.goes_on();
            let mut s = self.0.borrow_mut();
            let left = if s.left { " beside their keys" } else { "" };
            s.acts.push(format!("{id} {act:?}{left}"));
            if let (Act::Press, Some(at), true) = (act, id.strip_prefix('b'), s.beat.is_some()) {
                let row = s.nodes.iter().find(|n| n.id == format!("t{at}")).map(|n| n.name.clone()).unwrap_or_default();
                s.rows.push(row);
                return Ok(true);
            }
            match act {
                Act::Toggle => {
                    let at = Instant::now() + Duration::from_millis(s.slow);
                    s.turned.push((at, id.into()));
                }
                Act::Focus => s.nodes.iter_mut().for_each(|n| n.focused = n.id == id),
                Act::Open(open) if s.leaves => {
                    s.nodes.retain(|n| !matches!(n.id.as_str(), "e1" | "e2"));
                    s.nodes.iter_mut().filter(|n| n.id == id).for_each(|n| n.open = Some(*open));
                    if *open {
                        for (id, name, y) in [("e1", "Blue", 420), ("e2", "Red", 440)] {
                            s.nodes.push(Node { id: id.into(), depth: 2, role: "menu item".into(), name: name.into(), can: vec![Can::Press], rect: Rect::new(10, y, 80, 20), ..Node::default() });
                        }
                    }
                }
                Act::Set(t) if s.nodes.iter().any(|n| n.id == id && (n.role != "combo box" || n.can(Can::Set))) => s.nodes.iter_mut().filter(|n| n.id == id).for_each(|n| n.value = Some(t.clone())),
                Act::Press if s.next.is_some() => s.nodes = s.next.take().unwrap_or_default(),
                Act::Press => s.nodes.push(Node { id: "done".into(), depth: 1, role: "text".into(), name: "Saved it".into(), ..Node::default() }),
                Act::Scroll { down, .. } if id == "l" => {
                    s.rolled = (s.rolled + down).clamp(0, 30);
                    let from = s.rolled;
                    s.nodes.iter_mut().filter(|n| n.role == "list item").enumerate().for_each(|(i, n)| (n.id, n.name) = (format!("r{}", from + i as i32), format!("Row {}", from + i as i32)));
                }
                _ => return Ok(false),
            }
            Ok(true)
        }
        fn capture(&mut self, area: Rect) -> Result<Picture> {
            let mut p = Picture::new(area.w as u32, area.h as u32);
            let late = {
                let mut s = self.0.borrow_mut();
                let is = s.undrawn.0 > 0;
                s.undrawn.0 = s.undrawn.0.saturating_sub(1);
                is.then(|| s.undrawn.1.clone())
            };
            let game = self.0.borrow().game;
            if let Some((ball, paddle)) = game {
                let mut s = self.0.borrow_mut();
                let down = |key: &str| s.handed.iter().rev().find_map(|h| match h {
                    Step::Press { key: k } if k == key => Some(true),
                    Step::Let { key: k } if k == key => Some(false),
                    _ => None,
                }) == Some(true);
                let paddle = paddle + 10 * (down("right") as i32 - down("left") as i32);
                s.game = Some((ball, paddle));
                let new = s.new.map(|r| (r, [90, 90, 90]));
                for (r, c) in [(Rect::new(ball, 300, 12, 12), [255, 0, 0]), (Rect::new(paddle, 500, 80, 10), [0, 200, 0])].into_iter().chain(new) {
                    let r = Rect::new(r.x - area.x, r.y - area.y, r.w, r.h);
                    for y in r.y.max(0)..(r.y + r.h).min(area.h) {
                        for x in r.x.max(0)..(r.x + r.w).min(area.w) {
                            let at = (y * area.w + x) as usize * 3;
                            p.rgb[at..at + 3].copy_from_slice(&c);
                        }
                    }
                }
                return Ok(p);
            }
            // Every click leaves a trace.
            let s = self.0.borrow();
            let clicks = |all: &[Step]| all.iter().filter(|s| matches!(s, Step::Up { .. })).count();
            let n = clicks(&s.steps) + if s.heeds { clicks(&s.handed) } else { 0 };
            p.rgb.iter_mut().take(n * 300).for_each(|b| *b = 255);
            for (r, c) in s.paint.iter().chain(s.drawn.iter().filter(|d| d.0 <= Instant::now()).map(|d| &d.1)) {
                let r = Rect::new(r.x - area.x, r.y - area.y, r.w, r.h).meet(&Rect::new(0, 0, area.w, area.h));
                for y in r.y..r.y + r.h {
                    for x in r.x..r.x + r.w {
                        let at = (y * area.w + x) as usize * 3;
                        p.rgb[at..at + 3].copy_from_slice(c);
                    }
                }
            }
            if s.turns.is_some_and(|t| Instant::now() >= t) {
                p.rgb.iter_mut().take(3_000).for_each(|b| *b = 200);
            }
            // Of the eighty rows each looks different.
            for t in late.as_ref().unwrap_or(&s.nodes).iter().filter(|n| s.crowd.is_some() && n.id.starts_with('t')) {
                let n = t.id[1..].parse::<u32>().unwrap();
                let color = [60 + n % 8 * 24, 60 + n / 8 % 8 * 24, 60 + n / 64 % 8 * 24].map(|c| c as u8);
                let r = Rect::new(t.rect.x - area.x, t.rect.y - area.y, t.rect.w, t.rect.h).meet(&Rect::new(0, 0, area.w, area.h));
                for y in r.y..r.y + r.h {
                    let at = (y * area.w + r.x) as usize * 3;
                    p.rgb[at..at + r.w as usize * 3].chunks_mut(3).for_each(|p| p.copy_from_slice(&color));
                }
            }
            Ok(p)
        }
        fn person(&mut self) -> Result<Person> {
            let s = self.0.borrow();
            Ok(Person { window: s.windows.iter().find(|w| w.front).map_or(0, |w| w.id), idle: s.idle, stop: s.stop, key: Some(s.key), ..Person::default() })
        }
        fn takes(&mut self, _: u64, _: Option<&str>, _: &Step) -> Result<Sent> {
            Ok(self.0.borrow().takes.unwrap_or(Sent::No))
        }
        fn sure(&self) -> bool {
            !self.0.borrow().vague
        }
        fn deliver(&mut self, _: u64, _: Option<&str>, steps: &[Step]) -> Result<()> {
            let mut s = self.0.borrow_mut();
            for step in steps {
                s.went_on(true, step);
                s.handed.push(step.clone());
            }
            Ok(())
        }
        fn glimpse(&mut self, _: Rect) -> Result<Vec<u8>> {
            Ok(vec![self.0.borrow().rolled as u8 * 8; 9])
        }
        fn pointer(&mut self) -> Result<Pointer> {
            let mut s = self.0.borrow_mut();
            if let Some(n) = &mut s.grabs {
                *n = n.saturating_sub(1);
                if *n == 0 {
                    s.at = (1_500, 900);
                    s.grabs = None;
                }
            }
            Ok(Pointer { x: s.at.0, y: s.at.1, hidden: false, esc: false })
        }
        fn input(&mut self, steps: &[Step]) -> Result<()> {
            self.goes_on();
            let mut s = self.0.borrow_mut();
            for step in steps {
                s.went_on(false, step);
                if let (Step::Down { .. }, true) = (step, s.crowd.is_some()) {
                    let at = s.at;
                    let row = s.nodes.iter().find(|n| n.role == "button" && n.id != "s" && n.id != "d" && n.rect.holds(at.0, at.1)).map(|n| format!("Request {}", &n.id[1..]));
                    s.rows.extend(row);
                }
                if let Step::Move { x, y } = step {
                    s.at = (*x, *y);
                }
                if let Step::Text { text } = step {
                    s.nodes.iter_mut().filter(|n| n.focused).for_each(|n| n.value = Some(n.value.clone().unwrap_or_default() + text));
                }
                s.steps.push(step.clone());
            }
            Ok(())
        }
        fn window(&mut self, id: u64, what: WindowDo) -> Result<()> {
            let mut s = self.0.borrow_mut();
            match what {
                WindowDo::Focus => s.windows.iter_mut().for_each(|w| w.front = w.id == id),
                WindowDo::Close => s.windows.retain(|w| w.id != id),
                _ => {}
            }
            Ok(())
        }
        fn open(&mut self, name: &str, _: &[String]) -> Result<()> {
            self.0.borrow_mut().windows.insert(0, Window { id: 9, program: opened_as(name), pid: 9, front: true, rect: Rect::new(0, 0, 300, 300), ..Window::default() });
            Ok(())
        }
        fn clipboard(&mut self) -> Result<String> {
            Ok(self.0.borrow().clip.clone())
        }
        fn set_clipboard(&mut self, text: &str) -> Result<()> {
            self.0.borrow_mut().clip = text.into();
            Ok(())
        }
        fn own(&mut self) -> Vec<u32> {
            vec![77]
        }
        fn release(&mut self) {
            self.0.borrow_mut().released += 1;
        }
    }

    /// Allows these programs.
    struct Only(&'static [&'static str]);

    impl Watch for Only {
        fn may(&mut self, program: &str, _: &Value) -> Result<()> {
            if self.0.contains(&program) { Ok(()) } else { Err(format!("not in {program}")) }
        }
        fn shown(&mut self, _: &Shown) {}
    }

    fn desk() -> (Hands, Fake) {
        let fake = Fake::default();
        {
            let mut s = fake.0.borrow_mut();
            let w = |id: u64, title: &str, program: &str, at: Rect| Window { id, title: title.into(), program: program.into(), pid: id as u32, rect: at, ..Window::default() };
            s.windows = vec![Window { front: true, ..w(1, "Letter", "Writer", Rect::new(0, 0, 800, 600)) }, Window { pid: 77, ..w(2, "sh", "Terminal", Rect::new(900, 0, 400, 400)) }, w(3, "Vault", "1Password", Rect::new(900, 500, 300, 300))];
            let n = |id: &str, depth: usize, role: &str, name: &str, y: i32| Node { id: id.into(), depth, role: role.into(), name: name.into(), rect: Rect::new(10, y, 100, 20), ..Node::default() };
            s.nodes = vec![
                n("w", 0, "window", "Letter", 0),
                Node { can: vec![Can::Set], value: Some(String::new()), ..n("f", 1, "text box", "Title", 40) },
                Node { secret: true, ..n("p", 1, "password box", "Password", 70) },
                Node { can: vec![Can::Press], ..n("s", 1, "button", "Save", 100) },
                Node { disabled: true, can: vec![Can::Press], ..n("d", 1, "button", "Send", 130) },
            ];
        }
        (Hands::new(Box::new(fake.clone())), fake)
    }

    fn call(h: &mut Hands, input: Value) -> Reply {
        h.run(&Ask { session: "a".into(), input, sees: true, pointer: true, shared: Shared::Idle, stop: Arc::default(), hold: Arc::default(), more: None }, &mut Only(&["Writer", "Paint"]))
    }

    #[test]
    fn a_call_goes_by_many_names() {
        for (said, is) in [("left_click", "click"), ("double_click", "double"), ("Press", "key"), ("launch", "open"), ("", "state"), ("move", "hover"), ("close", "window"), ("zoom", "screenshot"), ("nonsense", "nonsense")] {
            assert_eq!(action(&json!({"action": said})), is, "{said}");
        }
        assert_eq!(said(&json!({"action": "drag", "x": 1, "y": 2, "to": "Bin"})), "Drag at 1, 2 to Bin");
        assert_eq!(said(&json!({"action": "maximize", "window": "Paint"})), "Maximise Paint");
        assert_eq!(keys_of(&json!({"keys": ["ctrl", "s"]})).unwrap().len(), 1);
        assert_eq!(keys_of(&json!({"keys": ["down", "enter"]})).unwrap().len(), 2);
    }

    #[test]
    fn a_control_does_it_by_itself_and_the_answer_says_what_changed() {
        let (mut h, d) = desk();
        let r = call(&mut h, json!({"action": "state"}));
        assert!(r.text.contains("w1 Writer \"Letter\", in front") && r.text.contains("Meccha itself") && r.text.contains("[1] text box \"Title\""), "{}", r.text);
        let r = call(&mut h, json!({"action": "click", "target": "Save"}));
        assert!(!r.error && r.text.contains("Clicked [3] button \"Save\"") && r.text.contains("+ Saved it"), "{}", r.text);
        assert_eq!(d.0.borrow().acts, ["s Press"]);
        assert!(d.0.borrow().steps.is_empty(), "no mouse was needed");
        assert!(r.shown.picture.is_some() && r.shown.pointer == Some((60, 110)) && r.shown.click);
        let r = call(&mut h, json!({"action": "click", "target": 3, "by": "mouse", "screenshot_after": false}));
        assert!(!r.error && r.shown.picture.is_none(), "{}", r.text);
        assert!(d.0.borrow().steps.contains(&Step::Move { x: 60, y: 110 }) && r.text.contains("shared mouse"), "{}", r.text);
        assert_eq!(d.0.borrow().at, (0, 0), "the person's pointer is where it was");
    }

    #[test]
    fn what_was_put_in_is_read_back_as_the_program_holds_it() {
        assert_eq!([amount("9.5"), amount("9,5 m"), amount(" 14"), amount("-3")], [Some(9.5), Some(9.5), Some(14.0), Some(-3.0)]);
        assert!(["10:30", "50 %", "03.02.2027", "1.234,5", "1,234", "", "x"].iter().all(|t| amount(t).is_none()));
        for (now, want, is) in [("Ada", "Ada", true), ("03.02.2027", "3.2.2027", true), ("03.02.2027", "03022027", true), ("14.00", "14", true), ("10", "1", false), ("Hamburg", "Ham", true), ("", "Ada", false), ("Ada", "", false), ("", "", true), ("1.0", "9.5", false), ("5", "-5", false), ("", "*", false)] {
            assert_eq!(alike(now, want), is, "{now} {want}");
        }
        let (mut h, d) = desk();
        // Its field says 9.5 and the program still has 1.
        d.0.borrow_mut().nodes.push(Node { id: "n".into(), depth: 1, role: "spinner".into(), name: "Length".into(), value: Some("1.0".into()), number: Some(1.0), range: Some((1.0, 60.0)), can: vec![Can::Set], rect: Rect::new(10, 160, 100, 20), ..Node::default() });
        let r = call(&mut h, json!({"action": "set", "target": "Length", "value": 9.5}));
        assert!(r.error && r.text.contains("did not take over \"9.5\": it still holds \"1\". It takes 1 to 60"), "{}", r.text);
        assert!(d.0.borrow().steps.contains(&Step::Press { key: "tab".into() }), "left as a person leaves it");
    }

    #[test]
    fn a_place_is_in_the_latest_picture_and_the_answer_names_what_lies_there() {
        let (mut h, d) = desk();
        call(&mut h, json!({"action": "screenshot", "window": "Letter"}));
        call(&mut h, json!({"action": "screenshot", "region": [0, 90, 200, 40]}));
        let done = d.0.borrow().steps.len();
        let r = call(&mut h, json!({"action": "click", "x": 60, "y": 5_000}));
        assert!(r.error && r.text.contains("lies outside picture 2 (") && d.0.borrow().steps.len() == done, "{}", r.text);
        call(&mut h, json!({"action": "state"}));
        call(&mut h, json!({"action": "screenshot", "window": "Letter"}));
        let r = call(&mut h, json!({"action": "click", "x": 60, "y": 110}));
        assert!(!r.error && r.text.contains("Clicked [3] button \"Save\""), "{}", r.text);
        let r = call(&mut h, json!({"action": "click", "x": 700, "y": 500}));
        assert!(r.text.contains("could not be looked up"), "{}", r.text);
        // The same again and again is one step and one line.
        let downs = |d: &Fake| d.0.borrow().steps.iter().filter(|s| matches!(s, Step::Down { count: 1, .. })).count();
        let had = downs(&d);
        let r = call(&mut h, json!({"action": "click", "x": 60, "y": 110, "times": 5}));
        assert!(!r.error && r.text.contains("button \"Save\" 5 times") && downs(&d) == had + 5, "{}", r.text);
        let r = call(&mut h, json!({"action": "batch", "steps": vec!["click 60,110"; 4]}));
        assert!(!r.error && r.text.contains("1 to 4. Clicked [3]") && !r.text.contains("2. Clicked"), "{}", r.text);
    }

    // The words and the pixels of a kept picture say the same, whether it was
    // made smaller for the model or a part of it was shown larger.
    #[test]
    fn what_was_given_out_is_kept_whole_with_its_words() {
        let (mut h, d) = desk();
        let red = [200, 0, 0];
        {
            let mut s = d.0.borrow_mut();
            s.screens = vec![Rect::new(0, 0, 3_000, 1_500)];
            s.windows.truncate(1);
            s.windows[0].rect = Rect::new(0, 0, 3_000, 1_500);
            s.paint = vec![(Rect::new(10, 100, 100, 20), red)];
        }
        call(&mut h, json!({"action": "state"}));
        for (ask, full) in [(json!({"action": "screenshot", "window": "Letter"}), Some(3_000)), (json!({"action": "screenshot", "window": "Letter", "region": [0, 0, 200, 100]}), None)] {
            let r = call(&mut h, ask);
            let k = r.kept.last().unwrap_or_else(|| panic!("{}", r.text));
            assert!(r.text.contains(&format!("Picture {}", k.number)), "{}", r.text);
            assert_eq!(k.of, "Writer \"Letter\"");
            assert!(full.is_none_or(|w| k.picture.w == w && k.seen.0 < w), "{} seen at {:?}", k.picture.w, k.seen);
            let at = k.words.iter().find(|(w, _)| w == "Save").unwrap().1;
            let (kx, ky) = (k.picture.w as f64 / k.seen.0 as f64, k.picture.h as f64 / k.seen.1 as f64);
            let (x, y) = at.center();
            let color = |x: i32, y: i32| {
                let i = ((y as f64 * ky) as usize * k.picture.w as usize + (x as f64 * kx) as usize) * 3;
                [k.picture.rgb[i], k.picture.rgb[i + 1], k.picture.rgb[i + 2]]
            };
            assert_eq!(color(x, y), red, "{at:?}");
            assert_ne!(color(x, at.y + at.h + at.h / 2), red);
            assert_ne!(color(at.x + at.w + at.h, y), red);
        }
    }

    #[test]
    fn a_desktop_with_a_window_that_is_only_the_persons_is_not_kept() {
        let (mut h, d) = desk();
        let r = call(&mut h, json!({"action": "screenshot"}));
        assert!(r.kept.is_empty(), "{:?}", r.kept.iter().map(|k| k.number).collect::<Vec<_>>());
        d.0.borrow_mut().windows.retain(|w| w.program != "1Password");
        // A chat that is taken up again goes on counting.
        counted("taken up", "a chat", 40);
        // A helper of the same chat goes on in the same row.
        counted("its helper", "a chat", 0);
        for (session, number) in [("taken up", 41), ("its helper", 42), ("taken up", 43)] {
            let ask = Ask { session: session.into(), input: json!({"action": "screenshot"}), sees: true, pointer: true, shared: Shared::Idle, stop: Arc::default(), hold: Arc::default(), more: None };
            let r = h.run(&ask, &mut Only(&["Writer"]));
            assert_eq!(r.kept.iter().map(|k| k.number).collect::<Vec<_>>(), [number], "{}", r.text);
            assert!(r.text.contains(&format!("Picture {number}")), "{}", r.text);
        }
    }

    #[test]
    fn a_window_that_heeds_what_it_is_handed_needs_no_mouse() {
        let (mut h, d) = desk();
        (d.0.borrow_mut().takes, d.0.borrow_mut().heeds) = (Some(Sent::Perhaps), true);
        let click = json!({"action": "click", "target": "Save", "by": "mouse"});
        let r = call(&mut h, click.clone());
        assert!(!r.error && d.0.borrow().steps.is_empty() && !d.0.borrow().handed.is_empty(), "{}", r.text);
        // One that does not is worked with the shared mouse, the next time at once.
        let (mut h, d) = desk();
        d.0.borrow_mut().takes = Some(Sent::Perhaps);
        let r = call(&mut h, click.clone());
        assert!(!r.error && r.text.contains("shared mouse") && !d.0.borrow().steps.is_empty(), "{}", r.text);
        let handed = d.0.borrow().handed.iter().filter(|s| matches!(s, Step::Down { .. })).count();
        call(&mut h, click);
        assert_eq!(d.0.borrow().handed.iter().filter(|s| matches!(s, Step::Down { .. })).count(), handed);
    }

    #[test]
    fn a_button_that_stays_in_is_set_by_its_name() {
        let (mut h, d) = desk();
        d.0.borrow_mut().nodes.push(Node { id: "t".into(), depth: 1, role: "toggle button".into(), name: "Pause".into(), checked: Some(true), can: vec![Can::Toggle], rect: Rect::new(10, 160, 100, 20), ..Node::default() });
        let r = call(&mut h, json!({"action": "set", "target": "Pause", "value": true}));
        assert!(!r.error && r.text.contains("is checked"), "{}", r.text);
    }

    #[test]
    fn a_box_that_is_slow_to_show_it_is_not_turned_back() {
        // The last one shows it only after nobody waits any more.
        for (slow, there) in [(0, true), (400, true), (3_000, false)] {
            let (mut h, d) = desk();
            d.0.borrow_mut().slow = slow;
            d.0.borrow_mut().nodes.push(Node { id: "t".into(), depth: 1, role: "checkbox".into(), name: "Loud".into(), checked: Some(false), can: vec![Can::Toggle], rect: Rect::new(10, 160, 100, 20), ..Node::default() });
            let r = call(&mut h, json!({"action": "set", "target": "Loud", "value": true}));
            assert_eq!(d.0.borrow().acts.iter().filter(|a| *a == "t Toggle").count(), 1, "{slow}: {}", r.text);
            assert!(r.error != there && r.text.contains(if there { "is checked" } else { "not known whether it changed" }), "{slow}: {}", r.text);
            std::thread::sleep(Duration::from_millis(if there { 0 } else { 1_200 }));
            // It is as it was wanted, and stays so when it is asked for again.
            let r = call(&mut h, json!({"action": "set", "target": "Loud", "value": true}));
            assert!(!r.error && r.text.contains("is checked"), "{slow}: {}", r.text);
            assert_eq!(d.0.borrow().acts.iter().filter(|a| *a == "t Toggle").count(), 1, "{slow}: {}", r.text);
        }
    }

    #[test]
    fn nothing_is_pressed_with_their_keyboard_while_they_hold_a_key() {
        let (mut h, d) = desk();
        d.0.borrow_mut().key = true;
        let r = call(&mut h, json!({"action": "key", "keys": "ctrl+s", "by": "shared"}));
        assert!(r.error && r.text.contains("person holds a key down themselves"), "{}", r.text);
        assert!(!d.0.borrow().steps.iter().any(|s| matches!(s, Step::Press { .. })), "{:?}", d.0.borrow().steps);
        d.0.borrow_mut().key = false;
        let r = call(&mut h, json!({"action": "key", "keys": "ctrl+s", "by": "shared"}));
        assert!(!r.error, "{}", r.text);
    }

    #[test]
    fn a_click_that_rests_on_nothing_says_so() {
        for heeds in [true, false] {
            let (mut h, d) = desk();
            (d.0.borrow_mut().takes, d.0.borrow_mut().heeds, d.0.borrow_mut().vague) = (Some(Sent::Yes), heeds, true);
            for _ in 0..2 {
                let r = call(&mut h, json!({"action": "click", "target": "Save", "by": "mouse", "wait": false}));
                assert!(!r.error && r.text.contains("not known whether it arrived") != heeds, "{}", r.text);
            }
            // The person's mouse is not used for it unasked.
            assert!(d.0.borrow().steps.is_empty());
        }
    }

    /// Requests with a button and a field each, the newest on top. `kept`:
    /// a row's controls stay its own; else those on top get the new words.
    fn requests(d: &Fake, all: &[i32], kept: bool) {
        let mut s = d.0.borrow_mut();
        s.nodes.truncate(5);
        for (i, r) in all.iter().enumerate() {
            let (id, y) = (if kept { *r } else { i as i32 }, 200 + i as i32 * 30);
            let node = |kind: &str, role: &str, name: &str, x: i32| Node { id: format!("{kind}{id}"), depth: 1, role: role.into(), name: name.into(), rect: Rect::new(x, y, 80, 20), ..Node::default() };
            s.nodes.push(node("t", "text", &format!("Request {r}"), 10));
            s.nodes.push(Node { can: vec![Can::Set], value: Some(String::new()), ..node("f", "text box", "Note", 100) });
            s.nodes.push(Node { can: vec![Can::Press], ..node("b", "button", "Accept", 200) });
        }
    }

    #[test]
    fn a_row_that_comes_between_changes_nobody_elses_button() {
        for kept in [true, false] {
            let index = |text: &str, what: &str| {
                let row = text.lines().skip_while(|l| !l.contains("Request 39")).find(|l| l.contains(what)).unwrap_or_else(|| panic!("{text}"));
                row.split(['[', ']']).nth(1).unwrap().parse::<u32>().unwrap()
            };
            let own = |kind: &str, at: i32| format!("{kind}{}", if kept { 39 } else { at });
            let (mut h, d) = desk();
            requests(&d, &[39, 38, 37], kept);
            let text = call(&mut h, json!({"action": "state"})).text;
            let (accept, note) = (index(&text, "Accept"), index(&text, "Note"));
            requests(&d, &[41, 40, 39, 38, 37], kept);
            let r = call(&mut h, json!({"action": "click", "target": accept}));
            assert!(!r.error && r.text.contains("\"Accept\" (Request 39)"), "{}", r.text);
            assert!(d.0.borrow().acts.contains(&format!("{} Press", own("b", 2))), "{:?}", d.0.borrow().acts);
            // Typing into its field, two steps later in one call.
            requests(&d, &[39, 38, 37], kept);
            let text = call(&mut h, json!({"action": "state"})).text;
            assert_eq!(index(&text, "Note"), note, "{text}");
            requests(&d, &[40, 39, 38, 37], kept);
            let r = call(&mut h, json!({"action": "batch", "steps": [{"action": "set", "target": note, "value": "a"}, {"action": "set", "target": note, "value": "yes"}]}));
            assert!(!r.error && r.text.contains("(Request 39)"), "{}", r.text);
            let s = d.0.borrow();
            let holds: Vec<&str> = s.nodes.iter().filter(|n| n.value.as_deref() == Some("yes")).map(|n| n.id.as_str()).collect();
            assert_eq!(holds, [own("f", 1)]);
            drop(s);
            // One that is there no more is not replaced by its neighbour.
            requests(&d, &[39, 38], kept);
            call(&mut h, json!({"action": "state"}));
            requests(&d, &[41, 40], kept);
            let before = d.0.borrow().acts.len();
            let r = call(&mut h, json!({"action": "click", "target": accept}));
            assert!(r.error && r.text.contains("(Request 39) is gone") && r.text.contains("Request 41"), "{}", r.text);
            assert_eq!(d.0.borrow().acts.len(), before);
        }
    }

    impl Fake {
        fn goes_on(&self) {
            {
                let mut s = self.0.borrow_mut();
                let (now, all) = (Instant::now(), std::mem::take(&mut s.turned));
                let (due, wait): (Vec<_>, Vec<_>) = all.into_iter().partition(|t| t.0 <= now);
                s.turned = wait;
                for (_, id) in due {
                    s.nodes.iter_mut().filter(|n| n.id == id).for_each(|n| n.checked = n.checked.map(|c| !c));
                }
            }
            let Some((since, ms, had)) = self.0.borrow().beat else { return };
            let now = (since.elapsed().as_millis() as u64 / ms) as i32;
            if now != had {
                if self.0.borrow().crowd.is_some() {
                    crowd(self, 140 + now);
                } else {
                    requests(self, &(0..8).map(|i| 40 + now - i).collect::<Vec<_>>(), false);
                }
                self.0.borrow_mut().beat = Some((since, ms, now));
            }
        }
    }

    #[test]
    fn in_a_list_that_goes_on_by_itself_the_moment_is_chosen() {
        let began = |ms: u64| {
            let (h, d) = desk();
            requests(&d, &[40, 39, 38, 37, 36, 35, 34, 33], false);
            d.0.borrow_mut().beat = Some((Instant::now(), ms, 0));
            (h, d)
        };
        let accept = |h: &mut Hands, row: i32| {
            call(h, json!({"action": "state"}));
            std::thread::sleep(Duration::from_millis(450));
            call(h, json!({"action": "click", "target": format!("Accept Request {row}")}))
        };
        // Time enough: right after a new row, and the one that was meant.
        let (mut h, d) = began(400);
        for i in 0..3 {
            let row = 40 + d.0.borrow().beat.unwrap().2;
            let r = accept(&mut h, row);
            assert!(!r.error && r.text.contains(&format!("(Request {row})")) && r.text.contains("both times"), "{}", r.text);
            let s = d.0.borrow();
            assert_eq!((s.rows.len(), s.rows.last()), (i + 1, Some(&format!("Request {row}"))), "{}", r.text);
        }
        // Too quick for anybody to be sure of the row.
        let (mut h, d) = began(70);
        call(&mut h, json!({"action": "state"}));
        std::thread::sleep(Duration::from_millis(100));
        let row = 40 + d.0.borrow().beat.unwrap().2;
        let r = call(&mut h, json!({"action": "click", "target": format!("Accept Request {row}")}));
        assert!(r.error && r.text.contains("Nothing was pressed") && r.text.contains("filter"), "{}", r.text);
        assert!(d.0.borrow().rows.is_empty());
    }

    /// Eighty rows close together, the newest on top, each with controls of its
    /// own.
    fn crowd(d: &Fake, newest: i32) {
        let mut s = d.0.borrow_mut();
        s.nodes.truncate(5);
        s.nodes.extend((0..80).flat_map(|i| row(newest - i, i)));
    }

    /// The words and the button of request `r`, so far down.
    fn row(r: i32, down: i32) -> [Node; 2] {
        let node = |kind: &str, role: &str, name: &str, x: i32| Node { id: format!("{kind}{r}"), depth: 1, role: role.into(), name: name.into(), rect: Rect::new(x, 60 + down * 6, 80, 6), ..Node::default() };
        [node("t", "text", &format!("Request {r}"), 300), Node { can: vec![Can::Press], ..node("b", "button", "Accept", 400) }]
    }

    /// A row that comes below the others while they are read moves none of
    /// them: nothing in what was read says that it is there. Without asking
    /// what lies at the place it is pressed, though the picture showed nothing
    /// there; that is shown too, or this would prove nothing.
    #[test]
    fn only_asking_what_lies_at_the_place_finds_a_row_that_moved_no_other() {
        let mut pressed = [0, 0];
        for tells in [false, true] {
            for comes in 1..=5 {
                let (mut h, d) = desk();
                crowd(&d, 140);
                d.0.borrow_mut().crowd = Some(0);
                call(&mut h, json!({"action": "screenshot", "window": "Letter"}));
                {
                    let mut s = d.0.borrow_mut();
                    (s.tells, s.comes) = (tells, comes);
                }
                let r = call(&mut h, json!({"action": "click", "x": 440, "y": 543}));
                let got = d.0.borrow().rows.clone();
                println!("asks: {tells}, comes in reading {comes}: {got:?} was pressed: {}", r.text.lines().next().unwrap_or(""));
                pressed[usize::from(tells)] += got.len();
            }
        }
        assert!(pressed[0] > 0, "without asking nothing went wrong: this test proves nothing");
        assert_eq!(pressed[1], 0);
    }

    /// Reading the list takes longer than until the next row, so that what
    /// was read is never what is there.
    #[test]
    fn a_row_that_came_while_the_list_was_read_is_not_pressed_unseen() {
        for tells in [false, true] {
            let (mut h, d) = desk();
            crowd(&d, 140);
            {
                let mut s = d.0.borrow_mut();
                (s.crowd, s.tells, s.beat) = (Some(1_100), tells, Some((Instant::now(), 700, 0)));
            }
            call(&mut h, json!({"action": "screenshot", "window": "Letter"}));
            for y in [63, 69] {
                let had = d.0.borrow().rows.len();
                let r = call(&mut h, json!({"action": "click", "x": 440, "y": y}));
                let got = d.0.borrow().rows[had..].to_vec();
                assert!(got.iter().all(|row| r.text.contains(&format!("({row})"))), "{got:?} was pressed at {y}: {}", r.text);
                assert!(r.error || !got.is_empty(), "{}", r.text);
            }
        }
    }

    /// One that stands still is pressed where the picture shows it, and what
    /// has no name too, also where the window tells what lies at a place.
    #[test]
    fn a_place_is_judged_by_what_lies_there_now() {
        let (mut h, d) = desk();
        crowd(&d, 140);
        {
            let mut s = d.0.borrow_mut();
            (s.crowd, s.tells) = (Some(0), true);
        }
        call(&mut h, json!({"action": "screenshot", "window": "Letter"}));
        let r = call(&mut h, json!({"action": "click", "x": 440, "y": 69}));
        assert!(!r.error && r.text.contains("(Request 139)") && d.0.borrow().rows == ["Request 139"], "{}", r.text);
        let r = call(&mut h, json!({"action": "click", "x": 700, "y": 300}));
        assert!(!r.error && r.text.contains("no control has a name") && d.0.borrow().rows.len() == 1, "{}", r.text);
        // From a picture of a part, shown larger, and from one with marks.
        call(&mut h, json!({"action": "screenshot", "window": "Letter"}));
        let r = call(&mut h, json!({"action": "screenshot", "window": "Letter", "region": [300, 60, 200, 60]}));
        let k = r.shown.picture.as_ref().unwrap().w as f64 / 200.0;
        let r = call(&mut h, json!({"action": "click", "x": 140.0 * k, "y": 15.0 * k}));
        assert!(!r.error && r.text.contains("(Request 138)"), "{}", r.text);
        call(&mut h, json!({"action": "screenshot", "window": "Letter", "marks": true}));
        let r = call(&mut h, json!({"action": "click", "x": 440, "y": 81}));
        assert!(!r.error && r.text.contains("(Request 137)") && d.0.borrow().rows.len() == 3, "{}", r.text);
    }

    /// What a picture showed at a place is pressed where it is now, not what
    /// lies there now; what is gone is not replaced by another.
    #[test]
    fn a_place_means_what_the_picture_showed_there() {
        for tells in [false, true] {
            let (mut h, d) = desk();
            crowd(&d, 140);
            {
                let mut s = d.0.borrow_mut();
                (s.crowd, s.tells, s.beat) = (Some(0), tells, Some((Instant::now(), 3_600_000, 0)));
            }
            call(&mut h, json!({"action": "screenshot", "window": "Letter"}));
            crowd(&d, 143);
            let r = call(&mut h, json!({"action": "click", "x": 440, "y": 69}));
            assert!(!r.error && r.text.contains("(Request 139)") && r.text.contains("it is 18 px further down now"), "{}", r.text);
            assert_eq!(d.0.borrow().rows, ["Request 139"]);
            // By an older picture, in a window that has been read since.
            crowd(&d, 150);
            let r = call(&mut h, json!({"action": "click", "x": 440, "y": 63, "picture": 1}));
            assert!(!r.error && r.text.contains("(Request 140)") && d.0.borrow().rows.len() == 2, "{}", r.text);
            // Gone: a picture of what was there, and no press.
            crowd(&d, 400);
            let r = call(&mut h, json!({"action": "click", "x": 440, "y": 69, "picture": 1}));
            assert!(r.error && r.text.contains("not in view any more") && !r.beside.is_empty() && d.0.borrow().rows.len() == 2, "{}", r.text);
        }
    }

    /// A program says where its rows are before it has drawn them there. The
    /// row that has just moved in is not taken for the one that is still to be
    /// seen at that place: it is waited for the drawing, or nothing is done.
    #[test]
    fn a_row_that_is_not_drawn_yet_is_not_taken_for_another() {
        for late in [3, 1_000_000] {
            let (mut h, d) = desk();
            crowd(&d, 139);
            {
                let mut s = d.0.borrow_mut();
                (s.crowd, s.tells, s.beat) = (Some(0), true, Some((Instant::now(), 3_600_000, 0)));
            }
            // It goes on, as two looks tell.
            call(&mut h, json!({"action": "state", "window": "Letter"}));
            crowd(&d, 140);
            call(&mut h, json!({"action": "state", "window": "Letter"}));
            call(&mut h, json!({"action": "screenshot", "window": "Letter"}));
            {
                let mut s = d.0.borrow_mut();
                s.undrawn = (late, s.nodes.clone());
            }
            crowd(&d, 141);
            let r = call(&mut h, json!({"action": "click", "x": 440, "y": 69}));
            let rows = d.0.borrow().rows.clone();
            if late == 3 {
                assert!(!r.error && rows == ["Request 139"], "{rows:?}: {}", r.text);
            } else {
                assert!(r.error && r.text.contains("showed another one than") && rows.is_empty(), "{rows:?}: {}", r.text);
            }
        }
    }

    /// A list that was read before is not read again for a press by place,
    /// and not for the answer that what was meant is gone.
    #[test]
    fn a_place_in_a_long_list_needs_no_reading_of_it() {
        let (mut h, d) = desk();
        crowd(&d, 140);
        {
            let mut s = d.0.borrow_mut();
            (s.crowd, s.tells, s.beat) = (Some(0), true, Some((Instant::now(), 3_600_000, 0)));
        }
        call(&mut h, json!({"action": "state", "window": "Letter"}));
        call(&mut h, json!({"action": "screenshot", "window": "Letter"}));
        crowd(&d, 143);
        d.0.borrow_mut().reads = 0;
        let r = call(&mut h, json!({"action": "click", "x": 440, "y": 69, "wait": false}));
        assert!(!r.error && r.text.contains("(Request 139)") && d.0.borrow().rows == ["Request 139"], "{}", r.text);
        // Only for what stands around it, which the rules judge a press by.
        assert!(d.0.borrow().reads <= 1, "read {} times", d.0.borrow().reads);
        d.0.borrow_mut().reads = 0;
        let r = call(&mut h, json!({"action": "click", "x": 440, "y": 75, "picture": 1, "wait": false}));
        assert!(!r.error && r.text.contains("(Request 138)") && d.0.borrow().reads <= 1, "read {} times: {}", d.0.borrow().reads, r.text);
        call(&mut h, json!({"action": "state", "window": "Letter"}));
        crowd(&d, 400);
        d.0.borrow_mut().reads = 0;
        let r = call(&mut h, json!({"action": "click", "x": 440, "y": 69, "picture": 1}));
        assert!(r.error && r.text.contains("not in view any more") && r.shown.picture.is_some(), "{}", r.text);
        // Once at most, as it was at rest until then.
        assert!(d.0.borrow().reads <= 1 && d.0.borrow().rows.len() == 2, "read {} times", d.0.borrow().reads);
    }

    /// The agent that looks right after a quick click is not shown the screen
    /// from before it, or it would click there again.
    #[test]
    fn a_picture_right_after_a_quick_click_shows_what_came_of_it() {
        let (mut h, d) = desk();
        let quick = json!({"action": "click", "x": 700, "y": 300, "wait": false});
        let shot = json!({"action": "screenshot", "window": "Letter"});
        call(&mut h, shot.clone());
        call(&mut h, quick.clone());
        d.0.borrow_mut().drawn = Some((Instant::now() + Duration::from_millis(60), (Rect::new(690, 290, 20, 20), [255, 0, 0])));
        let r = call(&mut h, shot.clone());
        let red = |r: &Reply| r.shown.picture.as_ref().is_some_and(|p| p.rgb[(300 * p.w as usize + 700) * 3..][..3] == [255, 0, 0]);
        assert!(red(&r) && !r.text.contains("Nothing is new"), "{}", r.text);
        // Nothing comes of it: that is said, and not waited for long.
        call(&mut h, quick);
        let began = Instant::now();
        let r = call(&mut h, shot);
        assert!(r.text.contains("Nothing is new at the place of your last act") && began.elapsed() < Duration::from_secs(1), "{}", r.text);
    }

    /// The same where the program names nothing, by the look of the lines.
    #[test]
    fn a_line_without_a_name_is_pressed_where_it_is_now() {
        let lines = |d: &Fake, all: &[u8]| {
            let line = |(i, n): (usize, &u8)| (Rect::new(300, 200 + i as i32 * 20, 60, 12), [*n, 255 - *n, 90]);
            d.0.borrow_mut().paint = all.iter().enumerate().map(line).collect();
        };
        let pressed = |d: &Fake| {
            let s = d.0.borrow();
            let down = s.steps.iter().rposition(|s| matches!(s, Step::Down { .. }))?;
            s.steps[..down].iter().rev().find_map(|s| if let Step::Move { x, y } = s { Some((*x, *y)) } else { None })
        };
        let shades: Vec<u8> = (0..10).map(|i| i * 24 + 10).collect();
        let (mut h, d) = desk();
        lines(&d, &shades[2..]);
        call(&mut h, json!({"action": "screenshot", "window": "Letter"}));
        lines(&d, &shades);
        let r = call(&mut h, json!({"action": "click", "x": 330, "y": 266}));
        assert!(!r.error && r.text.contains("it is 40 px further down now"), "{}", r.text);
        assert_eq!(pressed(&d), Some((330, 306)));
        // Twice: nobody knows which.
        let had = d.0.borrow().steps.len();
        let twice: Vec<u8> = shades.iter().copied().chain([shades[5]]).collect();
        lines(&d, &twice);
        let r = call(&mut h, json!({"action": "click", "x": 330, "y": 266, "picture": 1}));
        assert!(r.error && r.text.contains("2 times") && d.0.borrow().steps.len() == had, "{}", r.text);
        // Gone, while the others are there.
        let without: Vec<u8> = shades.iter().copied().filter(|s| *s != shades[5]).collect();
        lines(&d, &without);
        let r = call(&mut h, json!({"action": "click", "x": 330, "y": 266, "picture": 1}));
        assert!(r.error && r.text.contains("not in view any more") && d.0.borrow().steps.len() == had, "{}", r.text);
        // A ball that flies is no list: the place counts.
        lines(&d, &shades[4..5]);
        call(&mut h, json!({"action": "screenshot", "window": "Letter"}));
        d.0.borrow_mut().paint[0].0.y += 33;
        let r = call(&mut h, json!({"action": "click", "x": 330, "y": 206}));
        assert!(!r.error && pressed(&d) == Some((330, 206)), "{}", r.text);
    }

    #[test]
    fn a_list_that_goes_on_in_the_moment_of_the_press_is_told_of() {
        let (mut h, d) = desk();
        requests(&d, &[41, 40, 39], false);
        let after = d.0.borrow().nodes.clone();
        requests(&d, &[40, 39, 38], false);
        call(&mut h, json!({"action": "state"}));
        d.0.borrow_mut().next = Some(after);
        let r = call(&mut h, json!({"action": "click", "target": "Accept Request 39"}));
        assert!(r.text.contains("another row may have got it") && r.text.contains("\"Request 40\" now"), "{}", r.text);
        // One that stays as it was needs no word.
        let r = call(&mut h, json!({"action": "click", "target": "Accept Request 39"}));
        assert!(!r.error && !r.text.contains("another row"), "{}", r.text);
    }

    /// To read a submenu makes its program fill it, and may hang it: that is
    /// done for the one that is wanted, and for no other.
    #[test]
    fn a_submenu_is_read_when_it_is_wanted() {
        let entry = |id: &str, name: &str, open: Option<bool>| Node { id: id.into(), depth: 1, role: "menu item".into(), name: name.into(), away: true, open, can: vec![Can::Press], ..Node::default() };
        let menus = |d: &Fake| {
            let mut s = d.0.borrow_mut();
            s.nodes.extend([entry("m1", "File > New", None), entry("m2", "File > Share", Some(false)), entry("m3", "File > Recent", Some(false))]);
            s.folds = vec![("m2".into(), vec![entry("n1", "File > Share > Mail", None), entry("n2", "File > Share > More", Some(false))]), ("n2".into(), vec![entry("o1", "File > Share > More > Notes", None)]), ("m3".into(), Vec::new())];
        };
        let pressed = |d: &Fake| d.0.borrow().acts.iter().filter(|a| a.ends_with("Press")).cloned().collect::<Vec<_>>();
        let (mut h, d) = desk();
        menus(&d);
        call(&mut h, json!({"action": "state"}));
        let r = call(&mut h, json!({"action": "find", "query": "Postcard"}));
        assert!(r.error && r.text.contains("not looked into") && r.text.contains("File > Share") && r.text.contains("File > Recent"), "{}", r.text);
        assert!(d.0.borrow().unfolded.is_empty(), "looking opened {:?}", d.0.borrow().unfolded);
        // A click tells what it holds, and presses nothing.
        let r = call(&mut h, json!({"action": "click", "target": "File > Share"}));
        assert!(!r.error && r.text.contains("holds these entries") && r.text.contains("File > Share > Mail"), "{}", r.text);
        assert!(pressed(&d).is_empty() && d.0.borrow().unfolded == ["m2"], "{:?}", d.0.borrow().acts);
        let r = call(&mut h, json!({"action": "click", "target": "File > Recent"}));
        assert!(r.error && r.text.contains("holds no entries now") && pressed(&d).is_empty(), "{}", r.text);
        // Named with its way it is found at once, however deep it lies.
        let (mut h, d) = desk();
        menus(&d);
        let r = call(&mut h, json!({"action": "click", "target": "File > Share > More > Notes"}));
        assert!(!r.error && pressed(&d) == ["o1 Press"] && d.0.borrow().unfolded == ["m2", "n2"], "{}: {:?}", r.text, d.0.borrow().unfolded);
    }

    /// What the system did not do is said with the answer, and once.
    #[test]
    fn a_system_that_hangs_is_told_of() {
        let (mut h, d) = desk();
        d.0.borrow_mut().trouble = Some("The picture came late.".into());
        assert!(call(&mut h, json!({"action": "screenshot"})).text.contains("The picture came late."));
        assert!(!call(&mut h, json!({"action": "screenshot"})).text.contains("The picture came late."));
    }

    #[test]
    fn a_list_or_menu_that_would_take_the_persons_keys_stays_shut() {
        let (mut h, d) = desk();
        let entry = |id: &str, role: &str, name: &str, depth: usize| Node { id: id.into(), depth, role: role.into(), name: name.into(), away: depth > 1, can: vec![Can::Press], rect: if depth > 1 { Rect::default() } else { Rect::new(10, 400, 80, 20) }, ..Node::default() };
        {
            let mut s = d.0.borrow_mut();
            (s.greedy, s.idle) = (true, Some(0));
            s.nodes.push(entry("m", "menu", "Tools", 1));
            s.nodes.push(entry("m1", "menu item", "Wipe board", 2));
            s.nodes.push(Node { value: Some("Red".into()), can: vec![Can::Open], open: Some(false), ..entry("c", "combo box", "Color", 1) });
            s.nodes.push(entry("c1", "menu item", "Red", 2));
            s.nodes.push(entry("c2", "menu item", "Blue", 2));
            let mut next = s.nodes.clone();
            next.iter_mut().filter(|n| n.id == "c").for_each(|n| n.value = Some("Blue".into()));
            s.next = Some(next);
        }
        call(&mut h, json!({"action": "state"}));
        // They type in another program all the while.
        d.0.borrow_mut().windows.iter_mut().for_each(|w| w.front = w.id == 2);
        let r = call(&mut h, json!({"action": "set", "target": "Color", "value": "Blue"}));
        assert!(!r.error && r.text.contains("Chose \"Blue\""), "{}", r.text);
        let r = call(&mut h, json!({"action": "click", "target": "Tools"}));
        assert!(!r.error && r.text.contains("the menu need not open") && r.text.contains("Wipe board"), "{}", r.text);
        let r = call(&mut h, json!({"action": "click", "target": "Wipe board"}));
        assert!(!r.error, "{}", r.text);
        let s = d.0.borrow();
        assert!(s.acts.contains(&"c2 Press".to_string()) && s.acts.contains(&"m1 Press".to_string()), "{:?}", s.acts);
        assert!(!s.acts.iter().any(|a| a.contains("Open") || a == "m Press"), "{:?}", s.acts);
    }

    /// Entries that are there only while it is open: what they type meanwhile
    /// goes to their own window, from before it opens until it is shut, also
    /// when nothing comes of it.
    #[test]
    fn what_they_type_while_a_list_is_open_goes_to_their_window() {
        for value in ["Blue", "Green"] {
            let (mut h, d) = desk();
            {
                let mut s = d.0.borrow_mut();
                (s.greedy, s.leaves, s.idle) = (true, true, Some(0));
                s.nodes.push(Node { id: "c".into(), depth: 1, role: "combo box".into(), name: "Color".into(), value: Some("Red".into()), can: vec![Can::Open], open: Some(false), rect: Rect::new(10, 400, 80, 20), ..Node::default() });
                let mut next = s.nodes.clone();
                next.iter_mut().filter(|n| n.id == "c").for_each(|n| n.value = Some("Blue".into()));
                s.next = Some(next);
                s.windows.iter_mut().for_each(|w| w.front = w.id == 2);
            }
            let began = Instant::now();
            let r = call(&mut h, json!({"action": "set", "target": "Color", "value": value}));
            let s = d.0.borrow();
            assert_eq!((r.error, s.left), (value == "Green", false), "{}", r.text);
            assert!(r.text.contains(if r.error { "It has: \"Blue\"" } else { "Chose \"Blue\"" }), "{}", r.text);
            let opened = s.acts.iter().position(|a| a == "c Open(true) beside their keys").unwrap_or_else(|| panic!("{:?}: {}", s.acts, r.text));
            assert!(s.acts[opened..].iter().all(|a| a.ends_with("beside their keys")) && s.steps.is_empty(), "{:?}", s.acts);
            assert_eq!(s.acts.last().map(String::as_str), Some(if r.error { "c Open(false) beside their keys" } else { "e1 Press beside their keys" }), "{:?}", s.acts);
            // For a pause of theirs nobody waits.
            assert!(began.elapsed() < Duration::from_secs(5), "{:?}", began.elapsed());
        }
    }

    /// What is out of view may not be read yet when it is needed.
    #[test]
    fn entries_that_were_not_read_yet_are_known_before_a_list_is_opened() {
        let entry = |id: String, role: &str, name: &str, depth: usize, away: bool| Node { id, depth, role: role.into(), name: name.into(), away, can: vec![Can::Press], rect: if away { Rect::default() } else { Rect::new(10, 400, 80, 20) }, ..Node::default() };
        let list = || Node { value: Some("Red".into()), can: vec![Can::Open], open: Some(false), ..entry("c".into(), "combo box", "Color", 1, false) };
        let many = || (0..60).map(|i| entry(format!("s{i}"), "menu item", &format!("Shade {i}"), 2, true));

        // It would take the person's keys, and they type all the while.
        let (mut h, d) = desk();
        {
            let mut s = d.0.borrow_mut();
            (s.greedy, s.idle) = (true, Some(0));
            s.nodes.push(list());
            s.unread = many().chain([entry("c2".into(), "menu item", "Blue", 2, true)]).collect();
            let mut next: Vec<Node> = s.nodes.iter().chain(&s.unread).cloned().collect();
            next.iter_mut().filter(|n| n.id == "c").for_each(|n| n.value = Some("Blue".into()));
            s.next = Some(next);
        }
        call(&mut h, json!({"action": "state"}));
        assert!(!d.0.borrow().unread.is_empty(), "a look does not wait for what is out of view");
        d.0.borrow_mut().windows.iter_mut().for_each(|w| w.front = w.id == 2);
        let r = call(&mut h, json!({"action": "set", "target": "Color", "value": "Blue"}));
        assert!(!r.error && r.text.contains("Chose \"Blue\""), "{}", r.text);
        assert!(!d.0.borrow().acts.iter().any(|a| a.contains("Open")), "{:?}", d.0.borrow().acts);

        // Entries that cannot be known without opening it stay unknown while
        // they type: what they write would go into the menu. A short pause
        // changes nothing in that.
        for idle in [0, 1_500] {
            let (mut h, d) = desk();
            {
                let mut s = d.0.borrow_mut();
                (s.greedy, s.idle) = (true, Some(idle));
                s.nodes.push(Node { open: Some(false), ..entry("m".into(), "menu item", "Tools", 1, false) });
                s.windows.iter_mut().for_each(|w| w.front = w.id == 2);
            }
            let r = call(&mut h, json!({"action": "click", "target": "Tools"}));
            assert!(r.error && r.text.contains("was not opened: its entries could not be read"), "{}", r.text);
            let s = d.0.borrow();
            assert!(!s.acts.iter().any(|a| a.starts_with("m ")) && s.steps.is_empty(), "{:?}", s.acts);
        }

        // Another list's entry that is read late is not one of this list.
        let (mut h, d) = desk();
        {
            let mut s = d.0.borrow_mut();
            s.nodes.push(list());
            let other = entry("l2".into(), "list", "Others", 1, true);
            s.unread = many().chain([other, entry("o1".into(), "list item", "Blue", 2, true)]).collect();
        }
        let r = call(&mut h, json!({"action": "set", "target": "Color", "value": "Blue"}));
        assert!(r.error && !d.0.borrow().acts.iter().any(|a| a.starts_with("o1")), "{}: {:?}", r.text, d.0.borrow().acts);
    }

    #[test]
    fn a_window_that_moves_while_it_is_read_is_read_as_it_is() {
        let (mut h, d) = desk();
        requests(&d, &[39, 38, 37], true);
        call(&mut h, json!({"action": "screenshot", "window": "Letter"}));
        // Its row was still on its way when it was read, so that nothing
        // seemed to be where the button is.
        let mut torn = d.0.borrow().nodes.clone();
        torn.iter_mut().filter(|n| n.id.ends_with("38")).for_each(|n| n.rect.y -= 25);
        d.0.borrow_mut().torn = Some(torn);
        let r = call(&mut h, json!({"action": "click", "x": 240, "y": 240}));
        assert!(!r.error && r.text.contains("\"Accept\" (Request 38)"), "{}", r.text);
        // A gap in a window that rests is a place like any other.
        d.0.borrow_mut().torn = None;
        d.0.borrow_mut().nodes.retain(|n| n.id != "b38");
        let r = call(&mut h, json!({"action": "click", "x": 240, "y": 240}));
        assert!(!r.error && r.text.contains("could not be looked up"), "{}", r.text);
    }

    #[test]
    fn a_list_takes_no_entry_of_another_list() {
        let (mut h, d) = desk();
        {
            let mut s = d.0.borrow_mut();
            let node = |id: &str, depth, role: &str, name: &str, y| Node { id: id.into(), depth, role: role.into(), name: name.into(), rect: Rect::new(10, y, 100, 20), can: vec![Can::Press], ..Node::default() };
            let list = Node { value: Some("Red".into()), can: vec![Can::Open], ..node("c", 1, "combo box", "Color", 200) };
            s.nodes.extend([list, node("c1", 2, "list item", "Red", 220), node("l", 1, "list", "Others", 240), node("o1", 2, "list item", "Blue", 240)]);
        }
        let r = call(&mut h, json!({"action": "set", "target": "Color", "value": "Blue"}));
        assert!(r.error && !d.0.borrow().acts.iter().any(|a| a.starts_with("o1")), "{}: {:?}", r.text, d.0.borrow().acts);
    }

    #[test]
    fn a_row_out_of_view_is_looked_for_in_its_list() {
        let (mut h, d) = desk();
        {
            let mut s = d.0.borrow_mut();
            let row = |i: i32| Node { id: format!("r{i}"), depth: 2, role: "list item".into(), name: format!("Row {i}"), rect: Rect::new(10, 200 + i * 20, 100, 20), can: vec![Can::Press], ..Node::default() };
            let list = Node { id: "l".into(), depth: 1, role: "list".into(), name: "Rows".into(), rect: Rect::new(10, 200, 100, 60), ..Node::default() };
            s.nodes.extend([list, row(0), row(1), row(2)]);
        }
        let r = call(&mut h, json!({"action": "click", "target": "Row 17"}));
        assert!(!r.error && r.text.contains("\"Row 17\"") && d.0.borrow().acts.contains(&"r17 Press".to_string()), "{}", r.text);
        // What is nowhere leaves the list as it was, and says where it looked.
        let was = d.0.borrow().rolled;
        let r = call(&mut h, json!({"action": "click", "target": "Row 99"}));
        assert!(r.error && r.text.contains("Looked through list \"Rows\" too.") && d.0.borrow().rolled == was, "{}", r.text);
    }

    #[test]
    fn the_person_and_meccha_do_not_step_on_each_other() {
        let (mut h, d) = desk();
        // They are typing in this very window.
        d.0.borrow_mut().idle = Some(5);
        let r = call(&mut h, json!({"action": "click", "target": "Save"}));
        assert!(r.error && r.text.contains("is working in Writer right now") && d.0.borrow().acts.is_empty(), "{}", r.text);
        assert!(call(&mut h, json!({"action": "state"})).text.contains("The person is in w1 Writer \"Letter\", now: leave it to them"));
        // In another one: the control does it, the mouse has to wait.
        d.0.borrow_mut().windows.iter_mut().for_each(|w| w.front = w.id == 2);
        let r = call(&mut h, json!({"action": "click", "window": "Letter", "target": "Save"}));
        assert!(!r.error && d.0.borrow().acts == ["s Press"], "{}", r.text);
        let r = call(&mut h, json!({"action": "click", "window": "Letter", "target": "Save", "by": "shared"}));
        assert!(r.error && r.text.contains("the person is using their mouse") && d.0.borrow().steps.is_empty(), "{}", r.text);
        // They pause: their window has the front again afterwards.
        d.0.borrow_mut().idle = Some(5_000);
        let r = call(&mut h, json!({"action": "click", "window": "Letter", "target": "Save", "by": "shared"}));
        assert!(!r.error && !d.0.borrow().steps.is_empty(), "{}", r.text);
        assert!(d.0.borrow().windows.iter().all(|w| w.front == (w.id == 2)));
        // The stop keys end everything, whatever is in front.
        d.0.borrow_mut().stop = true;
        let r = call(&mut h, json!({"action": "click", "window": "Letter", "target": "Save"}));
        assert!(r.error && r.text.contains(STOP), "{}", r.text);
    }

    #[test]
    fn the_shared_mouse_is_asked_for_and_can_be_kept() {
        for (shared, says) in [(Shared::Ask, "the person is asked for theirs"), (Shared::Never, "keeps theirs to themselves")] {
            let (mut h, d) = desk();
            let r = h.run(&Ask { session: "a".into(), input: json!({"action": "click", "target": "Save", "by": "mouse"}), sees: false, pointer: true, shared, stop: Arc::default(), hold: Arc::default(), more: None }, &mut Only(&["Writer"]));
            assert!(r.error && r.text.contains(says) && d.0.borrow().steps.is_empty(), "{}", r.text);
        }
    }

    #[test]
    fn what_came_up_unseen_is_looked_at_first() {
        let (mut h, d) = desk();
        call(&mut h, json!({"action": "state"}));
        let dialog = |id: u64| Window { id, title: "Replace it?".into(), program: "Writer".into(), pid: 1, front: false, rect: Rect::new(100, 100, 200, 100), ..Window::default() };
        d.0.borrow_mut().windows.insert(0, dialog(8));
        let batch = json!({"action": "batch", "steps": ["click \"Save\"", "key enter"]});
        let r = call(&mut h, batch.clone());
        assert!(r.error && r.text.contains("had not seen") && r.text.contains("Replace it?") && r.text.contains("The 1 steps after it"), "{}", r.text);
        assert!(d.0.borrow().acts.is_empty() && d.0.borrow().steps.is_empty(), "nothing was done blindly");
        // Now it is known.
        d.0.borrow_mut().takes = Some(Sent::Yes);
        let r = call(&mut h, json!({"action": "click", "window": "Letter", "target": "Save"}));
        assert!(!r.error, "{}", r.text);
        // A step that names it has foreseen it.
        d.0.borrow_mut().windows.insert(0, Window { title: "Sure?".into(), ..dialog(10) });
        let r = call(&mut h, json!({"action": "key", "window": "Sure?", "keys": "enter"}));
        assert!(!r.error, "{}", r.text);
    }

    #[test]
    fn a_window_is_told_of_whenever_it_comes_up() {
        let dialog = Window { id: 8, title: "Replace it?".into(), program: "Writer".into(), pid: 1, rect: Rect::new(100, 100, 200, 100), ..Window::default() };
        let in_vain = json!({"action": "batch", "steps": [{"action": "wait", "change": true, "seconds": 0.02}]});
        for first in [json!({"action": "click", "target": "Save"}), json!({"action": "screenshot"}), json!({"action": "find", "text": "Save"}), json!({"action": "state"}), in_vain.clone()] {
            let mut moments = 0;
            loop {
                let (mut h, d) = desk();
                call(&mut h, json!({"action": "state"}));
                d.0.borrow_mut().late = Some((moments, dialog.clone()));
                let mut said = call(&mut h, first.clone()).text;
                // Not in this call any more: between it and the next.
                let between = d.0.borrow_mut().late.take().is_some();
                if between {
                    d.0.borrow_mut().windows.insert(0, dialog.clone());
                }
                let r = call(&mut h, in_vain.clone());
                assert!(r.error && r.text.contains("Nothing changed") && r.shown.picture.is_some(), "who waits in vain sees how things stand: {}", r.text);
                said.push_str(&r.text);
                assert!(said.contains("Replace it?"), "it came up at moment {moments} of {first}, and nobody said so: {said}");
                moments += 1;
                if between {
                    break;
                }
            }
            assert!(moments > 1, "during it and after it: {first}");
        }
    }

    #[test]
    fn steps_are_done_while_more_of_them_are_written() {
        let go = |h: &mut Hands, first: Value, then: Vec<Next>| {
            let (to, more) = std::sync::mpsc::channel();
            then.into_iter().for_each(|n| to.send(n).unwrap());
            drop(to);
            h.run(&Ask { session: "a".into(), input: json!({"action": "batch", "steps": [first]}), sees: false, pointer: true, shared: Shared::Idle, stop: Arc::default(), hold: Arc::default(), more: Some(more) }, &mut Only(&["Writer"]))
        };
        let step = |s: &str| Next::Step(json!(s));
        let (mut h, d) = desk();
        let r = go(&mut h, json!("click \"Save\""), vec![step("# and again"), step("click \"Save\""), Next::Whole(json!({"action": "batch", "steps": []}))]);
        assert!(!r.error && r.text.contains("1. ") && r.text.contains("2. "), "{}", r.text);
        assert_eq!(d.0.borrow().acts, ["s Press", "s Press"]);
        // The reply broke off: what was whole is done.
        assert!(!go(&mut h, json!("click \"Save\""), vec![]).error);
        assert_eq!(d.0.borrow().acts.len(), 3);
        for (then, why) in [(vec![Next::Not("not agreed".into()), step("click \"Save\"")], "ot agreed"), (vec![step("click \"Send\""), step("click \"Save\"")], "Nothing after it was done"), (vec![Next::Whole(json!({"display": ":9"}))], "before the steps")] {
            let before = d.0.borrow().acts.len();
            let r = go(&mut h, json!("click \"Save\""), then);
            assert!(r.error && r.text.contains(why), "{}", r.text);
            assert_eq!(d.0.borrow().acts.len(), before + 1, "{}", r.text);
        }
    }

    #[test]
    fn typing_goes_into_the_field_and_never_into_a_secret_one() {
        let (mut h, d) = desk();
        let r = call(&mut h, json!({"action": "type", "target": "Title", "text": "Grüße an alle, die das lesen"}));
        assert!(!r.error && r.text.contains("= \"Grüße an alle, die das lesen\""), "{}", r.text);
        for input in [json!({"action": "type", "target": "Password", "text": "x"}), json!({"action": "set", "target": "Password", "value": "x"})] {
            let r = call(&mut h, input);
            assert!(r.error && r.text.contains("password field"), "{}", r.text);
        }
        d.0.borrow_mut().nodes.iter_mut().for_each(|n| n.focused = n.id == "p");
        let r = call(&mut h, json!({"action": "type", "text": "x"}));
        assert!(r.error && r.text.contains("only the person"), "{}", r.text);
        let r = call(&mut h, json!({"action": "set", "fields": {"Title": "New", "Nowhere": 1}}));
        assert!(r.error && r.text.contains("Nowhere") && r.text.contains("Before that: Set [1]"), "{}", r.text);
        let r = call(&mut h, json!({"action": "click", "target": "Send"}));
        assert!(r.error && r.text.contains("disabled"), "{}", r.text);
    }

    #[test]
    fn what_is_the_persons_stays_theirs() {
        let (mut h, _) = desk();
        for (window, why) in [("Terminal", "Meccha itself"), ("1Password", "passwords")] {
            for input in [json!({"action": "type", "window": window, "text": "x"}), json!({"action": "key", "window": window, "keys": "enter"}), json!({"action": "window", "window": window, "do": "close"})] {
                let r = call(&mut h, input);
                assert!(r.error && r.text.contains(why), "{}", r.text);
            }
        }
        call(&mut h, json!({"action": "screenshot"}));
        let r = call(&mut h, json!({"action": "click", "x": 900, "y": 100}));
        assert!(r.error && r.text.contains("Meccha itself"), "{}", r.text);
    }

    #[test]
    fn a_program_that_was_not_asked_about_is_left_alone() {
        let (mut h, d) = desk();
        d.0.borrow_mut().windows[0].program = "Mail".into();
        let r = call(&mut h, json!({"action": "click", "target": "Save"}));
        assert!(r.error && r.text.contains("Not in Mail"), "{}", r.text);
        let r = call(&mut h, json!({"action": "key", "keys": "win+tab"}));
        assert!(r.error && r.text.contains("the desktop"), "{}", r.text);
        assert!(d.0.borrow().acts.is_empty() && d.0.borrow().steps.is_empty());
        assert_eq!(h.programs("a", &json!({"action": "batch", "steps": [{"action": "click", "target": "Save"}, {"action": "open", "name": "paint"}, {"action": "type", "text": "x"}, {"action": "key", "keys": "win+tab"}]}), Shared::Idle), [Some("Mail".into()), Some("Paint".into()), Some(DESKTOP.into())]);
        assert_eq!(h.programs("a", &json!({"action": "click", "target": 99}), Shared::Ask), [None]);
        assert_eq!(h.programs("a", &json!({"action": "click", "target": "Save", "by": "shared"}), Shared::Ask), [Some("Mail".into()), Some(MOUSE.into())]);
    }

    /// Remembers what was to be pressed, and refuses these.
    struct Keeper(Vec<Press>, &'static [&'static str]);

    impl Watch for Keeper {
        fn may(&mut self, _: &str, _: &Value) -> Result<()> {
            Ok(())
        }
        fn press(&mut self, press: &Press) -> Result<()> {
            self.0.push(press.clone());
            match press.names.iter().find(|n| self.1.contains(&n.as_str())) {
                Some(n) => Err(format!("not \"{n}\"")),
                None => Ok(()),
            }
        }
        fn shown(&mut self, _: &Shown) {}
    }

    #[test]
    fn places_in_one_reply_are_of_the_picture_seen_before_it() {
        let (mut h, d) = desk();
        let said = |session: &str, input: Value| Ask { session: session.into(), input, sees: true, pointer: true, shared: Shared::Idle, stop: Arc::default(), hold: Arc::default(), more: None };
        let mut all = Only(&["Writer", "Paint"]);
        has_read("reply", "1");
        // Nothing seen yet: a place in the same reply can be of no picture.
        assert!(!h.run(&said("reply", json!({"action": "screenshot"})), &mut all).error);
        assert!(h.run(&said("reply", json!({"action": "click", "x": 20, "y": 30})), &mut all).text.contains("ake a screenshot first"));
        has_read("reply", "2");
        // The whole desktop is shown smaller than it is, and three parts of it
        // are asked for in one reply.
        let shown = h.session("reply").frames.back().unwrap().1.clone();
        let k = shown.area.w as f64 / shown.w as f64;
        let near = |a: f64, b: i32| (a * k - b as f64).abs() <= k + 1.0;
        for [x, y, w, t] in [[460, 225, 40, 40], [660, 172, 40, 40], [440, 330, 120, 35]] {
            let r = h.run(&said("reply", json!({"action": "screenshot", "region": [x, y, w, t]})), &mut all);
            let area = h.session("reply").frames.back().unwrap().1.area;
            assert!(!r.error && near(x as f64, area.x) && near(y as f64, area.y) && near(w as f64, area.w) && near(t as f64, area.h), "{area:?} {}", r.text);
        }
        // Clicks and lists of steps as well, also after a picture of their own.
        let (x, y) = (60.0 / k, 110.0 / k);
        let went = |d: &Fake, to: i32| d.0.borrow().steps.iter().any(|s| matches!(s, Step::Move { x, y } if (x - 60).abs() <= 2 && (y - to).abs() <= 2));
        let asked = h.presses("reply", &json!({"action": "click", "x": x, "y": y}));
        assert!(matches!(asked.as_slice(), [p] if p.names == ["Save"]), "{asked:?}");
        let r = h.run(&said("reply", json!({"action": "click", "x": x, "y": y})), &mut all);
        assert!(r.text.contains("\"Save\"") && went(&d, 110), "{} {:?}", r.text, d.0.borrow().steps);
        let r = h.run(&said("reply", json!({"action": "batch", "steps": [{"action": "screenshot", "region": [0, 0, 40, 40]}, {"action": "click", "x": x, "y": 50.0 / k}]})), &mut all);
        assert!(!r.error && went(&d, 50), "{} {:?}", r.text, d.0.borrow().steps);
        // A step can name its picture, and a list for all of its steps.
        let window = h.session("reply").count + 1;
        h.run(&said("reply", json!({"action": "screenshot", "window": "Letter"})), &mut all);
        for named in [json!({"action": "click", "x": 60, "y": 110, "picture": window}), json!({"action": "batch", "picture": window, "steps": ["click 60,110"]})] {
            let asked = h.presses("reply", &named);
            assert!(matches!(asked.as_slice(), [p] if p.names == ["Save"]), "{named}: {asked:?}");
        }
        assert!(h.run(&said("reply", json!({"action": "click", "x": 1, "y": 1, "picture": 99})), &mut all).text.contains("here is no picture 99"));
        // Asked the same again it has seen nothing new; then it has.
        has_read("reply", "2");
        h.catch_up("reply");
        assert_eq!(h.session("reply").base.as_ref().unwrap().0, 1);
        has_read("reply", "3");
        h.catch_up("reply");
        assert!(h.session("reply").base.as_ref().unwrap().0 >= window);
    }

    #[test]
    fn enter_in_a_field_does_not_press_the_button_that_was_used_last() {
        let (mut h, d) = desk();
        d.0.borrow_mut().takes = Some(Sent::Yes);
        d.0.borrow_mut().nodes[4].disabled = false;
        d.0.borrow_mut().nodes.iter_mut().for_each(|n| n.focused = n.id == "d");
        let r = call(&mut h, json!({"action": "key", "target": "Title", "keys": "enter"}));
        assert!(!r.error && r.text.contains("shared mouse and keyboard"), "{}", r.text);
        let s = d.0.borrow();
        let enter = Step::Press { key: "enter".into() };
        assert!(!s.handed.contains(&enter) && s.steps.contains(&enter), "{:?} {:?}", s.handed, s.steps);
        assert!(s.nodes.iter().all(|n| n.focused == (n.name == "Title")), "it went to the field");
    }

    #[test]
    fn what_is_pressed_is_known_before_and_looked_at_again() {
        let (mut h, d) = desk();
        let run = |h: &mut Hands, input: Value| {
            let mut keeper = Keeper(Vec::new(), &["Send"]);
            let r = h.run(&Ask { session: "a".into(), input, sees: true, pointer: false, shared: Shared::Idle, stop: Arc::default(), hold: Arc::default(), more: None }, &mut keeper);
            (r, keeper.0)
        };
        d.0.borrow_mut().nodes[4].disabled = false;
        // By its words, its index and its place: the same name.
        run(&mut h, json!({"action": "screenshot", "window": "Letter"}));
        let index = h.session("a").numbers.get("d").copied().or_else(|| {
            run(&mut h, json!({"action": "state"}));
            h.session("a").numbers.get("d").copied()
        });
        for (input, at) in [(json!({"action": "click", "target": "Send"}), "Send".to_string()), (json!({"action": "click", "target": index}), index.unwrap().to_string()), (json!({"action": "click", "x": 60, "y": 140}), "60, 140".into())] {
            let all = h.presses("a", &input);
            assert!(matches!(all.as_slice(), [p] if p.names == ["Send"] && p.first && !p.guess && !p.unnamed && p.program == "Writer" && p.title == "Letter" && p.at == at), "{all:?}");
            let (r, asked) = run(&mut h, input.clone());
            assert!(r.error && r.text.contains("Not \"Send\"") && asked.len() == 1 && asked[0].names == ["Send"] && asked[0].first, "{} {asked:?}", r.text);
        }
        assert!(d.0.borrow().acts.iter().all(|a| !a.contains("Press")) && d.0.borrow().steps.is_empty(), "nothing was pressed");
        // Every step of a list, written long or short; what is not there yet
        // goes by the call's words.
        let all = h.presses("a", &json!({"action": "batch", "steps": ["type \"Title\": hello", "click \"Save\"", {"action": "click", "target": "Delete all"}]}));
        assert!(matches!(all.as_slice(), [a, b] if a.names == ["Save"] && !a.first && b.names == ["Delete all"] && b.guess), "{all:?}");
        // With what it sends, as it will stand there then, and nothing else.
        let all = h.presses("a", &json!({"action": "batch", "steps": ["type \"Title\": hello", "click \"Send\""]}));
        assert!(matches!(all.as_slice(), [p] if p.alone && p.fields == [("Title".to_string(), "hello".to_string())] && p.near.iter().map(|n| n.1.as_str()).eq(["Save", "Password", "Title"])), "{all:?}");
        assert!(h.presses("a", &json!({"action": "batch", "steps": ["scroll down 3", "click \"Send\""]})).iter().all(|p| !p.alone));
        // Enter goes to the field, and what follows it may be pressed.
        for input in [json!({"action": "key", "target": "Title", "keys": "enter"}), json!({"action": "type", "target": "Title", "text": "x", "enter": true}), json!({"action": "type", "target": "Title", "text": "x\ny"})] {
            let all = h.presses("a", &input);
            assert!(matches!(all.as_slice(), [p] if p.field.as_deref() == Some("Title") && p.after.iter().map(|a| a.1.as_str()).eq(["Save", "Send"])), "{all:?}");
        }
        d.0.borrow_mut().nodes.iter_mut().for_each(|n| n.focused = n.id == "d");
        assert_eq!(h.presses("a", &json!({"action": "key", "keys": "space"}))[0].names, ["Send"]);
        assert!(h.presses("a", &json!({"action": "key", "keys": "ctrl+enter"}))[0].sends);
        assert!(h.presses("a", &json!({"action": "key", "keys": "shift+delete"}))[0].deletes);
        // A letter alone answers a question, and the keys a control names are it.
        d.0.borrow_mut().nodes[4].keys = "Alt+S".into();
        assert_eq!(h.presses("a", &json!({"action": "key", "keys": "alt+s"}))[0].names, ["Send"]);
        assert!(h.presses("a", &json!({"action": "type", "text": "s"})).is_empty());
        d.0.borrow_mut().windows[0].rect = Rect::new(0, 0, 400, 300);
        assert_eq!(h.presses("a", &json!({"action": "type", "text": "s"}))[0].names, ["Send"]);
        d.0.borrow_mut().windows[0].rect = Rect::new(0, 0, 800, 600);
        for quiet in [json!({"action": "key", "keys": "delete"}), json!({"action": "key", "keys": "ctrl+c down"}), json!({"action": "click", "target": "Title"}), json!({"action": "right", "target": "Send"}), json!({"action": "scroll", "target": "Send"}), json!({"action": "state"})] {
            assert!(h.presses("a", &quiet).is_empty(), "{quiet}");
        }
        d.0.borrow_mut().windows[0].file = "explorer".into();
        assert!(h.presses("a", &json!({"action": "key", "keys": "delete"}))[0].deletes);
        // Where nothing has a name, the call may say what it does.
        d.0.borrow_mut().nodes.clear();
        let all = h.presses("a", &json!({"action": "click", "x": 60, "y": 140, "does": "sends the letter"}));
        assert!(matches!(all.as_slice(), [p] if p.unnamed && p.does == "sends the letter"), "{all:?}");
        d.0.borrow_mut().heeds = true;
        d.0.borrow_mut().takes = Some(Sent::Yes);
        let told: Vec<bool> = (0..2).map(|_| run(&mut h, json!({"action": "click", "x": 60, "y": 140})).0.text.contains("names no control")).collect();
        assert_eq!(told, [true, false], "said once");
    }

    /// An order for the game: a name for each of its things, and lines.
    fn order(more: Value) -> Value {
        let mut v = json!({"action": "play", "order": "keep under the ball", "see": {"ball": "#ff0000", "paddle": [300, 500, 80, 10]}, "keys": "left right", "code": "follow(paddle, ball, 'left', 'right')"});
        for (k, x) in more.as_object().unwrap() {
            v[k.as_str()] = x.clone();
        }
        v
    }

    #[test]
    fn an_order_is_followed_and_told() {
        let (mut h, fake) = desk();
        fake.0.borrow_mut().takes = Some(Sent::Yes);
        fake.0.borrow_mut().game = Some((400, 300));
        let r = call(&mut h, order(json!({})));
        assert!(r.error && r.text.contains("Look first") && r.text.contains("moveBy"), "{}", r.text);
        call(&mut h, json!({"action": "screenshot", "window": "Letter"}));
        let r = call(&mut h, order(json!({"code": "if (follow(paddle, ball, 'left', 'right')) done('under it')", "look": 3})));
        assert!(!r.error && r.text.contains("is done") && r.text.contains("under it") && !r.text.contains("moveBy"), "{}", r.text);
        // This desktop does not tell when a picture was drawn, and that is said.
        assert!(r.text.contains("The last acts, in ms after their picture was asked for: at "), "{}", r.text);
        assert!(r.shown.picture.is_some());
        let s = fake.0.borrow();
        assert!(s.handed.contains(&Step::Press { key: "right".into() }) && s.steps.is_empty(), "{:?}", s.handed);
        assert!((s.game.unwrap().1 + 40 - 406).abs() < 40, "{:?}", s.game);
        drop(s);
        // Nothing runs any more.
        assert!(call(&mut h, json!({"action": "play"})).error);
        // A click on free ground goes there, one on a control never does.
        fake.0.borrow_mut().handed.clear();
        let r = call(&mut h, order(json!({"clicks": true, "code": "if (t < 0.1) click(500, 400); else click(50, 110)", "look": 2})));
        assert!(r.text.contains("its click at 50, 110 would have pressed button \"Save\""), "{}", r.text);
        let s = fake.0.borrow();
        assert!(s.handed.contains(&Step::Move { x: 500, y: 400 }) && !s.handed.contains(&Step::Move { x: 50, y: 110 }), "{:?}", s.handed);
    }

    /// A game may be called "2048": a number is the number of a window only
    /// where there is one of that number.
    #[test]
    fn a_window_whose_title_is_a_number_is_found_by_it() {
        let (mut h, fake) = desk();
        fake.0.borrow_mut().windows.push(Window { id: 9, pid: 9, title: "2048".into(), program: "Browser".into(), rect: Rect::new(900, 0, 400, 400), ..Window::default() });
        let r = call(&mut h, json!({"action": "wait", "window": "2048", "seconds": 1}));
        assert!(!r.error && r.text.contains("\"2048\" is there"), "{}", r.text);
        assert!(call(&mut h, json!({"action": "wait", "window": "77", "seconds": 0.1})).error);
    }

    /// What comes up under the aim at this very moment is not pressed, with a
    /// name or without; nor is a window that lies there now.
    #[test]
    fn a_button_that_comes_up_under_the_aim_is_not_pressed() {
        for (role, name, says) in [("button", "Buy now", "pressed button \"Buy now\""), ("button", "", "a button without a name"), ("link", "Ad", "link \"Ad\""), ("menu item", "Close", "menu item \"Close\""), ("title bar", "", "a title bar without a name")] {
            let (mut h, fake) = desk();
            fake.0.borrow_mut().takes = Some(Sent::Yes);
            fake.0.borrow_mut().game = Some((400, 300));
            call(&mut h, json!({"action": "screenshot", "window": "Letter"}));
            let r = call(&mut h, order(json!({"clicks": true, "code": "click(500, 400)", "look": 0.05})));
            assert!(!r.error && r.text.contains(" runs, "), "{}", r.text);
            let clicks = || fake.0.borrow().handed.iter().filter(|s| matches!(s, Step::Down { .. })).count();
            let before = clicks();
            fake.0.borrow_mut().nodes.push(Node { id: "new".into(), depth: 1, role: role.into(), name: name.into(), rect: Rect::new(480, 380, 60, 40), ..Node::default() });
            let r = call(&mut h, json!({"action": "play", "look": 1}));
            assert!(before > 0 && r.text.contains(says), "{}", r.text);
            assert_eq!(clicks(), before, "{role}");
        }
        // It shows before the program tells of it.
        let (mut h, fake) = desk();
        fake.0.borrow_mut().takes = Some(Sent::Yes);
        fake.0.borrow_mut().game = Some((400, 300));
        call(&mut h, json!({"action": "screenshot", "window": "Letter"}));
        call(&mut h, order(json!({"clicks": true, "code": "click(500, 400)", "look": 0.05})));
        let clicks = || fake.0.borrow().handed.iter().filter(|s| matches!(s, Step::Down { .. })).count();
        let before = clicks();
        fake.0.borrow_mut().new = Some(Rect::new(480, 380, 60, 40));
        let r = call(&mut h, json!({"action": "play", "look": 0.2}));
        assert!(before > 0 && r.text.contains("its click at 500, 400 was not made: what lies there came up only now") && r.text.contains("Before each click or key it looks once more"), "{}", r.text);
        assert_eq!(clicks(), before);
    }

    /// A field or a button that takes the keyboard while an order runs gets
    /// none of its keys.
    #[test]
    fn what_takes_the_keyboard_in_the_middle_of_an_order_gets_no_key() {
        for (key, role, name, says) in [("a", "text box", "Chat", "text box \"Chat\""), ("a", "password box", "Password", "password box \"Password\""), ("space", "button", "Buy now", "button \"Buy now\"")] {
            let (mut h, fake) = desk();
            fake.0.borrow_mut().takes = Some(Sent::Yes);
            fake.0.borrow_mut().game = Some((400, 300));
            let node = |id: &str, role: &str, name: &str| Node { id: id.into(), depth: 1, role: role.into(), name: name.into(), rect: Rect::new(480, 380, 60, 40), focused: true, ..Node::default() };
            fake.0.borrow_mut().nodes.iter_mut().for_each(|n| n.focused = false);
            fake.0.borrow_mut().nodes.push(node("game", "group", ""));
            call(&mut h, json!({"action": "screenshot", "window": "Letter"}));
            let r = call(&mut h, order(json!({"keys": key, "code": format!("press('{key}')"), "look": 0.05})));
            assert!(!r.error && r.text.contains(" runs, "), "{}", r.text);
            let presses = || fake.0.borrow().handed.iter().filter(|s| matches!(s, Step::Press { .. })).count();
            let before = presses();
            fake.0.borrow_mut().nodes.iter_mut().for_each(|n| n.focused = false);
            fake.0.borrow_mut().nodes.push(node("new", role, name));
            let r = call(&mut h, json!({"action": "play", "look": 1}));
            assert!(before > 0 && r.text.contains("the keys would go to") && r.text.contains(says), "{}", r.text);
            assert_eq!(presses(), before, "{role}");
        }
    }

    #[test]
    fn an_order_ends_when_nobody_looks_or_something_comes_up() {
        let (mut h, fake) = desk();
        fake.0.borrow_mut().takes = Some(Sent::Yes);
        fake.0.borrow_mut().game = Some((400, 300));
        call(&mut h, json!({"action": "screenshot", "window": "Letter"}));
        let given = order(json!({"look": 0.05, "seconds": 0.5}));
        let r = call(&mut h, given.clone());
        assert!(!r.error && r.text.contains("runs"), "{}", r.text);
        // It goes on while the model looks, not while it acts.
        assert!(!call(&mut h, json!({"action": "state"})).text.contains("has ended"));
        assert!(h.playing_on());
        let r = call(&mut h, json!({"action": "wait", "seconds": 0}));
        assert!(r.text.starts_with("Your order \"keep under the ball\" has ended: you went on"), "{}", r.text);
        assert!(!call(&mut h, json!({"action": "state"})).text.contains("has ended"), "said once");
        call(&mut h, given.clone());
        let released = fake.0.borrow().released;
        let end = Instant::now() + Duration::from_secs(3);
        while h.playing_on() && Instant::now() < end {
            h.tick();
        }
        assert!(fake.0.borrow().released > released);
        assert!(call(&mut h, json!({"action": "play"})).text.contains("you had not looked for 0.5 s"));
        call(&mut h, given);
        fake.0.borrow_mut().windows.push(Window { id: 5, pid: 1, title: "Game over".into(), program: "Writer".into(), rect: Rect::new(900, 0, 100, 100), ..Window::default() });
        let r = call(&mut h, json!({"action": "play", "look": 0.4}));
        assert!(r.text.contains("a new window came up: \"Game over\""), "{}", r.text);
    }

    #[test]
    fn an_order_begins_the_game_and_waits_for_what_comes() {
        let (mut h, fake) = desk();
        fake.0.borrow_mut().takes = Some(Sent::Yes);
        fake.0.borrow_mut().game = Some((-100, 300));
        // A picture of the whole desktop shows the window as well.
        call(&mut h, json!({"action": "screenshot"}));
        let r = call(&mut h, order(json!({"start": "space", "look": 0.5, "see": {"ball": "red", "paddle": "green"}})));
        assert!(!r.error && r.text.contains("ball not in sight so far") && r.text.contains(" runs, "), "{}", r.text);
        let space = Step::Press { key: "space".into() };
        assert_eq!(fake.0.borrow().handed.iter().filter(|s| **s == space).count(), 1);
        fake.0.borrow_mut().game = Some((500, 300));
        let r = call(&mut h, json!({"action": "play", "look": 0.3}));
        assert!(!r.error && r.text.contains("ball (#ff0000) at 39"), "{}", r.text);
        assert!(fake.0.borrow().handed.contains(&Step::Press { key: "right".into() }));
        // A control is no start, and a place has to be in the window.
        fake.0.borrow_mut().nodes[4].disabled = false;
        call(&mut h, json!({"action": "screenshot", "window": "Letter"}));
        let r = call(&mut h, order(json!({"start": [60, 140], "region": [0, 280, 800, 300]})));
        assert!(r.error && r.text.contains("\"Send\" begins it"), "{}", r.text);
        assert!(call(&mut h, order(json!({"start": [5_000, 140]}))).text.contains("is not in Writer"));
    }

    #[test]
    fn the_next_order_takes_over_without_a_gap() {
        let (mut h, fake) = desk();
        fake.0.borrow_mut().takes = Some(Sent::Yes);
        fake.0.borrow_mut().game = Some((400, 300));
        call(&mut h, json!({"action": "screenshot", "window": "Letter"}));
        let hold = |more: &str, keys: &str| order(json!({"see": {"ball": "red"}, "keys": keys, "code": format!("hold('{}'); {more}", keys.split(' ').next().unwrap()), "look": 0.1}));
        call(&mut h, hold("state.n = 7", "right"));
        // One that cannot be read changes nothing.
        let r = call(&mut h, hold("if (", "right"));
        assert!(r.error && r.text.contains("cannot be read") && r.text.contains(" runs, "), "{}", r.text);
        let r = call(&mut h, hold("log('kept', state.n)", "right left"));
        assert!(!r.error && r.text.contains("It took over from \"keep under the ball\"") && r.text.contains("The hands rested ") && r.text.contains("kept 7"), "{}", r.text);
        let count = |s: &Step| fake.0.borrow().handed.iter().filter(|h| *h == s).count();
        let (press, lets) = (Step::Press { key: "right".into() }, Step::Let { key: "right".into() });
        assert_eq!((count(&press), count(&lets)), (1, 0));
        call(&mut h, hold("", "left"));
        assert_eq!((count(&press), count(&lets)), (1, 1), "what it may not use it lets go");
    }

    /// Two agents, one pair of hands: the one whose order has to give way
    /// hears of it, once and at once; the other is told nothing.
    #[test]
    fn an_agent_hears_that_another_took_the_hands() {
        static TOLD: std::sync::Mutex<Vec<(String, String, bool)>> = std::sync::Mutex::new(Vec::new());
        super::on_events(|e| if e.order.starts_with("two hands") { TOLD.lock().unwrap().push((e.session.clone(), e.what.clone(), e.over)) });
        let (mut h, fake) = desk();
        fake.0.borrow_mut().takes = Some(Sent::Yes);
        fake.0.borrow_mut().game = Some((100, 300));
        let mut call = |session: &str, input: Value| h.run(&Ask { session: session.into(), input, sees: true, pointer: true, shared: Shared::Idle, stop: Arc::default(), hold: Arc::default(), more: None }, &mut Only(&["Writer", "Paint"]));
        for who in ["fire", "water"] {
            call(who, json!({"action": "screenshot", "window": "Letter"}));
            let r = call(who, order(json!({"order": format!("two hands {who}"), "look": 0.05})));
            assert!(!r.error, "{}", r.text);
        }
        let told = TOLD.lock().unwrap().clone();
        assert!(matches!(told.as_slice(), [(who, what, true)] if who == "fire" && what.contains("another agent")), "{told:?}");
        // Its own next order ends the one before without a word.
        call("water", order(json!({"order": "two hands again", "look": 0.05})));
        assert_eq!(TOLD.lock().unwrap().len(), 1);
    }

    /// Three rounds of a game that stops: the first two are told, each once and
    /// at once, and the next begins with one word; the third begins by itself,
    /// as the order said.
    #[test]
    fn the_end_of_a_round_is_told_and_the_next_begins() {
        static TOLD: std::sync::Mutex<Vec<(String, bool)>> = std::sync::Mutex::new(Vec::new());
        super::on_events(|e| if e.order == "rounds" { TOLD.lock().unwrap().push((e.what.clone(), e.over)) });
        let (mut h, fake) = desk();
        fake.0.borrow_mut().takes = Some(Sent::Yes);
        fake.0.borrow_mut().game = Some((100, 300));
        call(&mut h, json!({"action": "screenshot", "window": "Letter"}));
        let space = || fake.0.borrow().handed.iter().filter(|s| **s == Step::Press { key: "space".into() }).count();
        let round = |h: &mut Hands| {
            for x in 0..12 {
                fake.0.borrow_mut().game = Some((100 + x * 20, 300));
                let until = Instant::now() + Duration::from_millis(60);
                while Instant::now() < until {
                    h.tick();
                }
            }
        };
        let still = |h: &mut Hands| {
            let until = Instant::now() + Duration::from_millis(1_000);
            while Instant::now() < until {
                h.tick();
            }
        };
        let given = json!({"order": "rounds", "start": "space", "see": {"ball": "red"}, "keys": "space", "code": "", "look": 0.05});
        let given = |more: Value| {
            let mut v = order(given.clone());
            v["code"] = json!("log");
            more.as_object().unwrap().iter().for_each(|(k, x)| v[k.as_str()] = x.clone());
            v
        };
        let r = call(&mut h, given(json!({})));
        assert!(!r.error && space() == 1, "{}", r.text);
        round(&mut h);
        still(&mut h);
        assert!(h.playing_on());
        let told = TOLD.lock().unwrap().clone();
        assert!(matches!(told.as_slice(), [(what, false)] if what.contains("stands still since") && what.contains(r#"{"action":"play","start":"space"}"#)), "{told:?}");
        let r = call(&mut h, json!({"action": "play", "look": 0.05}));
        assert!(r.text.contains("Rounds that are over: 1; the last went on for ") && r.text.contains("last moments of the round") && r.shown.picture.is_some(), "{}", r.text);
        assert_eq!(space(), 1, "nothing begins by itself");
        // The next, by one word.
        assert!(!only_looks(&json!({"action": "play", "start": "space"})));
        let r = call(&mut h, json!({"action": "play", "start": "space", "look": 0.05}));
        assert!(!r.error && space() == 2, "{}", r.text);
        // By itself, as the order says now.
        let r = call(&mut h, given(json!({"again": true})));
        assert!(!r.error && space() == 3, "{}", r.text);
        round(&mut h);
        // A busy machine looks less often and takes longer to be sure.
        let until = Instant::now() + Duration::from_secs(10);
        while space() < 4 && Instant::now() < until {
            h.tick();
        }
        assert_eq!(space(), 4);
        let r = call(&mut h, json!({"action": "play", "look": 0.05}));
        assert!(r.text.contains("Rounds that are over: 2;") && r.text.contains("it began again"), "{}", r.text);
        assert_eq!(TOLD.lock().unwrap().iter().filter(|t| t.0.contains("stands still")).count(), 1);
        call(&mut h, json!({"action": "play", "stop": true}));
        assert!(call(&mut h, json!({"action": "play", "start": "space"})).error);
        assert!(TOLD.lock().unwrap().iter().all(|t| !t.1 || !t.0.contains("you ended it")), "it knows what it did itself");
    }

    #[test]
    fn a_sound_wakes_an_order() {
        let (mut h, fake) = desk();
        fake.0.borrow_mut().takes = Some(Sent::Yes);
        fake.0.borrow_mut().game = Some((400, 300));
        let mut all = Keeper(Vec::new(), &[]);
        let said = |input: Value| Ask { session: "hears".into(), input, sees: true, pointer: false, shared: Shared::Idle, stop: Arc::default(), hold: Arc::default(), more: None };
        listens("hears", true);
        h.run(&said(json!({"action": "screenshot", "window": "Letter"})), &mut all);
        h.run(&said(order(json!({"code": "if (heard('beep')) done('it beeped')", "look": 0.1}))), &mut all);
        assert!(h.playing_on());
        let began = Instant::now();
        heard("hears", &meccha_watch::moments::What::Tone { hz: vec![880.0] }, began);
        while h.playing_on() && began.elapsed() < Duration::from_secs(3) {
            h.tick();
        }
        println!("from the sound to the order: {} ms", began.elapsed().as_millis());
        assert!(h.run(&said(json!({"action": "play"})), &mut all).text.contains("it beeped"));
        listens("hears", false);
    }

    #[test]
    fn what_moves_is_told_with_the_picture() {
        let (mut h, fake) = desk();
        fake.0.borrow_mut().game = Some((400, 100));
        let still = call(&mut h, json!({"action": "screenshot", "window": "Letter"})).text;
        assert!(!still.contains("Moving"), "{still}");
        fake.0.borrow_mut().handed.push(Step::Press { key: "right".into() });
        let began = Instant::now();
        let r = call(&mut h, json!({"action": "screenshot", "window": "Letter"}));
        println!("{} ms: {}", began.elapsed().as_millis(), r.text);
        assert!(r.text.contains("Moving (middle, pixels a second): bar #00c800 80x10 at (") && r.text.contains(" right ") && r.text.contains("Still so far: box #ff0000 12x12 at (406,306)"), "{}", r.text);
        // The answer that comes after some thought says how long that was.
        fake.0.borrow_mut().handed.clear();
        assert!(!call(&mut h, json!({"action": "state"})).text.contains("went by"));
        h.session("a").moved = Instant::now().checked_sub(Duration::from_secs(5));
        assert!(call(&mut h, json!({"action": "state"})).text.starts_with("5 s went by since your last picture; it went on without you.\n"));
        assert!(!call(&mut h, json!({"action": "state"})).text.contains("went by"), "said once");
    }

    /// A look does not wait for what is below the view, and says how much of
    /// it is not read yet; whoever needs it gets it.
    #[test]
    fn what_is_out_of_view_is_read_afterwards() {
        let (mut h, fake) = desk();
        let far = |n: usize, name: &str| Node { id: format!("far {n}"), depth: 1, role: "button".into(), name: name.into(), rect: Rect::new(10, 4_000 + 30 * n as i32, 80, 20), can: vec![Can::Press], away: true, ..Node::default() };
        fake.0.borrow_mut().unread = vec![far(1, "Send all"), far(2, "Archive the old ones"), far(3, "Archive")];
        let r = call(&mut h, json!({"action": "state", "window": "Letter"}));
        assert!(r.text.contains("at least 3 more are out of view"), "{}", r.text);
        // Between the calls it goes on by itself.
        h.tick();
        assert_eq!(fake.0.borrow().unread.len(), 2);
        // One that only begins like it is not taken for it while the right one
        // may still come.
        let r = call(&mut h, json!({"action": "click", "target": "Archive", "window": "Letter"}));
        assert!(!r.error, "{}", r.text);
        assert!(fake.0.borrow().acts.contains(&"far 3 Press".to_string()), "{:?}", fake.0.borrow().acts);
        let (mut h, fake) = desk();
        fake.0.borrow_mut().unread = vec![far(1, "Send all"), far(2, "Archive the old ones")];
        let r = call(&mut h, json!({"action": "find", "query": "archive", "window": "Letter"}));
        assert!(!r.error && r.text.contains("Archive the old ones") && r.text.contains("out of view"), "{}", r.text);
        assert!(!call(&mut h, json!({"action": "state", "window": "Letter"})).text.contains("out of view and being read"));
    }

    #[test]
    fn one_change_after_an_act_is_not_waited_for_as_if_it_were_motion() {
        let look = |acted: bool| {
            let (mut h, d) = desk();
            call(&mut h, json!({"action": "screenshot", "window": "Letter"}));
            h.did = acted.then(Instant::now);
            // It is drawn a moment after the look has begun.
            d.0.borrow_mut().turns = Some(Instant::now() + Duration::from_millis(15));
            let began = Instant::now();
            let r = call(&mut h, json!({"action": "screenshot", "window": "Letter"}));
            assert!(!r.error && !r.text.contains("Moving") && r.shown.picture.unwrap().rgb.contains(&200), "the new picture is given: {}", r.text);
            began.elapsed()
        };
        // The machine may be busy with something else for a moment, or slow:
        // both are measured on it, and the best of each counts.
        let best = |acted: bool| (0..4).map(|_| look(acted)).min().unwrap();
        // Nobody did it: something may be about to move, slowly.
        let (mut took, waited) = (best(true), best(false));
        // Busy for longer: a look that waits as for motion never gets there,
        // however often it is tried.
        for _ in 0..30 {
            if took * 5 < waited * 4 {
                break;
            }
            took = took.min(look(true));
        }
        println!("one change after an act: {took:?}; waited for as motion: {waited:?}");
        assert!(waited >= Duration::from_millis(280), "{waited:?}");
        assert!(took * 5 < waited * 4, "{took:?} against {waited:?}");
        // What goes on after the act is told as ever.
        let (mut h, fake) = desk();
        fake.0.borrow_mut().game = Some((400, 100));
        fake.0.borrow_mut().handed.push(Step::Press { key: "right".into() });
        h.did = Some(Instant::now());
        let r = call(&mut h, json!({"action": "screenshot", "window": "Letter"}));
        assert!(r.text.contains("Moving"), "{}", r.text);
        assert!(h.alive.is_some());
    }

    #[test]
    fn the_person_wins() {
        let (mut h, d) = desk();
        d.0.borrow_mut().grabs = Some(40);
        let began = Instant::now();
        let r = call(&mut h, json!({"action": "hold", "keys": "shift", "seconds": 20}));
        assert!(r.error && r.text.contains("moved the mouse") && began.elapsed() < Duration::from_secs(5), "{}", r.text);
        assert!(d.0.borrow().released > 0);
    }

    #[test]
    fn a_batch_ends_at_the_first_that_fails() {
        let (mut h, d) = desk();
        let r = call(&mut h, json!({"action": "batch", "steps": [{"action": "set", "target": "Title", "value": "A"}, {"action": "click", "target": "Send"}, {"action": "click", "target": "Save"}]}));
        assert!(r.error && r.text.contains("1. Set [1]") && r.text.contains("2. ") && r.text.contains("The 1 steps after it were not done"), "{}", r.text);
        assert!(!d.0.borrow().acts.iter().any(|a| a.contains("Press")));
        let r = call(&mut h, json!({"action": "open", "name": "paint"}));
        assert!(!r.error && r.text.contains("Opened w4 Paint"), "{}", r.text);
        let r = call(&mut h, json!({"action": "window", "do": "close"}));
        assert!(r.text.contains("Closed w4 Paint") && r.text.contains("Letter"), "{}", r.text);
    }

    #[test]
    fn points_follow_the_picture() {
        let f = Frame { area: Rect::new(-1_000, 0, 2_000, 1_000), w: 1_000, h: 500, window: Some((1, Rect::new(0, 0, 100, 100))) };
        assert_eq!(f.point(500.0, 250.0, None), (1, 501));
        assert_eq!(f.back(0, 500), (500, 250));
        assert_eq!(f.point(500.0, 250.0, Some(Rect::new(30, 40, 100, 100))), (31, 541), "the window has moved");
    }

    // ── The eye on the whole desktop ───────────────────────────────────

    /// Meccha thinks for so long.
    fn think(h: &mut Hands, ms: u64) {
        let end = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < end {
            h.tick();
            std::thread::sleep(Duration::from_millis(15));
        }
    }

    /// The same with an eye, a mail program beside the one worked in, and
    /// notes that lie behind that.
    fn watched() -> (Hands, Fake) {
        let (h, d) = desk();
        {
            let mut s = d.0.borrow_mut();
            let w = |id: u64, title: &str, program: &str, at: Rect| Window { id, title: title.into(), program: program.into(), pid: id as u32, rect: at, ..Window::default() };
            s.windows.push(w(5, "Inbox", "Mail", Rect::new(1_400, 0, 500, 450)));
            s.windows.push(w(6, "Ideas", "Notes", Rect::new(100, 100, 300, 300)));
            s.portraits.insert(6, 40);
        }
        (h.watching(None), d)
    }

    const TOAST: Rect = Rect { x: 1_600, y: 800, w: 300, h: 100 };

    fn toast(d: &Fake) {
        let mut s = d.0.borrow_mut();
        s.hints.push(Window { id: 70, program: "Teams".into(), pid: 70, rect: TOAST, popup: true, ..Window::default() });
        s.says.insert(70, "Anna: are you there?".into());
        s.paint.push((TOAST, [200, 200, 255]));
    }

    #[test]
    fn a_notice_that_comes_and_goes_while_the_model_thinks_is_told_once() {
        // Without the eye nobody hears of it.
        let (mut blind, d) = desk();
        call(&mut blind, json!({"action": "state"}));
        toast(&d);
        think(&mut blind, 300);
        d.0.borrow_mut().hints.clear();
        let r = call(&mut blind, json!({"action": "click", "target": "Save"}));
        assert!(!r.text.contains("Teams") && r.beside.is_empty(), "{}", r.text);

        let (mut h, d) = watched();
        call(&mut h, json!({"action": "state"}));
        toast(&d);
        think(&mut h, 1_500);
        d.0.borrow_mut().hints.clear();
        d.0.borrow_mut().paint.clear();
        think(&mut h, 1_200);
        let r = call(&mut h, json!({"action": "click", "target": "Save"}));
        for part in ["Since the last answer:", "Teams", "bottom right", "Anna: are you there?", "gone again", "s ago"] {
            assert!(r.text.contains(part), "{part}: {}", r.text);
        }
        assert!(r.text.find("Clicked") < r.text.find("Since the last answer:"), "what it did comes first: {}", r.text);
        let r = call(&mut h, json!({"action": "state"}));
        assert!(!r.text.contains("Teams"), "told once: {}", r.text);
        assert!(r.text.contains("Nothing else happened on the desktop."), "{}", r.text);
    }

    #[test]
    fn what_changes_in_other_windows_is_told_also_in_a_covered_one() {
        let (mut h, d) = watched();
        call(&mut h, json!({"action": "state"}));
        think(&mut h, 1_200);
        {
            let mut s = d.0.borrow_mut();
            s.paint.push((Rect::new(1_420, 40, 80, 30), [255, 200, 0]));
            // Secrets and Meccha's own terminal.
            s.paint.push((Rect::new(950, 550, 100, 40), [0, 200, 0]));
            s.paint.push((Rect::new(950, 50, 100, 40), [0, 0, 200]));
            s.portraits.insert(6, 200);
        }
        think(&mut h, 2_500);
        let r = call(&mut h, json!({"action": "click", "target": "Save"}));
        assert!(r.text.contains("Mail \"Inbox\": changed, top right ["), "{}", r.text);
        assert!(r.text.contains("Notes \"Ideas\": changed"), "{}", r.text);
        assert!(r.text.contains("1Password (the person's own") && !r.text.contains("Vault"), "{}", r.text);
        assert!(!r.text.contains("Terminal"), "it is no news to itself: {}", r.text);
        // The whole desktop small, and the window worked in as ever.
        assert_eq!((r.beside.len(), r.beside[0].w), (1, 1_000));
        let shown = r.shown.picture.as_ref().unwrap();
        assert_eq!((shown.w, shown.h), (800, 600));
        let seen = eye::lock(&h.sight.seen).pictured();
        assert!(seen.contains(&5) && seen.contains(&6) && !seen.contains(&3) && !seen.contains(&2), "{seen:?}");
        // x and y are still those of the detailed one.
        assert!(r.text.contains("Picture 2 of the window is attached") && r.text.contains("Picture 1, the small one"), "{}", r.text);
        assert_eq!(h.session("a").frames.back().map(|f| f.0), Some(2));
        // And it can be asked for later.
        let r = call(&mut h, json!({"action": "watch", "since": 20}));
        assert!(!r.error && r.text.contains("Mail") && r.shown.picture.is_some(), "{}", r.text);
    }

    // Something else moved meanwhile, and the desktop goes along: who saves
    // the picture of a window does not get that one.
    #[test]
    fn the_desktop_beside_a_window_is_not_the_picture_that_was_asked_for() {
        let (mut h, d) = watched();
        d.0.borrow_mut().windows.retain(|w| w.program != "1Password");
        call(&mut h, json!({"action": "state"}));
        think(&mut h, 1_200);
        d.0.borrow_mut().paint.push((Rect::new(1_420, 40, 80, 30), [255, 200, 0]));
        think(&mut h, 2_500);
        let r = call(&mut h, json!({"action": "screenshot", "window": "Letter"}));
        assert_eq!((r.beside.len(), r.kept.len()), (1, 2), "{}", r.text);
        let k = r.asked().unwrap();
        assert_eq!((k.of.as_str(), k.picture.w, k.picture.h), ("Writer \"Letter\"", 800, 600));
        assert!(r.text.contains(&format!("Picture {} of w1", k.number)), "{}", r.text);
    }

    // The whole desktop was seen last, as after steps that end with a
    // screenshot: a part of a window that is named is still that window's.
    #[test]
    fn a_part_of_a_named_window_is_counted_from_its_corner() {
        let (mut h, d) = desk();
        {
            let mut s = d.0.borrow_mut();
            s.screens = vec![Rect::new(0, 0, 1_500, 900)];
            s.windows.truncate(1);
            s.windows[0].rect = Rect::new(100, 50, 800, 600);
        }
        let mut part = |ask: Value| {
            let r = call(&mut h, ask);
            assert!(!r.error, "{}", r.text);
            (h.session("a").frames.back().unwrap().1.area, r.text)
        };
        part(json!({"action": "screenshot"}));
        let (at, said) = part(json!({"action": "screenshot", "window": "Letter", "region": [10, 20, 200, 100]}));
        assert_eq!(at, Rect::new(110, 70, 200, 100));
        assert!(said.contains("that part of w1"), "{said}");
        // A picture that is named counts, and so does one of the window itself.
        assert_eq!(part(json!({"action": "screenshot", "window": "Letter", "region": [150, 100, 200, 100], "picture": 1})).0, Rect::new(150, 100, 200, 100));
        part(json!({"action": "screenshot", "window": "Letter"}));
        assert_eq!(part(json!({"action": "screenshot", "window": "Letter", "region": [10, 20, 200, 100]})).0, Rect::new(110, 70, 200, 100));
        // What does not fit into the window was read off the desktop.
        part(json!({"action": "screenshot"}));
        assert_eq!(part(json!({"action": "screenshot", "window": "Letter", "region": [600, 550, 250, 90]})).0, Rect::new(600, 550, 250, 90));
    }

    #[test]
    fn a_dialog_of_another_program_is_told_and_a_wait_ends_for_it() {
        let (mut h, d) = watched();
        call(&mut h, json!({"action": "state"}));
        let dialog = Window { id: 8, title: "Update".into(), program: "Updater".into(), pid: 8, rect: Rect::new(500, 700, 300, 200), ..Window::default() };
        d.0.borrow_mut().windows.insert(0, dialog.clone());
        think(&mut h, 1_200);
        let r = call(&mut h, json!({"action": "find", "query": "Save"}));
        assert!(r.text.contains("Updater \"Update\": came up"), "{}", r.text);
        // Another one comes while it waits for whatever may happen.
        d.0.borrow_mut().late = Some((1, Window { id: 9, title: "Restart now?".into(), ..dialog }));
        let r = call(&mut h, json!({"action": "wait", "screen": "all", "text": "restart now", "seconds": 5}));
        assert!(!r.error && r.text.contains("is there after") && r.text.contains("Restart now?"), "{}", r.text);
        let r = call(&mut h, json!({"action": "wait", "screen": "all", "seconds": 0.3}));
        assert!(r.error && r.text.contains("othing happened anywhere"), "{}", r.text);
    }

    #[test]
    fn each_screen_is_a_picture_of_its_own() {
        let (mut h, d) = watched();
        d.0.borrow_mut().screens = vec![Rect::new(0, 0, 1_500, 900), Rect::new(1_500, 0, 1_200, 900)];
        d.0.borrow_mut().paint.push((Rect::new(1_600, 100, 50, 50), [255, 255, 255]));
        let r = call(&mut h, json!({"action": "screenshot", "screen": "all"}));
        assert!(r.text.contains("Picture 1 is screen 2") && r.text.contains("Picture 2 is screen 1"), "{}", r.text);
        assert_eq!(r.beside.iter().map(|p| p.w).collect::<Vec<_>>(), [1_200]);
        assert_eq!(r.shown.picture.map(|p| p.w), Some(1_500), "the main one is the last");
        // A place on the other one.
        let r = call(&mut h, json!({"action": "screenshot", "region": [90, 90, 70, 70], "picture": 1}));
        assert!(r.shown.picture.is_some_and(|p| p.rgb.contains(&255)), "{}", r.text);
        d.0.borrow_mut().paint.push((Rect::new(2_500, 800, 60, 60), [255, 0, 0]));
        think(&mut h, 300);
        let r = call(&mut h, json!({"action": "state"}));
        assert!(r.text.contains("the desktop: changed, bottom right of screen 2"), "{}", r.text);
    }

    #[test]
    fn of_thirty_things_that_move_none_is_kept_quiet() {
        let (mut h, d) = watched();
        call(&mut h, json!({"action": "state"}));
        think(&mut h, 300);
        d.0.borrow_mut().paint = (0..30).map(|i| (Rect::new(1_410 + i % 6 * 80, 10 + i / 6 * 80, 16, 16), [255, 0, 0])).collect();
        think(&mut h, 300);
        let r = call(&mut h, json!({"action": "state"}));
        assert!(r.text.contains("and 24 more places") && r.text.contains("\"since\""), "{}", r.text);
        let r = call(&mut h, json!({"action": "watch", "since": 5}));
        assert!(!r.text.contains("more places") && r.text.contains("Mail"), "{}", r.text);
    }

    #[test]
    fn it_rests_when_the_person_stops_it_and_says_so() {
        let (mut h, d) = watched();
        call(&mut h, json!({"action": "state"}));
        assert!(h.sight.on());
        h.close_eye("a");
        assert!(!h.sight.on() && eye::lock(&h.sight.seen).pictured().is_empty());
        toast(&d);
        think(&mut h, 300);
        let r = call(&mut h, json!({"action": "state"}));
        assert!(r.text.contains("not watched for") && r.text.contains("the person stopped you"), "{}", r.text);
        let (h, _) = desk();
        let mut h = h.unwatched("it is shy");
        assert!(call(&mut h, json!({"action": "state"})).text.contains("nobody watches this desktop: it is shy"));
        assert!(!call(&mut h, json!({"action": "state"})).text.contains("shy"), "said once");
    }

    // ── The person writes while the hands are at work ──────────────────

    /// The person writes after so many letters' pieces or moves of a drag.
    fn held_after(h: &mut Hands, d: &Fake, n: usize, input: Value) -> Reply {
        let hold = Arc::new(AtomicBool::new(n == 0));
        d.0.borrow_mut().holds = Some((n, hold.clone()));
        h.run(&Ask { session: "a".into(), input, sees: true, pointer: true, shared: Shared::Idle, stop: Arc::default(), hold, more: None }, &mut Only(&["Writer", "Paint"]))
    }

    #[test]
    fn what_goes_on_ends_when_the_person_writes_and_says_how_far_it_came() {
        let text = "x".repeat(100);
        let steps = json!({"action": "batch", "steps": [{"action": "click", "target": "Save"}, {"action": "type", "target": "Title", "text": text, "by": "shared"}, {"action": "click", "target": "Save"}, "wait 1"]});
        let (mut h, d) = desk();
        let r = held_after(&mut h, &d, 3, steps.clone());
        assert!(!r.error && r.text.starts_with("Held: the person wrote. Step 2: Typed 48 of 100 characters"), "{}", r.text);
        assert!(r.text.contains("Steps 3 to 4 were not begun.") && r.text.contains("1. Clicked"), "{}", r.text);
        assert_eq!(d.0.borrow().acts.iter().filter(|a| *a == "s Press").count(), 1);
        // Before anything was begun.
        let (mut h, d) = desk();
        let r = held_after(&mut h, &d, 0, steps);
        assert!(!r.error && r.text.contains("Steps 1 to 4 were not begun."), "{}", r.text);
        let r = held_after(&mut h, &d, 0, json!({"action": "click", "target": "Save"}));
        assert!(!r.error && r.text.starts_with("Held: the person wrote. Nothing was done."), "{}", r.text);
        assert!(d.0.borrow().acts.is_empty() && d.0.borrow().steps.is_empty());
        // A wait ends, a look is finished.
        let began = Instant::now();
        let r = held_after(&mut h, &d, 0, json!({"action": "wait", "text": "never", "seconds": 9}));
        assert!(!r.error && r.text.contains("The wait ended before its time") && began.elapsed() < Duration::from_secs(4), "{}", r.text);
        assert!(!held_after(&mut h, &d, 0, json!({"action": "state"})).text.contains("Held"));
    }

    #[test]
    fn a_drag_stands_still_until_the_agent_says_what_becomes_of_it() {
        let ups = |d: &Fake| d.0.borrow().handed.iter().filter(|s| matches!(s, Step::Up { .. })).count();
        let last = |d: &Fake| d.0.borrow().handed.iter().rev().find_map(|s| if let Step::Move { x, y } = s { Some((*x, *y)) } else { None });
        let hung = || {
            let (mut h, d) = desk();
            d.0.borrow_mut().takes = Some(Sent::Yes);
            let r = held_after(&mut h, &d, 6, json!({"action": "drag", "target": "Save", "to": "Title"}));
            assert!(!r.error && r.text.starts_with("Held: the person wrote. I hold [3] button \"Save\"") && r.text.contains("the button still down"), "{}", r.text);
            assert_eq!((ups(&d), d.0.borrow().released), (0, 0), "{:?}", d.0.borrow().handed);
            // One may look at it.
            call(&mut h, json!({"action": "screenshot"}));
            h.tick();
            assert_eq!((ups(&d), d.0.borrow().released), (0, 0));
            (h, d)
        };
        let (mut h, d) = hung();
        let r = call(&mut h, json!({"action": "drag", "do": "go on"}));
        assert!(!r.error && r.text.contains("Dragged [3] button \"Save\" to"), "{}", r.text);
        assert_eq!((ups(&d), last(&d)), (1, Some((60, 50))));
        let r = call(&mut h, json!({"action": "drag", "do": "drop"}));
        assert!(r.error && r.text.contains("o drag is held"), "{}", r.text);

        let (mut h, d) = hung();
        let there = last(&d);
        let r = call(&mut h, json!({"action": "batch", "steps": ["drag drop"]}));
        assert!(!r.error && r.text.contains("Dropped [3] button \"Save\""), "{}", r.text);
        assert_eq!((ups(&d), last(&d)), (1, there));

        // Back to where it began, and nothing is dropped on the way.
        let back = |d: &Fake| {
            assert_eq!((ups(d), last(d)), (1, Some((60, 110))));
            assert!(d.0.borrow().handed.iter().any(|s| matches!(s, Step::Press { key } if key == "esc")));
        };
        let (mut h, d) = hung();
        let r = call(&mut h, json!({"action": "drag", "do": "put back"}));
        assert!(!r.error && r.text.contains("put back") && r.text.contains("looks as before"), "{}", r.text);
        back(&d);
        let (mut h, d) = hung();
        let r = call(&mut h, json!({"action": "click", "target": "Save"}));
        assert!(!r.error && r.text.starts_with("The drag you held has ended: you went on to something else."), "{}", r.text);
        back(&d);
        let (mut h, d) = hung();
        h.hung.as_mut().unwrap().since = Instant::now().checked_sub(Duration::from_secs(31)).unwrap();
        h.tick();
        back(&d);
        let r = call(&mut h, json!({"action": "state"}));
        assert!(r.text.contains("you said nothing of it for 30 s"), "{}", r.text);
        let (mut h, d) = hung();
        h.put_down("a", "the person stopped you");
        back(&d);

        // Esc would close a question instead.
        let (mut h, d) = hung();
        d.0.borrow_mut().windows.push(Window { id: 12, pid: 1, blocked: true, program: "Writer".into(), rect: Rect::new(0, 700, 90, 90), ..Window::default() });
        call(&mut h, json!({"action": "drag", "do": "put back"}));
        assert_eq!((ups(&d), last(&d)), (1, Some((60, 110))));
        assert!(!d.0.borrow().handed.iter().any(|s| matches!(s, Step::Press { .. })));

        // Nearly there: it is done.
        let (mut h, d) = desk();
        d.0.borrow_mut().takes = Some(Sent::Yes);
        let r = held_after(&mut h, &d, 15, json!({"action": "drag", "target": "Save", "to": "Title"}));
        assert!(!r.error && r.text.contains("Dragged") && !r.text.contains("Held"), "{}", r.text);
        assert_eq!((ups(&d), last(&d)), (1, Some((60, 50))));

        // With the person's mouse it does not stand still, and is not dropped.
        let (mut h, d) = desk();
        let r = held_after(&mut h, &d, 6, json!({"action": "drag", "target": "Save", "to": "Title", "by": "shared"}));
        assert!(!r.error && r.text.contains("put back") && h.hung.is_none(), "{}", r.text);
        let steps = d.0.borrow().steps.clone();
        let up = steps.iter().position(|s| matches!(s, Step::Up { .. })).unwrap();
        assert!(matches!(steps[up - 1], Step::Move { x: 60, y: 110 }), "{steps:?}");
    }
}
