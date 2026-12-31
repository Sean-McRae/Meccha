//! The person's own programs go on hearing the person's own keyboard and
//! mouse: before Meccha was ever there, while it works in another window,
//! after it has gone, and after it was killed in the middle of something.
//! Theirs is a program of another kind each time.

mod common;

use common::*;
use meccha_desk::{Button, Desk, Step, WindowDo};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const MINE: &str = "Desk test";

/// What Meccha does meanwhile, by every way it has.
fn work() -> Vec<Value> {
    vec![
        json!({"action": "type", "window": MINE, "target": "Name", "text": "Ada", "clear": true}),
        json!({"action": "click", "window": MINE, "target": "Greet"}),
        json!({"action": "click", "window": MINE, "target": "Greet", "by": "mouse"}),
        json!({"action": "key", "window": MINE, "target": "Name", "keys": if cfg!(target_os = "macos") { "cmd+a" } else { "ctrl+a" }}),
        json!({"action": "set", "window": MINE, "target": "Color", "value": "Blue"}),
        json!({"action": "batch", "window": MINE, "steps": [{"action": "click", "window": MINE, "target": "Tools"}, {"action": "click", "target": "Wipe board"}]}),
        json!({"action": "scroll", "window": MINE, "target": "Cherry", "amount": 3}),
        json!({"action": "hover", "window": MINE, "target": "Greet"}),
    ]
}

/// The Meccha that is killed, in a process of its own.
#[test]
fn one_that_is_killed() {
    if std::env::var_os("MECCHA_DESK_KILLED").is_none() {
        return;
    }
    let mut s = hands();
    s.ok(json!({"action": "state", "window": MINE}));
    println!("AT WORK");
    loop {
        work().into_iter().for_each(|w| drop(s.call(w)));
    }
}

/// One of the person's programs, and how what they wrote there is read.
struct Theirs {
    title: &'static str,
    /// What a terminal took down, line by line.
    lines: Option<String>,
}

/// One key of the person's.
fn press(desk: &mut dyn Desk, key: &str) {
    desk.input(&[Step::Press { key: key.into() }]).unwrap();
    std::thread::sleep(Duration::from_millis(8));
    desk.input(&[Step::Let { key: key.into() }]).unwrap();
    std::thread::sleep(Duration::from_millis(22));
}

fn bare(text: &str) -> String {
    text.split_whitespace().collect()
}

