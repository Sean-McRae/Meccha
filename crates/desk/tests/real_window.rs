//! A real window on a real desktop, worked with as a model works with it.
//! It moves the mouse and types, so it runs only where nobody else does:
//! `MECCHA_DESK_TEST=1`, and `MECCHA_DESK_APP` starts the window (on Windows
//! the example `test_window` is found by itself).

use meccha_desk::hands::{Ask, Hands, Reply, Shown, Watch};
use meccha_desk::{Backend, Step};
use serde_json::{json, Value};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, Instant};

struct All;

impl Watch for All {
    fn may(&mut self, program: &str, _: &Value) -> Result<(), String> {
        if program == "the desktop" { Err("not the desktop".into()) } else { Ok(()) }
    }
    fn shown(&mut self, _: &Shown) {}
}

fn backend() -> Backend {
    if cfg!(windows) {
        Backend::Windows
    } else if cfg!(target_os = "macos") {
        Backend::MacOs
    } else {
        Backend::X11(std::env::var("DISPLAY").unwrap_or_default())
    }
}

struct Session(Hands);

impl Session {
    fn call(&mut self, input: Value) -> Reply {
        let began = Instant::now();
        let ask = Ask { session: "t".into(), input: input.clone(), sees: true, pointer: true, stop: Arc::new(AtomicBool::new(false)) };
        let r = self.0.run(&ask, &mut All);
        println!("\n>>> {input}\n    {} ms{}\n{}", began.elapsed().as_millis(), if r.error { ", an error" } else { "" }, r.text);
        r
    }

    fn ok(&mut self, input: Value) -> Reply {
        let r = self.call(input.clone());
        assert!(!r.error, "{input}: {}", r.text);
        r
    }

    /// The window says it, now or in a moment.
    fn says(&mut self, text: &str) {
        self.ok(json!({"action": "wait", "text": text, "seconds": 8}));
    }
}

struct App(std::process::Child);

