//! The person writes while the hands are at work: how long after it something
//! is still done to a program, and whether the answer says rightly how far it
//! came.

mod common;

use common::*;
use serde_json::{json, Value};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

/// The call, the hands held after `ms`: the answer, how long after that the
/// last thing was done, and how long until the answer.
fn held(s: &mut Session, input: Value, ms: u64) -> (String, bool, f64, f64) {
    let ask = ask(input);
    let hold = ask.hold.clone();
    let writes = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(ms));
        hold.store(true, Ordering::Relaxed);
        Instant::now()
    });
    let r = s.0.run(&ask, &mut All);
    let (over, last) = (Instant::now(), *HANDED.lock().unwrap());
    let at = writes.join().unwrap();
    let since = |t: Instant| t.saturating_duration_since(at).as_secs_f64() * 1e3;
    (r.text, r.error, last.map_or(0.0, since), since(over))
}

fn told(what: &str, all: &mut [(f64, f64)]) {
    let mid = |v: &mut Vec<f64>| {
        v.sort_by(f64::total_cmp);
        (v[v.len() / 2], v[v.len() - 1])
    };
    let (mut acts, mut answers): (Vec<f64>, Vec<f64>) = all.iter().copied().unzip();
    let (a, b) = (mid(&mut acts), mid(&mut answers));
    println!("HELD {}, {what}: the last thing done {:.0} ms after it, at worst {:.0}; the answer {:.0} ms, at worst {:.0} ({} times)", std::env::consts::OS, a.0, a.1, b.0, b.1, all.len());
}

#[test]
fn the_hands_stop_when_the_person_writes() {
    if !asked() {
        return;
    }
    let _app = app(&[]);
    let mut s = hands();
    s.ok(json!({"action": "wait", "window": "Desk test", "text": "Greet", "seconds": 60}));
    let notes = |s: &mut Session| {
        let w = window(s.0.desk(), "Desk test");
        let node = s.0.desk().tree(w.id, 4_000).unwrap().nodes.into_iter().find(|n| n.name.contains("Notes") && n.role != "text" && !n.rect.empty()).expect("a place for notes");
        (w, node)
    };

    let text = "abcdefghij ".repeat(400);
    let mut all = Vec::new();
    for i in 0..8 {
        s.ok(json!({"action": "set", "window": "Desk test", "target": "Notes", "value": ""}));
        let (said, error, last, answer) = held(&mut s, json!({"action": "type", "window": "Desk test", "target": "Notes", "text": text}), 400 + i * 53);
        println!("{}", said.lines().next().unwrap_or(""));
        assert!(!error, "{said}");
        // "Typed 48 of 4400 characters"; without a number it was all of it.
        let typed = said.split_once("Typed ").and_then(|(_, r)| r.split_once(" of ")?.0.parse::<usize>().ok());
        std::thread::sleep(Duration::from_millis(400));
        let has = notes(&mut s).1.value.unwrap_or_default().trim_end_matches('\n').chars().count();
        let Some(typed) = typed else {
            assert!(said.contains("Typed \"") && has.abs_diff(text.len()) <= 1, "it says all was typed, and {has} are there: {said}");
            assert!(last < 100.0, "it went on for {last:.0} ms after the person wrote");
            continue;
        };
        assert!(has.abs_diff(typed) <= 1, "it says {typed}, and {has} are there");
        all.push((last, answer));
    }
    if all.is_empty() {
        println!("HELD {}, typing: the field took all of it at once each time", std::env::consts::OS);
    } else {
        told("typing", &mut all);
    }

    let mut all = Vec::new();
    for i in 0..8 {
        let steps = vec![json!({"action": "click", "target": "Greet"}); 40];
        let (said, error, last, answer) = held(&mut s, json!({"action": "batch", "window": "Desk test", "steps": steps}), 300 + i * 61);
        println!("{}", said.lines().next().unwrap_or(""));
        assert!(!error && said.starts_with("Held:") && said.contains("not begun"), "{said}");
        all.push((last, answer));
    }
    told("a list", &mut all);

    let shot = s.ok(json!({"action": "screenshot", "window": "Desk test"})).shown.picture.unwrap();
    let w = notes(&mut s).0;
    let k = shot.w as f64 / w.rect.w as f64;
    // The surface to draw on, as in the test of the work beside the person.
    let (x, y) = if cfg!(windows) { (300, 470) } else if cfg!(target_os = "macos") { (300, 485) } else { (300, w.rect.h - 60) };
    let ((x1, y1), (x2, y2)) = ((x as f64 * k, y as f64 * k), ((x + 100) as f64 * k, (y + 20) as f64 * k));
    let mut all = Vec::new();
    for (i, what) in ["go on", "put back", "drop", "put back", "put back", "go on"].into_iter().enumerate() {
        s.ok(json!({"action": "screenshot", "window": "Desk test"}));
        let (said, error, last, answer) = held(&mut s, json!({"action": "drag", "window": "Desk test", "x": x1, "y": y1, "to_x": x2, "to_y": y2, "seconds": 2}), 900 + i as u64 * 97);
        println!("{}", said.lines().next().unwrap_or(""));
        assert!(!error && said.starts_with("Held:"), "{said}");
        all.push((last, answer));
        if said.contains("still down") {
            let r = s.call(json!({"action": "drag", "do": what}));
            assert!(!r.error, "{}", r.text);
        }
    }
    told("a drag", &mut all);

    let mut all = Vec::new();
    for i in 0..5 {
        let (said, error, _, answer) = held(&mut s, json!({"action": "state", "window": "Desk test"}), i);
        assert!(!error && !said.contains("Held:"), "{said}");
        all.push((0.0, answer));
    }
    told("a read, which is finished", &mut all);
    s.ok(json!({"action": "click", "window": "Desk test", "target": "Greet"}));
}
