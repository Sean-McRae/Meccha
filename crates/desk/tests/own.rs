//! Screens of their own for two agents at once, on a real system: what one
//! does arrives in its own program, and neither the other nor the person,
//! who has the same program open, notices any of it. They work only when
//! they are asked for: MECCHA_DESK_TEST=1, on a machine nobody else works
//! on, with the programs of `real_window.rs`. On Windows also
//! MECCHA_DESK_OWN_HELPER, built from examples/own.rs.
mod common;

use common::{app, asked, attempt_on, backend, browser, table, window, All, Row};
use meccha_desk::hands::Reply;
use meccha_desk::{own, worker, Backend, Button, Desk, Step, WindowDo};
use serde_json::{json, Value};
use std::time::{Duration, Instant};

fn on(id: &str) -> Backend {
    Backend::Own(id.into())
}

fn call(id: &str, input: Value) -> Reply {
    let began = Instant::now();
    let r = worker::run(&on(id), common::ask(input.clone()), Box::new(All)).unwrap();
    println!("\n{id} >>> {input}\n    {} ms{}\n{}", began.elapsed().as_millis(), if r.error { ", an error" } else { "" }, r.text);
    r
}

fn ok(id: &str, input: Value) -> Reply {
    let r = call(id, input.clone());
    assert!(!r.error, "{id}, {input}: {}", r.text);
    r
}

fn says(id: &str, text: &str) {
    ok(id, json!({"action": "wait", "text": text, "seconds": 8}));
}

/// The test window as this screen would start it, with a title of its own.
fn open(id: &str, title: &str) {
    let line = std::env::var("MECCHA_DESK_APP").unwrap_or_else(|_| std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/examples/test_window.exe").to_string_lossy().into_owned());
    let mut parts: Vec<String> = line.split('|').map(String::from).collect();
    let program = parts.remove(0);
    parts.extend([title.to_string(), "60".into(), "40".into()]);
    let r = ok(id, json!({"action": "open", "name": program, "args": parts}));
    assert!(r.text.contains(title), "{}", r.text);
}

/// How things stand for the person.
#[derive(Debug, PartialEq)]
struct Theirs {
    front: u64,
    pointer: (i32, i32),
    clipboard: String,
    windows: Vec<String>,
}

fn theirs(desk: &mut dyn Desk) -> Theirs {
    let p = desk.pointer().unwrap();
    // The system brings up windows of its own there when it likes.
    let windows = desk.windows().unwrap().into_iter().filter(|w| ["Theirs", "Screen", "Question", "Desk form", "one", "two"].iter().any(|t| w.title.starts_with(t)) || w.title.contains("conhost")).map(|w| format!("{} {:?} {:?}", w.id, w.title, w.rect)).collect();
    Theirs { front: desk.person().unwrap().window, pointer: (p.x, p.y), clipboard: desk.clipboard().unwrap(), windows }
}

fn pids(id: &str) -> Vec<u32> {
    let mut all: Vec<u32> = worker::windows(&on(id)).iter().map(|w| w.pid).collect();
    all.sort();
    all.dedup();
    all
}

fn runs(pid: u32) -> bool {
    if cfg!(windows) {
        let out = std::process::Command::new("tasklist").args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"]).output().unwrap();
        String::from_utf8_lossy(&out.stdout).contains(&format!("\"{pid}\""))
    } else {
        std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|s| !s.contains(") Z"))
    }
}

