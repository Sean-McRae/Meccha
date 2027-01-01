//! The desktop as a program's hands and eyes: its windows, the controls in
//! them, pictures, the mouse and the keyboard.
//!
//! Every system answers the same small set of questions, the trait [`Desk`],
//! by its own means and without starting a program per action:
//! - Windows ([`win`]): Win32 and UI Automation.
//! - Windows from inside WSL ([`remote`]): one helper that stays open.
//! - macOS ([`mac`]): CoreGraphics and the Accessibility API.
//! - X11 ([`x11`]): the X protocol, spoken over the display's socket.
//! - Wayland ([`wayland`]): the tools the desktop allows.
//! - On both of these the controls come from AT-SPI ([`atspi`]).
//!
//! Meccha works beside the person: a control does it by itself, or one window
//! alone is handed the mouse and the keys ([`Desk::deliver`]). The person's
//! own pointer and keyboard ([`Desk::input`]) are the last way, by turns.
//!
//! What makes one call enough is above that and the same everywhere
//! ([`hands`]): windows and controls as short lines with an [index], a target
//! by index, description or point, waiting until the screen is at rest, and
//! an answer that says what changed.

#[cfg(unix)]
pub mod atspi;
#[cfg(unix)]
mod bus;
mod eyes;
#[cfg(any(windows, target_os = "macos"))]
pub mod keeper;
pub mod guard;
pub mod hands;
pub mod keys;
pub mod lines;
#[cfg(target_os = "macos")]
pub mod mac;
pub mod moves;
#[cfg(unix)]
mod nix;
pub mod order;
pub mod own;
#[cfg(any(target_os = "macos", test))]
mod patience;
pub mod picture;
pub mod remote;
mod sprite;
mod sweep;
pub mod view;
#[cfg(all(unix, not(target_os = "macos")))]
pub mod wayland;
#[cfg(windows)]
pub mod win;
pub mod worker;
#[cfg(unix)]
pub mod x11;

pub use picture::Picture;

use serde::{Deserialize, Serialize};

pub type Result<T> = std::result::Result<T, String>;

/// A place on the desktop. The main monitor begins at 0, 0; one to its left
/// or above it has negative numbers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub fn new(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect { x, y, w, h }
    }

    pub fn empty(&self) -> bool {
        self.w <= 0 || self.h <= 0
    }

    pub fn center(&self) -> (i32, i32) {
        (self.x + self.w / 2, self.y + self.h / 2)
    }

    pub fn holds(&self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }

    /// The part both share; empty when they do not meet.
    pub fn meet(&self, o: &Rect) -> Rect {
        let (x, y) = (self.x.max(o.x), self.y.max(o.y));
        let (r, b) = ((self.x + self.w).min(o.x + o.w), (self.y + self.h).min(o.y + o.h));
        Rect { x, y, w: (r - x).max(0), h: (b - y).max(0) }
    }

    /// The smallest place that holds both.
    pub fn join(&self, o: &Rect) -> Rect {
        if self.empty() {
            return *o;
        }
        if o.empty() {
            return *self;
        }
        let (x, y) = (self.x.min(o.x), self.y.min(o.y));
        let (r, b) = ((self.x + self.w).max(o.x + o.w), (self.y + self.h).max(o.y + o.h));
        Rect { x, y, w: r - x, h: b - y }
    }

    pub fn area(&self) -> i64 {
        if self.empty() { 0 } else { self.w as i64 * self.h as i64 }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Screen {
    pub name: String,
    pub rect: Rect,
    /// How much larger things are drawn than at 96 dots an inch.
    pub scale: f64,
    pub main: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Window {
    pub id: u64,
    pub title: String,
    /// The program as people call it: "Notepad".
    pub program: String,
    /// The name of its file, without folder and ending: "notepad".
    pub file: String,
    pub pid: u32,
    pub rect: Rect,
    pub minimised: bool,
    pub maximised: bool,
    /// It has the keyboard.
    pub front: bool,
    /// Cannot be used now, because a dialog of its program is open.
    pub blocked: bool,
    /// A menu, a dropdown list or a tooltip: part of its program's window.
    pub popup: bool,
    /// The desktop itself, the taskbar, a panel.
    pub shell: bool,
    /// Runs with more rights than Meccha: the system lets nobody else act.
    pub raised: bool,
    /// Its program forbids pictures of it: they come out black.
    pub sealed: bool,
}

/// What a control can do without the mouse.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Can {
    Press,
    Set,
    Toggle,
    Select,
    Open,
    Show,
}

/// One control of a window, parents before children.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Node {
    /// The same for as long as the control lives.
    pub id: String,
    /// How deep it lies in the tree.
    pub depth: usize,
    /// In plain words: "button", "text box", "list item".
    pub role: String,
    pub name: String,
    pub value: Option<String>,
    /// Its help text.
    pub help: String,
    /// The keys that do the same: "Ctrl+S".
    pub keys: String,
    /// The program's own name for it.
    pub own: String,
    pub rect: Rect,
    pub focused: bool,
    pub disabled: bool,
    /// What is typed into it is a secret.
    pub secret: bool,
    pub fixed: bool,
    /// Not in view: scrolled away, or on a page that is not shown.
    pub away: bool,
    /// The part of the screen it can only be seen in: the pane it scrolls
    /// with, where the system does not bring it into view by itself.
    pub within: Option<Rect>,
    pub checked: Option<bool>,
    /// Neither on nor off.
    pub mixed: bool,
    pub selected: Option<bool>,
    pub open: Option<bool>,
    pub can: Vec<Can>,
    /// Smallest and largest number it takes.
    pub range: Option<(f64, f64)>,
    /// The number the program works with, whatever stands in its field.
    pub number: Option<f64>,
}

