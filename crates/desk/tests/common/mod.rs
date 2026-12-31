//! What the tests on real desktops share: a desktop to work on, calls as a
//! model makes them, and the window they are made on.
#![allow(dead_code)]

use meccha_desk::hands::{Ask, Hands, Reply, Shared, Shown, Watch};
use meccha_desk::{Act, Backend, Desk, Focus, Node, Person, Picture, Pointer, Rect, Result as Got, Screen, Sent, Step, Tree, Window, WindowDo};
use std::collections::BTreeMap;
use serde_json::{json, Value};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Instant;

pub struct All;

impl Watch for All {
    fn may(&mut self, program: &str, _: &Value) -> Result<(), String> {
        if program == "the desktop" { Err("not the desktop".into()) } else { Ok(()) }
    }
    fn shown(&mut self, _: &Shown) {}
}

pub fn backend() -> Backend {
    if cfg!(windows) {
        Backend::Windows
    } else if cfg!(target_os = "macos") {
        Backend::MacOs
    } else {
        Backend::X11(std::env::var("DISPLAY").unwrap_or_default())
    }
}

/// How often each question was put to the system in a call, and how long all
/// of them took: name, times, ms.
static ASKED: Mutex<BTreeMap<&'static str, (u32, f64)>> = Mutex::new(BTreeMap::new());

fn laps() -> String {
    let mut all: Vec<(&str, (u32, f64))> = std::mem::take(&mut *ASKED.lock().unwrap()).into_iter().collect();
    all.sort_by(|a, b| b.1.1.total_cmp(&a.1.1));
    all.iter().take(6).map(|(name, (n, ms))| format!("{name} {n}x {ms:.0} ms")).collect::<Vec<_>>().join(", ")
}

/// A desktop that is timed.
pub struct Timed(Box<dyn Desk>);

macro_rules! timed {
    ($($name:ident($($arg:ident: $t:ty),*) -> $r:ty;)*) => {
        impl Desk for Timed {
            fn kind(&self) -> &'static str {
                self.0.kind()
            }
            $(fn $name(&mut self, $($arg: $t),*) -> $r {
                let began = Instant::now();
                let out = self.0.$name($($arg),*);
                let mut all = ASKED.lock().unwrap();
                let e = all.entry(stringify!($name)).or_default();
                e.0 += 1;
                e.1 += began.elapsed().as_secs_f64() * 1_000.0;
                out
            })*
        }
    };
}

timed! {
    screens() -> Got<Vec<Screen>>;
    windows() -> Got<Vec<Window>>;
    tree(window: u64, most: usize) -> Got<Tree>;
    node(id: &str) -> Got<Option<Node>>;
    focus() -> Got<Focus>;
    act(id: &str, act: &Act) -> Got<bool>;
    capture(area: Rect) -> Got<Picture>;
    portrait(window: u64) -> Got<Option<Picture>>;
    glimpse(area: Rect) -> Got<Vec<u8>>;
    at(x: i32, y: i32) -> Got<Option<u64>>;
    pointer() -> Got<Pointer>;
    person() -> Got<Person>;
    grabs(id: &str) -> Got<bool>;
    takes(window: u64, node: Option<&str>, step: &Step) -> Got<Sent>;
    deliver(window: u64, node: Option<&str>, steps: &[Step]) -> Got<()>;
    cursor(at: Option<(i32, i32)>, window: u64) -> ();
    input(steps: &[Step]) -> Got<()>;
    window(id: u64, what: WindowDo) -> Got<()>;
    open(name: &str, args: &[String]) -> Got<()>;
    clipboard() -> Got<String>;
    set_clipboard(text: &str) -> Got<()>;
    own() -> Vec<u32>;
    closed() -> Option<String>;
    release() -> ();
    next(most: std::time::Duration) -> ();
    rest() -> ();
}

pub struct Session(pub Hands);

/// Meccha's hands on this machine's desktop.
pub fn hands() -> Session {
    Session(Hands::new(Box::new(Timed(meccha_desk::open(&backend()).unwrap()))))
}

impl Session {
    pub fn call(&mut self, input: Value) -> Reply {
        let began = Instant::now();
        let ask = Ask { session: "t".into(), input: input.clone(), sees: true, pointer: true, shared: Shared::Idle, stop: Arc::new(AtomicBool::new(false)) };
        let r = self.0.run(&ask, &mut All);
        println!("\n>>> {input}\n    {} ms{} ({})\n{}", began.elapsed().as_millis(), if r.error { ", an error" } else { "" }, laps(), r.text);
        r
    }

    pub fn ok(&mut self, input: Value) -> Reply {
        let r = self.call(input.clone());
        assert!(!r.error, "{input}: {}", r.text);
        r
    }

    /// The window says it, now or in a moment.
    pub fn says(&mut self, text: &str) {
        self.ok(json!({"action": "wait", "text": text, "seconds": 8}));
    }
}

pub struct App(std::process::Child);

impl Drop for App {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The test window, or its twin with a name and a place of its own.
pub fn app(twin: &[&str]) -> App {
    start("MECCHA_DESK_APP", "test_window", twin)
}

/// One of the games.
pub fn game(args: &[&str]) -> App {
    start("MECCHA_DESK_GAME", "test_game", args)
}

fn start(named: &str, or: &str, args: &[&str]) -> App {
    let line = std::env::var(named).unwrap_or_else(|_| std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../target/debug/examples/{or}.exe")).to_string_lossy().into_owned());
    let mut parts = line.split('|');
    App(std::process::Command::new(parts.next().unwrap()).args(parts).args(args).spawn().unwrap_or_else(|e| panic!("{line}: {e}")))
}

/// Whether this is a machine nobody else works on.
pub fn asked() -> bool {
    let yes = std::env::var_os("MECCHA_DESK_TEST").is_some();
    if !yes {
        eprintln!("not asked for (MECCHA_DESK_TEST=1)");
    }
    yes
}
