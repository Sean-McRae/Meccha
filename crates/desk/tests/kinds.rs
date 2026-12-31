//! The same form in programs of other kinds: a web browser's, WPF's, Qt's.
//! Another window lies over a part of it and has the keyboard, as when the
//! person works there. Printed: what works in which kind by which way.

mod common;

use common::*;
use meccha_desk::WindowDo;
use serde_json::{json, Value};

const FORM: &str = "Desk form";

/// Work through the form in a program of this kind, which `open` starts.
fn work(kind: &str, open: impl FnOnce(&mut Session) -> Option<App>) {
    if !asked() {
        return;
    }
    let mut s = hands();
    let started = open(&mut s);
    s.ok(json!({"action": "wait", "window": FORM, "seconds": 60}));
    s.ok(json!({"action": "wait", "window": FORM, "text": "Greet", "seconds": 30}));
    let _theirs = app(&["Person", "430", "190"]);
    let theirs = window(s.0.desk(), "Person").id;
    s.0.desk().window(theirs, WindowDo::Focus).unwrap();
    // Theirs from here on: a program that has only just started may still be
    // coming to the front.
    let began = std::time::Instant::now();
    let mut since = began;
    while since.elapsed().as_millis() < 700 {
        std::thread::sleep(std::time::Duration::from_millis(30));
        if s.0.desk().person().unwrap().window != theirs {
            assert!(began.elapsed().as_secs() < 20, "the person's window does not stay in front");
            let _ = s.0.desk().window(theirs, WindowDo::Focus);
            since = std::time::Instant::now();
        }
    }
    println!("The person's window has been in front and at rest since {} ms after it was put there.", (since - began).as_millis());
    let at = s.0.desk().pointer().unwrap();
    let mut rows = Vec::new();
    let mut lost = Vec::new();
    let mut go = |s: &mut Session, what: &'static str, mut input: Value, text: &str| {
        input["window"] = json!(FORM);
        attempt(s, &mut rows, FORM, what, input, text);
        let (now, p) = (s.0.desk().person().unwrap().window, s.0.desk().pointer().unwrap());
        if now != theirs || (p.x, p.y) != (at.x, at.y) {
            let all = s.0.desk().windows().unwrap();
            let name = |id: u64| all.iter().find(|w| w.id == id).map_or(format!("window {id}"), |w| format!("{} \"{}\"", w.program, w.title));
            println!("LOST after {what}: in front is {}, the pointer went from {},{} to {},{}", name(now), at.x, at.y, p.x, p.y);
            lost.push(what);
            let _ = s.0.desk().window(theirs, WindowDo::Focus);
        }
    };
    go(&mut s, "read", json!({"action": "state"}), "Greet");
    go(&mut s, "picture of a covered window", json!({"action": "screenshot"}), "Picture ");
    if cfg!(target_os = "linux") {
        // The person's keyboard before a second one was ever in the window:
        // what fails here has nothing to do with it.
        go(&mut s, "real keys at first", json!({"action": "type", "target": "Name", "text": "Kim", "clear": true, "by": "shared"}), "= \"Kim\"");
        go(&mut s, "and again", json!({"action": "type", "target": "Name", "text": "Lou", "clear": true, "by": "shared"}), "= \"Lou\"");
    }
    go(&mut s, "type into a field", json!({"action": "type", "target": "Name", "text": "Ada", "clear": cfg!(target_os = "linux")}), "Ada");
    go(&mut s, "press a button", json!({"action": "click", "target": "Greet"}), "Hello Ada");
    go(&mut s, "clear and type", json!({"action": "type", "target": "Name", "text": "Bob", "clear": true}), "Bob");
    go(&mut s, "aim at a button", json!({"action": "click", "target": "Greet", "by": "mouse"}), "Hello Bob");
    go(&mut s, "a key combination", json!({"action": "key", "target": "Name", "keys": if cfg!(target_os = "macos") { "cmd+a" } else { "ctrl+a" }}), "Pressed");
    go(&mut s, "write over it", json!({"action": "type", "text": "Eve"}), "= \"Eve\"");
    go(&mut s, "tick a box", json!({"action": "set", "target": "Loud", "value": true}), "Loud on");
    go(&mut s, "choose from a list", json!({"action": "set", "target": "Color", "value": "Blue"}), "Color Blue");
    go(&mut s, "take a row", json!({"action": "click", "target": "Fruit 2"}), "Took Fruit 2");
    go(&mut s, "scroll", json!({"action": "scroll", "target": "Fruits", "amount": 5}), "Scrolled");
    go(&mut s, "a row out of view", json!({"action": "click", "target": "Fruit 33"}), "Took Fruit 33");
    let shot = s.ok(json!({"action": "screenshot", "window": FORM})).shown.picture.unwrap();
    let w = window(s.0.desk(), FORM);
    let k = shot.w as f64 / w.rect.w as f64;
    let (x, y) = (300, w.rect.h - 110);
    go(&mut s, "draw by dragging", json!({"action": "drag", "x": x as f64 * k, "y": y as f64 * k, "to_x": (x + 100) as f64 * k, "to_y": (y + 20) as f64 * k}), "Drew ");
    // Then the person goes on there themselves, with their own keyboard.
    attempt(&mut s, &mut rows, FORM, "real keys afterwards", json!({"action": "type", "window": FORM, "target": "Name", "text": "Zoe Q", "clear": true, "by": "shared"}), "= \"Zoe Q\"");
    println!("\nKIND {kind} on {}", std::env::consts::OS);
    table(&rows);
    println!("KEPT for the person: window in front and pointer{}", if lost.is_empty() { String::new() } else { format!(", but not after: {lost:?}") });
    // One that Meccha opened has nobody else to close it.
    if started.is_none() {
        let id = window(s.0.desk(), FORM).id;
        let _ = s.0.desk().window(id, WindowDo::Close);
    }
    // What a person does most must work everywhere.
    let most = ["read", "type into a field", "press a button", "clear and type", "tick a box"];
    let failed: Vec<&str> = rows.iter().filter(|r| !r.ok && most.contains(&r.what)).map(|r| r.what).collect();
    assert!(failed.is_empty(), "{kind}: {failed:?}");
    assert!(cfg!(target_os = "macos") || rows.last().is_some_and(|r| r.ok), "{kind}: the person can no longer write there");
}