impl Node {
    pub fn can(&self, what: Can) -> bool {
        self.can.contains(&what)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tree {
    pub nodes: Vec<Node>,
    /// Not even all that is in view could be read in time.
    pub cut: bool,
    /// So many of those in view are told as they were at the look before, or
    /// only as the system knows them: their program did not say it in time.
    pub old: usize,
    /// What is in view moved while it was read: something may have come that
    /// is not in here.
    pub went: bool,
    /// So many are there that never said what they are.
    pub mute: usize,
    /// So many more are known to be there, at least, and were not read yet:
    /// [`Desk::more`] goes on with them.
    pub rest: usize,
}

/// Where the keyboard goes.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Focus {
    pub window: u64,
    pub node: Option<Node>,
    /// The system itself says that a secret is being typed.
    pub secret: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Pointer {
    pub x: i32,
    pub y: i32,
    /// A program hides it (a game, a film): where it is says nothing.
    pub hidden: bool,
    /// Esc is being held down.
    pub esc: bool,
}

/// The keys that stop Meccha, whatever program is in front. No common program
/// uses them.
pub const STOP: &str = "Ctrl+Alt+Shift+Esc";

/// What the person is doing with their computer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Person {
    /// The window their keyboard goes to; 0 where it is not known.
    pub window: u64,
    /// Milliseconds since the mouse and keyboard they use were last used, by
    /// them or by [`Desk::input`]; none where the system does not tell.
    pub idle: Option<u64>,
    /// Milliseconds since they last pressed a mouse button; none where the
    /// system does not tell.
    #[serde(default)]
    pub pressed: Option<u64>,
    /// [`STOP`] is held down.
    pub stop: bool,
    /// They press a key: one is down that [`Desk::input`] does not hold, or
    /// one that it holds is up. None where the system does not tell.
    #[serde(default)]
    pub key: Option<bool>,
    /// Milliseconds since they did anything with mouse or keyboard, judged by
    /// where it came from, also while Meccha uses the same: never what it
    /// was. None: nothing since it is listened for, or it cannot be told.
    #[serde(default)]
    pub theirs: Option<u64>,
}

impl Person {
    /// On a screen where nobody is but the agent.
    #[allow(dead_code)]
    pub(crate) const NOBODY: Person = Person { window: 0, idle: Some(u64::MAX), pressed: None, stop: false, key: Some(false), theirs: None };
}

/// What is new on the desktop since this was asked last.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stirred {
    /// The system tells of every change itself: nothing else is new.
    pub told: bool,
    /// The places that were drawn again.
    pub places: Vec<Rect>,
    /// A window came, went, moved or has another title.
    pub windows: bool,
}

/// Whether a window takes input that is handed to it alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Sent {
    /// It takes only the real mouse and keyboard.
    No,
    /// Whether it heeds it has to be seen.
    Perhaps,
    /// Its kind is known to take it.
    Yes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Button {
    Left,
    Right,
    Middle,
}

