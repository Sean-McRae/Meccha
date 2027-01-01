//! What the tests on real desktops share: a desktop to work on, calls as a
//! model makes them, and the window they are made on.
#![allow(dead_code)]

use meccha_desk::hands::{Ask, Hands, Reply, Shared, Shown, Watch};
use meccha_desk::{Act, Backend, Desk, Focus, Node, Person, Picture, Pointer, Rect, Result as Got, Screen, Sent, Step, Stirred, Tree, Window, WindowDo};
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

fn lap(name: &'static str, began: Instant) {
    let mut all = ASKED.lock().unwrap();
    let e = all.entry(name).or_default();
    e.0 += 1;
    e.1 += began.elapsed().as_secs_f64() * 1_000.0;
}

fn laps() -> String {
    let mut all: Vec<(&str, (u32, f64))> = std::mem::take(&mut *ASKED.lock().unwrap()).into_iter().collect();
    all.sort_by(|a, b| b.1.1.total_cmp(&a.1.1));
    all.iter().take(6).map(|(name, (n, ms))| format!("{name} {n}x {ms:.0} ms")).collect::<Vec<_>>().join(", ")
}

/// When a control was last looked at, and how long after that something was
/// done to it: ms.
static LOOKED: Mutex<(Option<Instant>, Vec<f64>)> = Mutex::new((None, Vec::new()));

/// The times from the last look to an act since this was last asked.
pub fn gaps() -> Vec<f64> {
    std::mem::take(&mut LOOKED.lock().unwrap().1)
}

fn acts() {
    let mut l = LOOKED.lock().unwrap();
    if let Some(at) = l.0.take() {
        l.1.push(at.elapsed().as_secs_f64() * 1_000.0);
    }
}

fn presses(steps: &[Step]) -> bool {
    steps.iter().any(|s| matches!(s, Step::Down { .. } | Step::Text { .. }))
}

/// When the last picture was begun and done.
pub static TAKEN: Mutex<Option<(Instant, Instant)>> = Mutex::new(None);

/// When something was last done to a program.
pub static HANDED: Mutex<Option<Instant>> = Mutex::new(None);

fn handed() {
    *HANDED.lock().unwrap() = Some(Instant::now());
}

/// A desktop that is timed.
pub struct Timed(Box<dyn Desk>);

macro_rules! timed {
    ($($name:ident($($arg:ident: $t:ty),*) -> $r:ty;)*) => {
        impl Desk for Timed {
            fn kind(&self) -> &'static str {
                self.0.kind()
            }
            fn sure(&self) -> bool {
                self.0.sure()
            }
            fn beside(&self) -> bool {
                self.0.beside()
            }
            fn act(&mut self, id: &str, act: &Act) -> Got<bool> {
                if matches!(act, Act::Press | Act::Toggle | Act::Set(_) | Act::Write(_)) {
                    acts();
                }
                let began = Instant::now();
                let out = self.0.act(id, act);
                handed();
                println!("    . {act:?} on {id}: {out:?}, {} ms", began.elapsed().as_millis());
                out
            }
            fn deliver(&mut self, window: u64, node: Option<&str>, steps: &[Step]) -> Got<()> {
                if presses(steps) {
                    acts();
                }
                let began = Instant::now();
                let out = self.0.deliver(window, node, steps);
                handed();
                lap("deliver", began);
                out
            }
            fn input(&mut self, steps: &[Step]) -> Got<()> {
                if presses(steps) {
                    acts();
                }
                let began = Instant::now();
                let out = self.0.input(steps);
                handed();
                lap("input", began);
                out
            }
            $(fn $name(&mut self, $($arg: $t),*) -> $r {
                let began = Instant::now();
                let out = self.0.$name($($arg),*);
                if stringify!($name) == "node" {
                    LOOKED.lock().unwrap().0 = Some(Instant::now());
                }
                if matches!(stringify!($name), "capture" | "portrait") {
                    *TAKEN.lock().unwrap() = Some((began, Instant::now()));
                }
                lap(stringify!($name), began);
                out
            })*
        }
    };
}

