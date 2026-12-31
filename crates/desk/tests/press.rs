//! What a press does is told from the control, on real windows: known before
//! it is done, by whichever way the call points at it, and looked at again
//! right before it happens.

mod common;

use common::*;
use meccha_desk::hands::{Ask, Press, Reply, Shared, Shown, Watch};
use serde_json::{json, Value};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

const LETTER: &str = "Desk letter";

/// Stands in for the person who was asked about `yes`: what counts and is not
/// among it, or has become another, is not pressed.
struct Person {
    yes: Vec<Press>,
    seen: Vec<Press>,
}

fn name(p: &Press) -> &str {
    p.names.first().map_or("", String::as_str)
}

/// What would be asked about, by its name.
fn counts(p: &Press) -> Option<String> {
    let counts = |n: &str| n == "Send" || n.starts_with("Delete");
    p.names.iter().chain(p.after.iter().map(|a| &a.1)).find(|n| counts(n)).cloned()
}

impl Watch for Person {
    fn may(&mut self, _: &str, _: &Value) -> Result<(), String> {
        Ok(())
    }
    fn press(&mut self, press: &Press) -> Result<(), String> {
        self.seen.push(press.clone());
        if let Some(was) = self.yes.iter().find(|p| p.first && press.first && name(p) != name(press)) {
            return Err(format!("it is {:?} now, not {:?}", name(press), name(was)));
        }
        match counts(press) {
            Some(n) if !self.yes.iter().any(|p| counts(p).as_ref() == Some(&n)) => Err(format!("nobody was asked about {n:?}")),
            _ => Ok(()),
        }
    }
    fn shown(&mut self, _: &Shown) {}
}

/// The call as it is made after a yes to `yes`.
fn go(s: &mut Session, input: &Value, yes: Vec<Press>) -> (Reply, Vec<Press>) {
    let mut person = Person { yes, seen: Vec::new() };
    let ask = Ask { session: "t".into(), input: input.clone(), sees: true, pointer: false, shared: Shared::Idle, stop: Arc::new(AtomicBool::new(false)), hold: Arc::default(), more: None };
    let r = s.0.run(&ask, &mut person);
    println!("\n>>> {input}{}\n{}", if r.error { " (an error)" } else { "" }, r.text);
    (r, person.seen)
}