/// The smallest things hands do. Keys go by the names of [`keys`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Step {
    Move { x: i32, y: i32 },
    /// The mouse itself, by so much: what turns the view of a game.
    MoveBy { x: i32, y: i32 },
    /// `count`: the second press of a double click is 2.
    Down { button: Button, count: u8 },
    Up { button: Button, count: u8 },
    /// Notches; `down` and `right` may be negative.
    Wheel { down: i32, right: i32 },
    Press { key: String },
    Let { key: String },
    /// Any text, whatever the keyboard's layout.
    Text { text: String },
}

/// What a control does by itself, without the mouse.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Act {
    Press,
    Set(String),
    Toggle,
    Select,
    Open(bool),
    Show,
    Focus,
    /// Mark all the text in it.
    Mark,
    /// Put this in place of the text marked in it; `false` when none is.
    Write(String),
    /// Scroll whatever holds it, in notches of the wheel.
    Scroll { down: i32, right: i32 },
    /// Bring the entry of this name into view, of a list that has only those
    /// in view; `false` where it has none, or several.
    Bring(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WindowDo {
    Focus,
    Move { x: i32, y: i32 },
    Size { w: i32, h: i32 },
    Minimise,
    Maximise,
    Restore,
    Close,
    /// Right behind this other one, without the keyboard.
    Behind { id: u64 },
}

/// Where the time of a step goes: whoever wants to know sets this.
pub static MARK: std::sync::OnceLock<fn(&str)> = std::sync::OnceLock::new();

fn mark(what: &str) {
    if let Some(told) = MARK.get() {
        told(what);
    }
}

/// A system's desktop. Everything is in the pixels its screen is laid out in;
/// a picture may have more of them than the place it shows.
pub trait Desk {
    /// "Windows", "macOS", "X11", "Wayland".
    fn kind(&self) -> &'static str;
    fn screens(&mut self) -> Result<Vec<Screen>>;
    /// Every window a person could see or bring back, the topmost first.
    fn windows(&mut self) -> Result<Vec<Window>>;
    /// The controls of a window, at most about `most`: what is in view of it
    /// as it is now, and besides that what is known. It does not wait for the
    /// rest.
    fn tree(&mut self, window: u64, most: usize) -> Result<Tree>;
    /// Read on in a window for about so long. How many are known to be there
    /// and were not read yet.
    fn more(&mut self, window: u64, most: std::time::Duration) -> Result<usize> {
        let _ = (window, most);
        Ok(0)
    }
    /// One control as it is now; `None` when it is gone.
    fn node(&mut self, id: &str) -> Result<Option<Node>>;
    /// What lies at a place of a window at this moment, asked for that one
    /// place and not looked up in what was read before: the innermost control,
    /// then what it is in, as far as the one with the id `until`. None where
    /// nobody can tell, for example as another window covers it.
    fn under(&mut self, window: u64, x: i32, y: i32, until: &str) -> Result<Option<Vec<Node>>> {
        let _ = (window, x, y, until);
        Ok(None)
    }
    fn focus(&mut self) -> Result<Focus>;
    /// Whether the control did it. `false`: it cannot, use the mouse.
    fn act(&mut self, id: &str, act: &Act) -> Result<bool>;
    /// Read what a closed submenu holds: its program may make that up only
    /// then, so that it is no mere look. From then on it is among the controls
    /// of the window. `false`: this is none that was left unread.
    fn unfold(&mut self, id: &str) -> Result<bool> {
        let _ = id;
        Ok(false)
    }
    /// What the system did not do as it should since this was asked last, in
    /// words for the agent.
    fn trouble(&mut self) -> Option<String> {
        None
    }
    /// What a place on the desktop shows.
    fn capture(&mut self, area: Rect) -> Result<Picture>;
    /// A window by itself, also where others cover it, if the system can.
    fn portrait(&mut self, window: u64) -> Result<Option<Picture>> {
        let _ = window;
        Ok(None)
    }
    /// A small, coarse picture that tells whether a place changed.
    fn glimpse(&mut self, area: Rect) -> Result<Vec<u8>> {
        Ok(self.capture(area)?.coarse())
    }
    /// When what `capture` gave last was drawn, where that is told: a picture
    /// may be on its way for a while. Else it is as old as the call for it.
    fn taken(&mut self) -> Option<std::time::Instant> {
        None
    }
    /// Wait until something may look different, at most this long.
    fn next(&mut self, most: std::time::Duration) {
        std::thread::sleep(most);
    }
    /// What is new since this was asked last, for the eye that watches between
    /// the calls. Where there is nothing, or the system does not tell, it
    /// takes this long.
    fn stirred(&mut self, most: std::time::Duration) -> Stirred {
        std::thread::sleep(most);
        Stirred::default()
    }
    /// What [`Desk::windows`] left out when it was last asked, though it can
    /// be seen: hints, notices of the system.
    fn notices(&mut self) -> Result<Vec<Window>> {
        Ok(Vec::new())
    }
    /// Nothing is looked at for a while: let go of what that takes.
    fn rest(&mut self) {}
    /// The window a click at this place would reach, if the system tells.
    fn at(&mut self, x: i32, y: i32) -> Result<Option<u64>> {
        let _ = (x, y);
        Ok(None)
    }
    fn pointer(&mut self) -> Result<Pointer>;
    /// What the person is doing now. Asked often: it must be quick.
    fn person(&mut self) -> Result<Person> {
        Ok(Person { window: self.windows()?.iter().find(|w| w.front).map_or(0, |w| w.id), ..Person::default() })
    }
    /// Whether this control, while it is open, takes the keyboard from whoever
    /// is typing, in whatever window.
    fn grabs(&mut self, id: &str) -> Result<bool> {
        let _ = id;
        Ok(false)
    }
    /// From now on what the person types goes to the window they are in, also
    /// while a list is open in the window `opens`; none: no longer. False: that
    /// cannot be done here.
    fn leave_keys(&mut self, opens: Option<u64>) -> Result<bool> {
        let _ = opens;
        Ok(false)
    }
    /// Whether this window takes such a step when it is handed to it alone.
    /// `node`: the control the keys are for.
    fn takes(&mut self, window: u64, node: Option<&str>, step: &Step) -> Result<Sent> {
        let _ = (window, node, step);
        Ok(Sent::No)
    }
    /// Whether Meccha has a mouse and keyboard of its own on this desktop,
    /// beside the person's. `false`: it works there by the controls
    /// themselves, else with the person's.
    fn beside(&self) -> bool {
        true
    }
    /// Whether nobody is on this desktop but the agent: a screen of its own.
    /// `Some(true)`: its mouse and keyboard are the agent's. `Some(false)`: it
    /// has none, and only what a window takes by itself gets there. None: it
    /// is the person's.
    fn sole(&self) -> Option<bool> {
        None
    }
    /// Let go of what a Meccha that is gone was holding in a window: these
    /// are the steps that do it, a button at `at`.
    fn mend(&mut self, window: u64, at: (i32, i32), steps: &[Step]) -> Result<()> {
        let mut all = steps.to_vec();
        if steps.iter().any(|s| matches!(s, Step::Up { .. })) {
            all.insert(0, Step::Move { x: at.0, y: at.1 });
        }
        self.deliver(window, None, &all)
    }
    /// Whether what is handed to a window that takes it is known to get
    /// there. `false`: each press is judged by what comes of it.
    fn sure(&self) -> bool {
        true
    }
    /// Have a window take this control for the one it works in, as far as that
    /// goes beside the person: many press the button that was used last when
    /// Enter comes to a field.
    fn ready(&mut self, window: u64, node: &str) -> Result<()> {
        let _ = (window, node);
        Ok(())
    }
    /// Hand steps to one window alone, also where it lies behind others: the
    /// person's pointer, keyboard and windows stay as they are.
    fn deliver(&mut self, window: u64, node: Option<&str>, steps: &[Step]) -> Result<()> {
        let _ = (window, node, steps);
        Err("this window takes only the real mouse and keyboard".into())
    }
    /// Draw Meccha's own pointer going to a place in a window; none: it is
    /// taken away. It is not in the pictures.
    fn cursor(&mut self, at: Option<(i32, i32)>, window: u64) {
        let _ = (at, window);
    }
    /// The person's own mouse and keyboard.
    fn input(&mut self, steps: &[Step]) -> Result<()>;
    fn window(&mut self, id: u64, what: WindowDo) -> Result<()>;
    /// Start a program by name, or open a file or an address.
    fn open(&mut self, name: &str, args: &[String]) -> Result<()>;
    fn clipboard(&mut self) -> Result<String>;
    fn set_clipboard(&mut self, text: &str) -> Result<()>;
    /// The processes Meccha itself runs in: its terminal, its window.
    fn own(&mut self) -> Vec<u32>;
    /// Why nobody but the person can act now: a locked screen, a question of
    /// the system's own.
    fn closed(&mut self) -> Option<String> {
        None
    }
    /// Let go of every key and button still held.
    fn release(&mut self);
}

/// Which desktop.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Backend {
    Windows,
    MacOs,
    X11(String),
    Wayland,
    /// A screen of an agent's own, by its name ([`own`]).
    Own(String),
}