timed! {
    screens() -> Got<Vec<Screen>>;
    windows() -> Got<Vec<Window>>;
    tree(window: u64, most: usize) -> Got<Tree>;
    more(window: u64, most: std::time::Duration) -> Got<usize>;
    node(id: &str) -> Got<Option<Node>>;
    under(window: u64, x: i32, y: i32, until: &str) -> Got<Option<Vec<Node>>>;
    focus() -> Got<Focus>;
    unfold(id: &str) -> Got<bool>;
    trouble() -> Option<String>;
    capture(area: Rect) -> Got<Picture>;
    taken() -> Option<Instant>;
    portrait(window: u64) -> Got<Option<Picture>>;
    stirred(most: std::time::Duration) -> Stirred;
    notices() -> Got<Vec<Window>>;
    glimpse(area: Rect) -> Got<Vec<u8>>;
    at(x: i32, y: i32) -> Got<Option<u64>>;
    pointer() -> Got<Pointer>;
    person() -> Got<Person>;
    grabs(id: &str) -> Got<bool>;
    leave_keys(opens: Option<u64>) -> Got<bool>;
    takes(window: u64, node: Option<&str>, step: &Step) -> Got<Sent>;
    ready(window: u64, node: &str) -> Got<()>;
    cursor(at: Option<(i32, i32)>, window: u64) -> ();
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

/// A call as Meccha makes it: orders go on between calls. What the "model"
/// asks and is told is printed.
pub fn call(session: &str, input: Value) -> Reply {
    let ask = Ask { session: session.into(), input: input.clone(), sees: true, pointer: false, shared: Shared::Idle, stop: Arc::new(AtomicBool::new(false)), hold: Arc::default(), more: None };
    let began = Instant::now();
    let r = meccha_desk::worker::run(&backend(), ask, Box::new(All)).unwrap();
    if session == "model" {
        println!("\n>>> {input}\n    {} ms{}\n{}", began.elapsed().as_millis(), if r.error { ", an error" } else { "" }, r.text);
    }
    r
}

/// Meccha's hands on this machine's desktop.
pub fn hands() -> Session {
    Session(Hands::new(Box::new(Timed(meccha_desk::open(&backend()).unwrap()))))
}

impl Session {
    pub fn call(&mut self, input: Value) -> Reply {
        let began = Instant::now();
        let r = self.0.run(&ask(input.clone()), &mut All);
        println!("\n>>> {input}\n    {} ms{} ({})\n{}", began.elapsed().as_millis(), if r.error { ", an error" } else { "" }, laps(), r.text);
        r
    }

    /// The same without a word: how long it took, what it took that long
    /// for, and what was told.
    pub fn quiet(&mut self, input: Value) -> (u128, String, String) {
        laps();
        let began = Instant::now();
        let r = self.0.run(&ask(input), &mut All);
        (began.elapsed().as_millis(), laps(), r.text)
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

pub struct App(pub std::process::Child);

impl Drop for App {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub fn ask(input: Value) -> Ask {
    Ask { session: "t".into(), input, sees: true, pointer: true, shared: Shared::Idle, stop: Arc::new(AtomicBool::new(false)), hold: Arc::default(), more: None }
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

/// What was tried, whether it worked, by which way and how long it took.
pub struct Row {
    pub what: &'static str,
    pub ok: bool,
    pub way: &'static str,
    pub ms: u128,
    pub said: String,
}

/// Try it; it worked when the window then says `text`.
pub fn attempt(s: &mut Session, rows: &mut Vec<Row>, on: &str, what: &'static str, input: Value, text: &str) {
    attempt_on(&mut |input| s.call(input), rows, on, what, input, text);
}

/// The same on whichever desktop these calls go to.
pub fn attempt_on(call: &mut dyn FnMut(Value) -> Reply, rows: &mut Vec<Row>, on: &str, what: &'static str, input: Value, text: &str) {
    let began = Instant::now();
    let r = call(input);
    let ms = began.elapsed().as_millis();
    let way = if r.text.contains("shared mouse") { "shared" } else if r.text.contains("only the real mouse") || r.text.contains("cannot type or click beside") { "none" } else { "beside" };
    let mut ok = !r.error && r.text.contains(text);
    if !ok && !r.error {
        // It may be told a moment later.
        ok = !call(json!({"action": "wait", "window": on, "text": text, "seconds": 2})).error;
        // Waiting does not mind small letters: a field has to hold what was typed.
        if ok && text.starts_with("= ") {
            ok = call(json!({"action": "state", "window": on})).text.contains(text);
        }
    }
    rows.push(Row { what, ok, way, ms, said: r.text.lines().next().unwrap_or("").chars().take(110).collect() });
}

pub fn table(rows: &[Row]) {
    for r in rows {
        println!("| {:<28} | {} | {:<6} | {:>5} ms | {}", r.what, if r.ok { "yes" } else { "NO " }, r.way, r.ms, r.said);
    }
}

/// The window of this title, once it is there.
pub fn window(desk: &mut dyn Desk, title: &str) -> Window {
    let end = Instant::now() + std::time::Duration::from_secs(40);
    loop {
        if let Some(w) = desk.windows().unwrap().into_iter().find(|w| w.title.starts_with(title)) {
            return w;
        }
        assert!(Instant::now() < end, "no window {title}");
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}

pub fn file(name: &str) -> String {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join(name).to_string_lossy().replace('\\', "/")
}

/// This machine's browser, made like Chrome, and what makes it show one of
/// the pages here in a window of its own.
pub fn browser(page: &str) -> Option<(String, Vec<String>)> {
    let web = ["C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe", "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome", "/usr/bin/google-chrome"];
    let program = web.iter().find(|p| std::path::Path::new(p).exists())?;
    let (page, place) = (file(page), std::env::temp_dir().join(format!("desk-web-{}", std::process::id())));
    let mut args = vec![format!("--app=file://{}{page}", if page.starts_with('/') { "" } else { "/" }), format!("--user-data-dir={}", place.display())];
    args.extend(["--no-first-run", "--no-default-browser-check", "--window-position=120,90", "--window-size=640,600"].map(String::from));
    if cfg!(target_os = "macos") {
        // Else it asks for the person's password there before anything else.
        args.push("--use-mock-keychain".into());
    }
    if cfg!(target_os = "linux") {
        // The machine lets no program make the browser's walls.
        args.push("--no-sandbox".into());
    }
    Some((program.to_string(), args))
}

/// Any program.
pub fn run(program: &str, args: &[String]) -> Option<App> {
    std::process::Command::new(program).args(args).spawn().ok().map(App)
}

/// Whether this is a machine nobody else works on.
pub fn asked() -> bool {
    let yes = std::env::var_os("MECCHA_DESK_TEST").is_some();
    if !yes {
        eprintln!("not asked for (MECCHA_DESK_TEST=1)");
    }
    yes
}

/// The same of a program by its name, and what the system wrote down of it.
pub fn stuck_by_name(name: &str) {
    if cfg!(target_os = "macos") {
        let out = |program: &str, args: &[&str]| std::process::Command::new(program).args(args).output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
        let all = out("pgrep", &["-x", name]);
        println!("{name} runs as: {:?}", all.split_whitespace().collect::<Vec<_>>());
        all.split_whitespace().filter_map(|p| p.parse().ok()).for_each(stuck);
        // Terminal was seen to wait for this one for good before it had a
        // window.
        out("pgrep", &["iconservices"]).split_whitespace().filter_map(|p| p.parse().ok()).for_each(stuck);
        let log = out("/usr/bin/log", &["show", "--last", "2m", "--style", "compact", "--predicate", &format!("process == \"{name}\"")]);
        let lines: Vec<&str> = log.lines().collect();
        println!("LOG of {name}, its last lines:\n{}", lines[lines.len().saturating_sub(60)..].join("\n"));
    }
}

/// What a program that does not come on waits for, call by call: only macOS
/// tells it without more tools.
pub fn stuck(pid: u32) {
    if cfg!(target_os = "macos") {
        let out = std::process::Command::new("sudo").args(["-n", "/usr/bin/sample", &pid.to_string(), "2", "-mayDie", "-file", "/dev/stdout"]).output();
        let out = out.map_or_else(|e| e.to_string(), |o| String::from_utf8_lossy(&[o.stdout, o.stderr].concat()).into_owned());
        println!("WAITING, process {pid}:\n{}", out.lines().take(160).collect::<Vec<_>>().join("\n"));
    }
}