fn ends(pid: u32) -> bool {
    let end = Instant::now() + Duration::from_secs(5);
    while runs(pid) {
        if Instant::now() > end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    true
}

#[test]
fn where_there_is_none_it_is_said() {
    if !cfg!(any(windows, target_os = "linux")) {
        let e = own::open("a").unwrap_err();
        assert!(e.contains("no second screen") && !own::is_open("a"), "{e}");
        let r = worker::run(&on("a"), common::ask(json!({"action": "screenshot"})), Box::new(All));
        assert!(r.is_err(), "it does not go to the person's screen instead");
    }
}

#[test]
fn two_agents_work_at_once_and_the_person_notices_nothing() {
    if !asked() || !cfg!(any(windows, target_os = "linux")) {
        return;
    }
    let mut desk = meccha_desk::open(&backend()).unwrap();
    let person = app(&["Theirs", "300", "200"]);
    let w = window(desk.as_mut(), "Theirs");
    desk.window(w.id, WindowDo::Focus).unwrap();
    desk.input(&[Step::Move { x: 77, y: 88 }]).unwrap();
    desk.set_clipboard("the person's words").unwrap();
    std::thread::sleep(Duration::from_millis(800));
    let before = theirs(desk.as_mut());
    assert_eq!((before.front, before.clipboard.as_str()), (w.id, "the person's words"));

    let began = Instant::now();
    for id in ["a", "b"] {
        println!("{id}: {}", own::open(id).unwrap());
    }
    println!("both are open after {} ms", began.elapsed().as_millis());
    assert!(call("a", json!({"action": "screenshot"})).text.contains("nothing is open on this screen"));

    // Side by side, each in its own program.
    std::thread::scope(|s| {
        for (id, title, name) in [("a", "Screen a", "Anna"), ("b", "Screen b", "Berta")] {
            s.spawn(move || {
                open(id, title);
                ok(id, json!({"action": "type", "target": "Name", "text": name}));
                ok(id, json!({"action": "click", "target": "Greet"}));
                says(id, &format!("Hello {name}"));
            });
        }
    });
    for (id, mine, other) in [("a", "Anna", "Berta"), ("b", "Berta", "Anna")] {
        let all = ok(id, json!({"action": "state"})).text;
        assert!(all.contains(mine) && !all.contains(other) && !all.contains("Theirs"), "{all}");
    }

    // By place, as a mouse does it: the button brings up a question, and
    // that one is answered by key.
    let mut hand = meccha_desk::open(&on("a")).unwrap();
    let w = window(hand.as_mut(), "Screen a");
    let button = hand.tree(w.id, 1_000).unwrap().nodes.into_iter().find(|n| n.name == "Ask me").unwrap();
    let (x, y) = button.rect.center();
    hand.deliver(w.id, None, &[Step::Move { x, y }, Step::Down { button: Button::Left, count: 1 }, Step::Up { button: Button::Left, count: 1 }]).unwrap();
    window(hand.as_mut(), "Question");
    drop(hand);
    ok("a", json!({"action": "click", "window": "Question", "target": "Yes"}));
    ok("a", json!({"action": "wait", "window": "Screen a", "text": "Said yes", "seconds": 8}));

    // The whole of it can be seen.
    let r = ok("a", json!({"action": "screenshot"}));
    assert!(r.asked().is_some_and(|k| !k.picture.plain()), "{}", r.text);

    // What one copies is its own.
    for keys in ["ctrl+a", "ctrl+c"] {
        ok("a", json!({"action": "key", "keys": keys, "target": "Name"}));
    }
    std::thread::sleep(Duration::from_millis(500));
    assert!(ok("a", json!({"action": "clipboard"})).text.contains("Anna"));
    assert!(!ok("b", json!({"action": "clipboard"})).text.contains("Anna"));
    ok("b", json!({"action": "clipboard", "text": "from b"}));
    for keys in ["ctrl+a", "ctrl+v"] {
        ok("b", json!({"action": "key", "keys": keys, "target": "Name"}));
    }
    ok("b", json!({"action": "click", "target": "Greet"}));
    says("b", "Hello from b");

    assert_eq!(theirs(desk.as_mut()), before);

    // One ends, with all that was started there and nothing else.
    let (a, b) = (pids("a"), pids("b"));
    println!("a has {a:?}, b has {b:?}, the person has {}", person.0.id());
    assert!(!a.is_empty() && !b.is_empty() && a.iter().all(|p| !b.contains(p) && *p != person.0.id()));
    assert!(own::close("a") && !own::is_open("a") && !own::close("a"));
    assert!(a.iter().all(|p| ends(*p)), "{a:?} still run");
    assert!(own::is_open("b") && b.iter().all(|p| runs(*p)) && runs(person.0.id()));
    assert!(worker::run(&on("a"), common::ask(json!({"action": "screenshot"})), Box::new(All)).is_err());
    ok("b", json!({"action": "type", "target": "Name", "text": "Bea", "clear": true}));
    own::close_all();
    assert!(b.iter().all(|p| ends(*p)), "{b:?} still run");
    assert!(runs(person.0.id()));
    assert_eq!(theirs(desk.as_mut()), before);
}

/// Programs that are made in other ways, each tried in the ways people use
/// them. What does not work is told; what is asserted has to.
#[test]
fn programs_of_other_kinds_work_there_too() {
    if !asked() || !cfg!(any(windows, target_os = "linux")) {
        return;
    }
    let mut desk = meccha_desk::open(&backend()).unwrap();
    let before = theirs(desk.as_mut());
    own::open("c").unwrap();
    let mut rows: Vec<Row> = Vec::new();
    let mut attempt = |on: &str, what, input, text: &str| attempt_on(&mut |i| call("c", i), &mut rows, on, what, input, text);

    let (program, mut args) = browser("form.html").expect("a browser");
    // Its profile is none of the person's without being told so.
    args.retain(|a| !a.starts_with("--user-data-dir"));
    attempt("Desk form", "browser: open", json!({"action": "open", "name": program, "args": args}), "Desk form");
    attempt("Desk form", "browser: type", json!({"action": "type", "window": "Desk form", "target": "Name", "text": "Carla"}), "Carla");
    attempt("Desk form", "browser: click", json!({"action": "click", "window": "Desk form", "target": "Greet"}), "Hello Carla");
    attempt("Desk form", "browser: tick", json!({"action": "click", "window": "Desk form", "target": "Loud"}), "Loud on");
    attempt("Desk form", "browser: copy", json!({"action": "batch", "window": "Desk form", "steps": [{"action": "key", "keys": "ctrl+a", "target": "Name"}, {"action": "key", "keys": "ctrl+c"}, {"action": "wait", "seconds": 1}, {"action": "clipboard"}]}), "Carla");
    if cfg!(windows) {
        attempt("cmd", "console: open", json!({"action": "open", "name": "cmd"}), "Microsoft Corporation");
        attempt("cmd", "console: type", json!({"action": "type", "window": "cmd", "text": "echo one%OS%two", "enter": true}), "oneWindows_NTtwo");
        open("c", "Screen c");
        ok("c", json!({"action": "type", "window": "Screen c", "target": "Name", "text": "Carla"}));
        attempt("Screen c", "menu: right-click", json!({"action": "right", "window": "Screen c", "target": "Name"}), "Select All");
        attempt("Screen c", "menu: choose", json!({"action": "batch", "window": "Screen c", "steps": [{"action": "click", "target": "Select All"}, {"action": "type", "text": "Dora"}, {"action": "click", "target": "Greet"}]}), "Hello Dora");
    } else {
        attempt("one", "console: open", json!({"action": "open", "name": "xterm", "args": ["-T", "one", "-e", "sh"]}), "one");
        attempt("two", "console: type", json!({"action": "type", "window": "one", "text": "printf '\\033]0;two\\007'", "enter": true}), "two");
    }
    let r = ok("c", json!({"action": "screenshot"}));
    if let (Some(k), Ok(to)) = (r.asked(), std::env::var("MECCHA_DESK_PICTURES")) {
        let _ = std::fs::write(std::path::Path::new(&to).join("own-screen.png"), k.picture.png().unwrap());
    }
    table(&rows);
    let all = pids("c");
    own::close("c");
    assert!(all.iter().all(|p| ends(*p)), "{all:?} still run");
    assert_eq!(theirs(desk.as_mut()), before);
    // What is not tried on a system is no row.
    let not: Vec<_> = rows.iter().filter(|r| !r.ok).map(|r| r.what).collect();
    assert!(not.is_empty() && rows.len() >= 7, "{not:?}");
}