impl Backend {
    /// Whether Meccha has a mouse and keyboard of its own there: see
    /// [`Desk::beside`], which knows it of a desktop that is open.
    pub fn beside(&self) -> bool {
        !matches!(self, Backend::X11(_) | Backend::Wayland)
    }
}

/// Open a desktop.
pub fn open(backend: &Backend) -> Result<Box<dyn Desk>> {
    match backend {
        #[cfg(windows)]
        Backend::Windows if std::env::var_os("MECCHA_DESK_HELPER").is_none() => Ok(Box::new(win::Windows::open()?)),
        Backend::Windows => Ok(Box::new(remote::Remote::open()?)),
        Backend::Own(id) => own::desk(id),
        #[cfg(target_os = "macos")]
        Backend::MacOs => Ok(Box::new(mac::Mac::open()?)),
        #[cfg(unix)]
        Backend::X11(display) => Ok(Box::new(x11::X11::open(display)?)),
        #[cfg(all(unix, not(target_os = "macos")))]
        Backend::Wayland => Ok(Box::new(wayland::Wayland::open()?)),
        #[allow(unreachable_patterns)]
        other => Err(format!("{other:?} is not a desktop this system has.")),
    }
}

/// Whether a program of this name is on the PATH, and where.
pub(crate) fn which(name: &str) -> Option<std::path::PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(name)).find(|p| p.is_file())
}