#[test]
fn a_form_in_a_browser() {
    let Some((program, args)) = browser("form.html").filter(|_| asked()) else { return };
    work("Chromium", |s| {
        if cfg!(target_os = "linux") {
            // There it names its controls only when Meccha opens it.
            s.0.desk().open(&program, &args).unwrap();
            return None;
        }
        run(&program, &args)
    });
}

#[cfg(windows)]
#[test]
fn a_form_in_wpf() {
    let args = ["-NoProfile", "-STA", "-ExecutionPolicy", "Bypass", "-File", &file("form.ps1")].map(String::from);
    work("WPF", |_| run("powershell", &args));
}

#[cfg(target_os = "linux")]
#[test]
fn a_form_in_qt() {
    work("Qt", |_| run("python3", &[file("form_qt.py")]));
}

/// The program that the workflow has put there for this.
fn given(named: &str) -> Option<String> {
    std::env::var(named).ok().filter(|_| asked())
}

#[test]
fn a_form_in_electron() {
    let Some(program) = given("MECCHA_DESK_ELECTRON") else { return };
    let mut args = vec![file("electron")];
    if cfg!(target_os = "macos") {
        args.push("--use-mock-keychain".into());
    }
    work("Electron", |s| {
        if cfg!(target_os = "linux") {
            args.push("--no-sandbox".into());
            s.0.desk().open(&program, &args).unwrap();
            return None;
        }
        run(&program, &args)
    });
}

#[cfg(windows)]
#[test]
fn a_form_in_winui() {
    let Some(program) = given("MECCHA_DESK_WINUI") else { return };
    work("WinUI", |_| run(&program, &[]));
}