impl Drop for App {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn app() -> App {
    let line = std::env::var("MECCHA_DESK_APP").unwrap_or_else(|_| {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/examples/test_window.exe").to_string_lossy().into_owned()
    });
    let mut parts = line.split('|');
    App(std::process::Command::new(parts.next().unwrap()).args(parts).spawn().unwrap_or_else(|e| panic!("{line}: {e}")))
}

fn many(ms: &mut [u128]) -> String {
    ms.sort_unstable();
    format!("median {} ms, slowest {} ms", ms[ms.len() / 2], ms[ms.len() - 1])
}

#[test]
fn a_window_is_worked_with_from_start_to_end() {
    if std::env::var_os("MECCHA_DESK_TEST").is_none() {
        eprintln!("not asked for (MECCHA_DESK_TEST=1)");
        return;
    }
    let _app = app();
    let mut s = Session(Hands::new(meccha_desk::open(&backend()).unwrap()));
    s.ok(json!({"action": "wait", "window": "Desk test", "seconds": 60}));
    s.ok(json!({"action": "window", "window": "Desk test", "do": "focus"}));
    s.ok(json!({"action": "wait", "text": "Greet", "seconds": 20}));

    // What is there.
    let r = s.ok(json!({"action": "state"}));
    for word in ["Desk test", "Greet", "Loud", "Name", "Banana", "Nothing yet"] {
        assert!(r.text.contains(word), "{word}");
    }

    // Typing any letters, a button by its name.
    s.ok(json!({"action": "type", "target": "Name", "text": "Ada Ünal 語 😀 {+^%}~"}));
    let r = s.ok(json!({"action": "click", "target": "Greet"}));
    assert!(r.text.contains("Hello Ada Ünal 語 😀 {+^%}~"), "the answer says what changed");
    assert!(r.shown.picture.is_some() && r.shown.pointer.is_some(), "a picture, and where");
    // The same with the mouse, which has to aim.
    s.ok(json!({"action": "set", "target": "Name", "value": "Bob"}));
    let r = s.ok(json!({"action": "click", "target": "Greet", "by": "mouse"}));
    assert!(r.text.contains("Hello Bob"));
    // And at a point of a picture.
    s.ok(json!({"action": "set", "target": "Name", "value": "Eve"}));
    let r = s.ok(json!({"action": "find", "query": "Greet"}));
    let index = r.text.split('[').nth(1).unwrap().split(']').next().unwrap().to_string();
    let shot = s.ok(json!({"action": "screenshot", "window": "Desk test"}));
    let p = shot.shown.picture.unwrap();
    assert!(p.w > 300 && p.h > 200 && !p.plain(), "{}x{}", p.w, p.h);
    let at = s.ok(json!({"action": "hover", "target": index})).shown.pointer.unwrap();
    let r = s.ok(json!({"action": "click", "x": at.0, "y": at.1}));
    assert!(r.text.contains("Hello Eve"), "{}", r.text);

    // Keys: everything marked, replaced, and Enter to nobody.
    let all = if cfg!(target_os = "macos") { "cmd+a" } else { "home shift+end" };
    s.ok(json!({"action": "click", "target": "Name"}));
    s.ok(json!({"action": "batch", "steps": [{"action": "key", "keys": all}, {"action": "type", "text": "Zoë"}, {"action": "click", "target": "Greet"}]}));
    s.says("Hello Zoë");
    s.ok(json!({"action": "type", "target": "Name", "text": "Pasted ✓", "clear": true, "paste": true}));
    s.ok(json!({"action": "click", "target": "Greet"}));
    s.says("Hello Pasted ✓");

    // On and off, one of many, one of a list.
    s.ok(json!({"action": "set", "target": "Loud", "value": true}));
    s.says("Loud on");
    let r = s.ok(json!({"action": "set", "target": "Loud", "value": true}));
    assert!(r.text.contains("is checked"));
    let r = s.ok(json!({"action": "click", "target": "Banana"}));
    assert!(r.text.contains("Took Banana") || r.text.contains("selected"), "{}", r.text);
    s.ok(json!({"action": "set", "target": "Color", "value": "Blue"}));
    s.says("Color Blue");
    s.ok(json!({"action": "scroll", "target": "Cherry", "amount": 5}));
    // One far down the list is brought into view first.
    let r = s.ok(json!({"action": "click", "target": "Fruit 33", "by": "mouse"}));
    assert!(r.text.contains("Took Fruit 33") || r.text.contains("selected"), "{}", r.text);

    // Several lines.
    s.ok(json!({"action": "type", "target": "Notes", "text": "one\ntwo\nthree"}));

    // A password field is not typed into, nor is its text ever told.
    let r = s.call(json!({"action": "type", "target": "Password", "text": "x"}));
    assert!(r.error && r.text.contains("password"), "{}", r.text);

    // A dialog comes up, is seen and answered.
    let r = s.ok(json!({"action": "click", "target": "Ask me"}));
    assert!(r.text.contains("Go on with it?"), "{}", r.text);
    s.ok(json!({"action": "click", "target": "Yes"}));
    s.says("Said yes");

    // Pictures: with indexes, and a part in full.
    s.ok(json!({"action": "screenshot", "window": "Desk test", "marks": true}));
    let r = s.ok(json!({"action": "screenshot", "region": [0, 0, 200, 100]}));
    assert!(r.shown.picture.is_some());
    let whole = s.ok(json!({"action": "screenshot"}));
    assert!(whole.shown.picture.is_some_and(|p| p.w.max(p.h) <= 1_568));

    // The window itself.
    s.ok(json!({"action": "window", "window": "Desk test", "do": "move", "x": 200, "y": 140}));
    let r = s.ok(json!({"action": "set", "target": "Name", "value": "Moved"}));
    assert!(!r.error);
    s.ok(json!({"action": "click", "target": "Greet", "by": "mouse"}));
    s.says("Hello Moved");

    // The clipboard.
    s.ok(json!({"action": "clipboard", "text": "Grüße\nzwei"}));
    assert!(s.ok(json!({"action": "clipboard"})).text.contains("Grüße\nzwei"));

    // What is not there is said, with what is.
    let r = s.call(json!({"action": "click", "target": "Nonsense"}));
    assert!(r.error && r.text.contains("matches \"Nonsense\"") && r.text.contains("Greet"));

    // The person takes the mouse: everything ends there.
    let other = std::thread::spawn(|| {
        let mut desk = meccha_desk::open(&backend()).unwrap();
        std::thread::sleep(Duration::from_millis(1_200));
        for i in 0..20 {
            let _ = desk.input(&[Step::Move { x: 400 + i * 8, y: 300 }]);
            std::thread::sleep(Duration::from_millis(15));
        }
    });
    let began = Instant::now();
    let r = s.call(json!({"action": "hold", "keys": "shift", "seconds": 8, "by": "shared"}));
    other.join().unwrap();
    assert!(r.error && r.text.contains("took over") && began.elapsed() < Duration::from_secs(5), "{}", r.text);

    // How quick it is.
    let (mut states, mut clicks, mut moves) = (vec![], vec![], vec![]);
    let w = s.0.desk().windows().unwrap().into_iter().find(|w| w.title == "Desk test").unwrap();
    for _ in 0..15 {
        let t = Instant::now();
        s.0.desk().windows().unwrap();
        s.0.desk().tree(w.id, 4_000).unwrap();
        states.push(t.elapsed().as_millis());
        let t = Instant::now();
        s.0.desk().capture(w.rect).unwrap();
        moves.push(t.elapsed().as_millis());
        let t = Instant::now();
        let (x, y) = (w.rect.x + 300, w.rect.y + w.rect.h - 20);
        s.0.desk().input(&[Step::Move { x, y }, Step::Down { button: meccha_desk::Button::Left, count: 1 }, Step::Up { button: meccha_desk::Button::Left, count: 1 }]).unwrap();
        clicks.push(t.elapsed().as_millis());
    }
    println!("\nTIMES windows and controls: {}; a picture of the window: {}; a click: {}", many(&mut states), many(&mut moves), many(&mut clicks));

    // Closing it.
    let r = s.ok(json!({"action": "window", "window": "Desk test", "do": "close"}));
    assert!(r.text.contains("Closed"), "{}", r.text);
}

/// A program of the system's: started by name, written in, closed.
#[cfg(windows)]
#[test]
fn a_program_is_started_by_name_and_written_in() {
    if std::env::var_os("MECCHA_DESK_TEST").is_none() {
        return;
    }
    let mut s = Session(Hands::new(meccha_desk::open(&backend()).unwrap()));
    let r = s.ok(json!({"action": "open", "name": "notepad"}));
    assert!(r.text.contains("Opened") && r.text.contains("Notepad"), "{}", r.text);
    let r = s.ok(json!({"action": "type", "text": "Line one\nLine two: äöü 語 😀"}));
    assert!(r.text.contains("Line two: äöü 語 😀"), "{}", r.text);
    let r = s.ok(json!({"action": "window", "do": "close"}));
    assert!(r.text.contains("asking") || r.text.contains("save") || r.text.contains("Save"), "{}", r.text);
    s.ok(json!({"action": "click", "target": "Don't Save"}));
}
