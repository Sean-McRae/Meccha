//! The same form in programs of other kinds: a web browser's, WPF's, Qt's.
//! Another window lies over a part of it and has the keyboard, as when the
//! person works there. Printed: what works in which kind by which way.

mod common;

use common::*;
use meccha_desk::WindowDo;
use serde_json::{json, Value};

const FORM: &str = "Desk form";

fn file(name: &str) -> String {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join(name).to_string_lossy().replace('\\', "/")
}

/// The kinds that this machine has.
fn kinds() -> Vec<(&'static str, App)> {
    let mut out = Vec::new();
    let page = file("form.html");
    let place = std::env::temp_dir().join(format!("desk-form-{}", std::process::id()));
    let mut args = vec![format!("--app=file://{}{page}", if page.starts_with('/') { "" } else { "/" }), format!("--user-data-dir={}", place.display())];
    args.extend(["--no-first-run", "--no-default-browser-check", "--window-position=120,90", "--window-size=640,600"].map(String::from));
    if cfg!(target_os = "linux") {
        // The machine lets no program make the browser's walls.
        args.push("--no-sandbox".into());
    }
    let web = ["C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe", "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome", "/usr/bin/google-chrome"];
    if let Some(app) = web.iter().filter(|p| std::path::Path::new(p).exists()).find_map(|p| run(p, &args)) {
        out.push(("Chromium", app));
    }
    out
}

fn others() -> Vec<(&'static str, App)> {
    let args = |all: &[&str]| all.iter().map(|a| a.to_string()).collect::<Vec<_>>();
    if cfg!(windows) {
        run("powershell", &args(&["-NoProfile", "-STA", "-ExecutionPolicy", "Bypass", "-File", &file("form.ps1")])).map(|a| ("WPF", a)).into_iter().collect()
    } else if cfg!(target_os = "linux") {
        run("python3", &args(&[&file("form_qt.py")])).map(|a| ("Qt", a)).into_iter().collect()
    } else {
        Vec::new()
    }
}

fn work(kind: &str, _app: App) -> Vec<Row> {
    let mut s = hands();
    s.ok(json!({"action": "wait", "window": FORM, "seconds": 60}));
    s.ok(json!({"action": "wait", "window": FORM, "text": "Greet", "seconds": 30}));
    let _theirs = app(&["Person", "430", "190"]);
    let theirs = window(s.0.desk(), "Person").id;
    s.0.desk().window(theirs, WindowDo::Focus).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(700));
    let at = s.0.desk().pointer().unwrap();
    let mut rows = Vec::new();
    let mut lost = Vec::new();
    let mut go = |s: &mut Session, what: &'static str, mut input: Value, text: &str| {
        input["window"] = json!(FORM);
        attempt(s, &mut rows, FORM, what, input, text);
        let (now, p) = (s.0.desk().person().unwrap().window, s.0.desk().pointer().unwrap());
        if now != theirs || (p.x, p.y) != (at.x, at.y) {
            lost.push(what);
            let _ = s.0.desk().window(theirs, WindowDo::Focus);
        }
    };
    go(&mut s, "read", json!({"action": "state"}), "Greet");
    go(&mut s, "picture of a covered window", json!({"action": "screenshot"}), "Picture ");
    go(&mut s, "type into a field", json!({"action": "type", "target": "Name", "text": "Ada"}), "Ada");
    go(&mut s, "press a button", json!({"action": "click", "target": "Greet"}), "Hello Ada");
    go(&mut s, "clear and type", json!({"action": "type", "target": "Name", "text": "Bob", "clear": true}), "Bob");
    go(&mut s, "aim at a button", json!({"action": "click", "target": "Greet", "by": "mouse"}), "Hello Bob");
    go(&mut s, "a key combination", json!({"action": "key", "target": "Name", "keys": if cfg!(target_os = "macos") { "cmd+a" } else { "ctrl+a" }}), "Pressed");
    go(&mut s, "write over it", json!({"action": "type", "text": "Eve"}), "\"Eve\"");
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
    println!("\nKIND {kind} on {}", std::env::consts::OS);
    table(&rows);
    println!("KEPT for the person: window in front and pointer{}", if lost.is_empty() { String::new() } else { format!(", but not after: {lost:?}") });
    rows
}

#[test]
fn one_form_in_programs_of_every_kind() {
    if !asked() {
        return;
    }
    let mut failed = Vec::new();
    for all in [kinds, others] {
        for (kind, app) in all() {
            // What a person does most must work everywhere.
            let most = ["read", "type into a field", "press a button", "clear and type", "tick a box"];
            failed.extend(work(kind, app).iter().filter(|r| !r.ok && most.contains(&r.what)).map(|r| format!("{kind}: {}", r.what)));
        }
    }
    assert!(failed.is_empty(), "{failed:?}");
}