impl Theirs {
    fn window(&self, desk: &mut dyn Desk) -> meccha_desk::Window {
        let end = Instant::now() + Duration::from_secs(60);
        loop {
            if let Some(w) = desk.windows().unwrap().into_iter().find(|w| w.title.contains(self.title)) {
                return w;
            }
            if Instant::now() > end && self.lines.is_some() {
                stuck_by_name("Terminal");
            }
            assert!(Instant::now() < end, "no window {}, only {:?}", self.title, desk.windows().unwrap().iter().map(|w| format!("{} {:?}", w.program, w.title)).collect::<Vec<_>>());
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    fn field(&self, desk: &mut dyn Desk) -> Option<meccha_desk::Node> {
        let id = self.window(desk).id;
        desk.tree(id, 8_000).ok()?.nodes.into_iter().find(|n| n.name.trim_end_matches(':') == "Name" && !matches!(n.role.as_str(), "text" | "label") && !n.rect.empty())
    }

    fn says(&self, desk: &mut dyn Desk) -> String {
        match &self.lines {
            Some(path) => bare(&std::fs::read_to_string(path).unwrap_or_default()),
            None => bare(&self.field(desk).and_then(|n| n.value).unwrap_or_default()),
        }
    }

    /// The person goes there with their mouse.
    fn enter(&self, desk: &mut dyn Desk) {
        let id = self.window(desk).id;
        desk.window(id, WindowDo::Focus).unwrap();
        std::thread::sleep(Duration::from_millis(500));
        // A click in a console window there begins to mark text.
        if self.lines.is_some() && cfg!(windows) {
            return;
        }
        let (x, y) = if self.lines.is_some() {
            self.window(desk).rect.center()
        } else {
            let end = Instant::now() + Duration::from_secs(40);
            loop {
                if let Some(n) = self.field(desk) {
                    break n.rect.center();
                }
                assert!(Instant::now() < end, "no field in {}", self.title);
                std::thread::sleep(Duration::from_millis(300));
            }
        };
        desk.input(&[Step::Move { x, y }, Step::Down { button: Button::Left, count: 1 }, Step::Up { button: Button::Left, count: 1 }]).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        // To the end of what is there already.
        if self.lines.is_none() && cfg!(target_os = "macos") {
            desk.input(&[Step::Press { key: "win".into() }]).unwrap();
            press(desk, "right");
            desk.input(&[Step::Let { key: "win".into() }]).unwrap();
        } else if self.lines.is_none() {
            press(desk, "end");
        }
        std::thread::sleep(Duration::from_millis(100));
    }

    /// The person writes with the keys of their keyboard. What they wrote.
    fn write(&self, desk: &mut dyn Desk, text: impl Iterator<Item = char>, go_on: impl Fn() -> bool) -> String {
        let mut done = String::new();
        for c in text {
            if !go_on() {
                break;
            }
            press(desk, &c.to_string());
            done.push(c);
            if self.lines.is_some() && done.len() % 50 == 0 {
                press(desk, "enter");
            }
        }
        if self.lines.is_some() {
            press(desk, "enter");
        }
        done
    }

    /// Whether what they wrote is there, after what was there before.
    fn heard(&self, desk: &mut dyn Desk, had: &mut String, wrote: &str) -> bool {
        let want = format!("{had}{wrote}");
        let end = Instant::now() + Duration::from_secs(4);
        loop {
            let now = self.says(desk);
            if now == want || Instant::now() > end {
                let ok = now == want;
                if !ok {
                    println!("WROTE {want:?}\nTHERE {now:?}");
                }
                *had = now;
                return ok;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

fn hears(kind: &str, theirs: Theirs, open: impl FnOnce() -> Option<App>) {
    if !asked() {
        return;
    }
    let _mine = app(&[]);
    let mut desk = meccha_desk::open(&backend()).unwrap();
    let desk = desk.as_mut();
    window(desk, MINE);
    let _open = open();
    let (mut had, mut rows) = (String::new(), Vec::new());

    theirs.enter(desk);
    let wrote = theirs.write(desk, "beforehand".chars(), || true);
    rows.push(("before Meccha", theirs.heard(desk, &mut had, &wrote)));

    let done = Arc::new(AtomicBool::new(false));
    let end = done.clone();
    let hand = std::thread::spawn(move || {
        let mut s = hands();
        for w in work() {
            s.call(w);
        }
        end.store(true, Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(500));
    });
    let wrote = theirs.write(desk, "whileitworks".chars().cycle(), || !done.load(Ordering::Relaxed));
    println!("THEIRS {kind}: {} letters meanwhile", wrote.len());
    rows.push(("while it works", theirs.heard(desk, &mut had, &wrote)));
    hand.join().unwrap();

    std::thread::sleep(Duration::from_millis(1_000));
    let wrote = theirs.write(desk, "afterwards".chars(), || true);
    rows.push(("after it has gone", theirs.heard(desk, &mut had, &wrote)));

    for round in 0..3u64 {
        let mut child = Command::new(std::env::current_exe().unwrap()).args(["--exact", "one_that_is_killed", "--nocapture"]).env("MECCHA_DESK_KILLED", "1").stdout(Stdio::piped()).spawn().unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines().map_while(Result::ok);
        assert!(lines.any(|l| l.contains("AT WORK")), "it did not begin");
        std::thread::spawn(move || lines.for_each(drop));
        std::thread::sleep(Duration::from_millis(400 + round * 430));
        child.kill().unwrap();
        child.wait().unwrap();
        std::thread::sleep(Duration::from_millis(700));
        // It may have been killed at its turn, with its window in front.
        theirs.enter(desk);
        let wrote = theirs.write(desk, "oncekilled".chars(), || true);
        rows.push(("after it was killed", theirs.heard(desk, &mut had, &wrote)));
    }
    desk.release();
    for (when, ok) in &rows {
        println!("THEIRS {kind} on {}: {when}: {}", std::env::consts::OS, if *ok { "every letter arrives" } else { "NOT every letter arrives" });
    }
    let lost: Vec<&str> = rows.iter().filter(|r| !r.1).map(|r| r.0).collect();
    assert!(lost.is_empty(), "{kind}: the person's keys were lost {lost:?}");
}

fn form() -> Theirs {
    Theirs { title: "Desk form", lines: None }
}

/// The program that the workflow has put there for this.
fn given(named: &str) -> Option<String> {
    std::env::var(named).ok().filter(|_| asked())
}

#[test]
fn in_a_program_of_the_systems_own_kind() {
    hears("the system's own (GTK on Linux)", Theirs { title: "Person", lines: None }, || Some(app(&["Person", "330", "250"])));
}

#[test]
fn in_a_browser() {
    let Some((program, mut args)) = browser("form.html").filter(|_| asked()) else { return };
    // So that what is written there can be read back.
    args.push("--force-renderer-accessibility".into());
    hears("Chromium", form(), || run(&program, &args));
}

#[test]
fn in_electron() {
    let Some(program) = given("MECCHA_DESK_ELECTRON") else { return };
    let mut args = vec![file("electron"), "--force-renderer-accessibility".into()];
    if cfg!(target_os = "macos") {
        args.push("--use-mock-keychain".into());
    }
    if cfg!(target_os = "linux") {
        args.push("--no-sandbox".into());
    }
    hears("Electron", form(), || run(&program, &args));
}

#[cfg(target_os = "linux")]
#[test]
fn in_qt() {
    hears("Qt", form(), || run("python3", &[file("form_qt.py")]));
}

#[cfg(windows)]
#[test]
fn in_wpf() {
    let args = ["-NoProfile", "-STA", "-ExecutionPolicy", "Bypass", "-File", &file("form.ps1")].map(String::from);
    hears("WPF", form(), || run("powershell", &args));
}

#[cfg(windows)]
#[test]
fn in_winui() {
    let Some(program) = given("MECCHA_DESK_WINUI") else { return };
    hears("WinUI", form(), || run(&program, &[]));
}

/// A console program has a window only when it does not share this one's.
fn own_window(program: &str, args: &[String]) -> Option<App> {
    let mut c = Command::new(program);
    c.args(args);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut c, 0x10);
    c.spawn().ok().map(App)
}

#[test]
fn in_a_terminal() {
    if !asked() {
        return;
    }
    let dir = std::env::temp_dir().join(format!("desk-term-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (out, script) = (dir.join("lines.txt"), dir.join(if cfg!(windows) { "desk-term.cmd" } else { "desk-term.command" }));
    let (out, script) = (out.to_string_lossy().into_owned(), script.to_string_lossy().into_owned());
    let body = if cfg!(windows) {
        format!("@echo off\r\ntitle desk-term\r\n:again\r\nset /p x=<con\r\necho(%x%>>\"{out}\"\r\ngoto again\r\n")
    } else {
        // Else the window is called as the system likes.
        format!("#!/bin/bash\nprintf '\\033]0;desk-term\\007'\nwhile IFS= read -r x; do echo \"$x\" >> \"{out}\"; done\n")
    };
    std::fs::write(&script, body).unwrap();
    let of = |all: &[&str]| all.iter().map(|a| a.to_string()).collect::<Vec<_>>();
    let (program, args) = if cfg!(windows) {
        ("cmd.exe", of(&["/c", &script]))
    } else if cfg!(target_os = "macos") {
        let _ = Command::new("chmod").args(["755", &script]).status();
        ("open", of(&["-a", "Terminal", &script]))
    } else {
        ("xterm", of(&["-T", "desk-term", "-e", "bash", &script]))
    };
    hears("a terminal", Theirs { title: "desk-term", lines: Some(out) }, || own_window(program, &args));
}