/// Run a program and take what it prints.
#[allow(dead_code)]
pub(crate) fn run_out(cmd: &mut std::process::Command) -> Result<Vec<u8>> {
    let out = cmd.output().map_err(|e| format!("{}: {e}", cmd.get_program().to_string_lossy()))?;
    if out.status.success() {
        Ok(out.stdout)
    } else {
        Err(format!("{}: {}", cmd.get_program().to_string_lossy(), String::from_utf8_lossy(&out.stderr).trim()))
    }
}

/// Give a program something to read, without waiting for it to end when it
/// stays to serve what it was given.
#[allow(dead_code)]
pub(crate) fn run_in(cmd: &mut std::process::Command, input: &str) -> Result<()> {
    use std::io::Write;
    use std::process::Stdio;
    let name = cmd.get_program().to_string_lossy().into_owned();
    let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().map_err(|e| format!("{name}: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(input.as_bytes()).map_err(|e| format!("{name}: {e}"))?;
    }
    for _ in 0..200 {
        match child.try_wait() {
            Ok(Some(s)) if s.success() => return Ok(()),
            Ok(Some(_)) => return Err(format!("{name} failed")),
            _ => std::thread::sleep(std::time::Duration::from_millis(10)),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_meet_and_join() {
        let (a, b) = (Rect::new(-10, 0, 20, 10), Rect::new(0, 5, 20, 10));
        assert_eq!(a.meet(&b), Rect::new(0, 5, 10, 5));
        assert_eq!(a.join(&b), Rect::new(-10, 0, 30, 15));
        assert!(a.meet(&Rect::new(100, 100, 5, 5)).empty());
        assert!(a.holds(-10, 0) && !a.holds(10, 0));
    }

    #[test]
    fn what_goes_over_the_pipe_comes_back_the_same() {
        let steps = vec![Step::Move { x: -5, y: 7 }, Step::Down { button: Button::Left, count: 1 }, Step::Text { text: "ü\n".into() }];
        let line = serde_json::to_string(&steps).unwrap();
        assert_eq!(line, r#"[{"move":{"x":-5,"y":7}},{"down":{"button":"left","count":1}},{"text":{"text":"ü\n"}}]"#);
        assert_eq!(serde_json::from_str::<Vec<Step>>(&line).unwrap(), steps);
        let node: Node = serde_json::from_str(r#"{"id":"1","role":"button","can":["press"]}"#).unwrap();
        assert!(node.can(Can::Press) && node.value.is_none());
    }
}