#[test]
fn what_a_press_does_is_known_before_and_right_before() {
    if !asked() || cfg!(target_os = "macos") {
        return;
    }
    let _app = if cfg!(windows) {
        run("powershell", &["-NoProfile", "-STA", "-ExecutionPolicy", "Bypass", "-File", &file("letter.ps1")].map(String::from))
    } else {
        run("python3", &[file("letter.py")])
    };
    let mut s = hands();
    s.ok(json!({"action": "wait", "window": LETTER, "seconds": 60}));
    s.ok(json!({"action": "wait", "window": LETTER, "text": "Nothing yet", "seconds": 30}));
    // Where it is in a picture like those that acts give: every one of them
    // is of the same size, so that a place holds from one to the next.
    let place = |s: &mut Session, what: &str| {
        let shot = s.ok(json!({"action": "wait", "window": LETTER, "text": what, "seconds": 5})).shown.picture.unwrap();
        let w = window(s.0.desk(), LETTER);
        let r = s.0.desk().tree(w.id, 4_000).unwrap().nodes.into_iter().find(|n| n.name == what && n.role.contains("button")).unwrap().rect;
        let k = shot.w as f64 / w.rect.w as f64;
        ((r.center().0 - w.rect.x) as f64 * k, (r.center().1 - w.rect.y) as f64 * k)
    };

    // By its words, its index, its place: known, refused, and done after a yes.
    let list = s.ok(json!({"action": "state", "window": LETTER})).text;
    let index = |what: &str| list.lines().find(|l| l.contains(&format!("button \"{what}\""))).and_then(|l| l.split('[').nth(1)?.split(']').next()?.parse::<u32>().ok()).unwrap_or_else(|| panic!("{what}: {list}"));
    for (call, what, then) in [
        (json!({"action": "click", "target": "Send", "window": LETTER}), "Send", "Sent"),
        (json!({"action": "click", "target": index("Delete all")}), "Delete all", "Deleted all"),
        (json!({"action": "click", "target": index("Send"), "by": "mouse"}), "Send", "Sent"),
        (Value::Null, "Delete all", "Deleted all"),
    ] {
        // By its place: where it is by now.
        let call = if call.is_null() {
            let at = place(&mut s, what);
            json!({"action": "click", "x": at.0, "y": at.1})
        } else {
            call
        };
        let known = s.0.presses("t", &call);
        assert!(matches!(known.as_slice(), [p] if name(p) == what && !p.guess && !p.unnamed && p.first && p.title.starts_with(LETTER)), "{call}: {known:?}");
        let (r, seen) = go(&mut s, &call, Vec::new());
        assert!(r.error && r.text.contains("obody was asked") && name(&seen[0]) == what, "{}", r.text);
        assert!(!s.ok(json!({"action": "state", "window": LETTER})).text.contains(then), "it was pressed");
        let (r, _) = go(&mut s, &call, known);
        assert!(!r.error, "{}", r.text);
        s.says(then);
        // The last thing said must not stand for the next.
        s.ok(json!({"action": "click", "target": "Next", "window": LETTER}));
        s.says("Went Next");
    }

    // Enter in a field presses what follows it.
    let call = json!({"action": "type", "target": "Message", "window": LETTER, "text": "hello", "enter": true});
    let known = s.0.presses("t", &call);
    assert!(matches!(known.as_slice(), [p] if p.field.as_deref() == Some("Message") && p.after.iter().any(|a| a.1 == "Send") && p.alone), "{known:?}");
    // With what goes out, as it will be then.
    assert!(known[0].fields.iter().any(|(name, value)| name == "Message" && value == "hello"), "{known:?}");
    let (r, _) = go(&mut s, &call, Vec::new());
    assert!(r.error && r.text.contains("obody was asked"), "{}", r.text);
    assert!(!s.ok(json!({"action": "state", "window": LETTER})).text.contains("Sent hello"));
    let (r, _) = go(&mut s, &json!({"action": "type", "target": "Message", "window": LETTER, "text": "hello", "clear": true, "enter": true}), known);
    assert!(!r.error, "{}", r.text);
    s.says("Sent hello");

    // Every step of a list, and only up to the one nobody was asked about.
    let call = json!({"action": "batch", "steps": [{"action": "click", "target": "Next", "window": LETTER}, "click \"Delete all\"", "click \"Send\""]});
    let known = s.0.presses("t", &call);
    assert_eq!(known.iter().map(name).collect::<Vec<_>>(), ["Next", "Delete all", "Send"]);
    let (r, seen) = go(&mut s, &call, known[..2].to_vec());
    assert!(r.error && seen.len() == 3 && r.text.contains("obody was asked about \"Send\""), "{}", r.text);
    s.says("Deleted all");

    // Between the question and the act the button became another.
    let at = place(&mut s, "Next");
    for call in [json!({"action": "click", "x": at.0, "y": at.1}), json!({"action": "click", "target": index("Next")})] {
        let known = s.0.presses("t", &call);
        assert_eq!(known.iter().map(name).collect::<Vec<_>>(), ["Next"], "{call}");
        s.ok(json!({"action": "click", "target": "Other", "window": LETTER}));
        let (r, seen) = go(&mut s, &call, known);
        assert!(r.error && r.text.contains("\"Delete this\" now, not \"Next\"") && name(&seen[0]) == "Delete this", "{}", r.text);
        assert!(!s.ok(json!({"action": "state", "window": LETTER})).text.contains("Went Delete"), "it was pressed");
        s.ok(json!({"action": "click", "target": "Other", "window": LETTER}));
        place(&mut s, "Next");
    }
    println!("PRESS {}: by words, index, mouse, place, Enter, in a list, and changed in between: known and held each time", std::env::consts::OS);
}
