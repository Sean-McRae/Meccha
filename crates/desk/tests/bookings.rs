//! A form of a plain GTK program that takes a value over only as a person
//! gives it one: what an answer says is done must stand in the file the
//! program writes.

mod common;

use common::*;
use serde_json::{json, Value};

const FORM: &str = "Harbour bookings";

#[test]
fn what_is_set_stands_in_the_file() {
    if !asked() || !cfg!(target_os = "linux") {
        return;
    }
    let out = std::env::temp_dir().join(format!("desk-bookings-{}.json", std::process::id()));
    let _ = std::fs::remove_file(&out);
    let _app = run("python3", &[file("bookings.py"), out.to_string_lossy().into_owned()]);
    let saved = || std::fs::read_to_string(&out).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok()).unwrap_or_default();
    let mut s = hands();
    s.ok(json!({"action": "wait", "window": FORM, "seconds": 60}));
    let r = s.ok(json!({"action": "wait", "window": FORM, "text": "Save booking", "seconds": 30}));
    println!("{}", r.text);

    // Every field goes by the words beside it.
    let list = s.ok(json!({"action": "state", "window": FORM})).text;
    for line in ["text box \"Name of the boat\" empty", "text box \"Arrival\" empty", "spinner \"Length in metres\" = \"1.0\" of 1 to 60", "combo box \"Berth\""] {
        assert!(list.contains(line), "{line}: {list}");
    }

    let rows = json!([["Sea Otter", "03.02.2027", 9.5, "Inner basin", true], ["Gull", "04.02.2027", 14.0, "South pier", false], ["Mary Ann", "04.02.2027", 22.5, "North pier", true]]);
    for row in rows.as_array().unwrap() {
        s.ok(json!({"action": "batch", "steps": [
            {"action": "set", "target": "Name of the boat", "value": row[0]},
            {"action": "set", "target": "Arrival", "value": row[1]},
            {"action": "set", "target": "Length in metres", "value": row[2]},
            {"action": "set", "target": "Berth", "value": row[3]},
            {"action": "set", "target": "Shore power", "value": row[4]},
            {"action": "click", "target": "Save booking"},
        ]}));
        s.says(&format!("Saved: {}", row[0].as_str().unwrap()));
    }
    assert_eq!(saved(), rows);

    // More than it takes is not taken, and said to be.
    let r = s.call(json!({"action": "set", "target": "Length in metres", "value": 99}));
    assert!(r.error && r.text.contains("did not take over \"99\"") && r.text.contains("It takes 1 to 60"), "{}", r.text);
    s.ok(json!({"action": "set", "target": "Length in metres", "value": 1}));

    // A place outside a picture of a part is no place, one in it is named.
    let index = |name: &str, list: &str| list.lines().find(|l| l.contains(name)).and_then(|l| l.split('[').nth(1)?.split(']').next()?.parse::<u32>().ok()).unwrap();
    let at = |s: &mut Session, name: &str| s.ok(json!({"action": "hover", "target": index(name, &list), "window": FORM})).shown.pointer.unwrap();
    let r = s.ok(json!({"action": "screenshot", "region": [150, 95, 400, 40]}));
    let h = r.shown.picture.unwrap().h;
    let r = s.call(json!({"action": "click", "x": 100, "y": h + 30}));
    assert!(r.error && r.text.contains("outside the latest picture"), "{}", r.text);
    let place = at(&mut s, "\"Berth\"");
    let r = s.ok(json!({"action": "click", "x": place.0, "y": place.1}));
    assert!(r.text.contains("combo box \"Berth\""), "{}", r.text);
    s.ok(json!({"action": "key", "keys": "esc", "window": FORM}));

    // So many clicks are one step: the arrow at the right end of the number.
    let list = s.ok(json!({"action": "state", "window": FORM})).text;
    assert!(list.contains("spinner \"Length in metres\" = \"1.0\""), "{list}");
    let r = s.ok(json!({"action": "screenshot", "window": FORM}));
    let picture = r.shown.picture.unwrap();
    let place = at(&mut s, "\"Length in metres\"");
    let mut hit = None;
    // Where the arrow is depends on the theme: a click that adds a step.
    for x in (place.0 + 60..picture.w as i32).step_by(12) {
        s.call(json!({"action": "click", "x": x, "y": place.1, "window": FORM}));
        if s.ok(json!({"action": "state", "window": FORM})).text.contains("= \"1.5\"") {
            hit = Some(x);
            break;
        }
    }
    let x = hit.expect("an arrow that adds");
    let r = s.ok(json!({"action": "click", "x": x, "y": place.1, "times": 16}));
    assert!(r.text.contains("Clicked [") && r.text.contains("spinner \"Length in metres\" 16 times") && r.text.contains("= \"9.5\""), "{}", r.text);
    assert_eq!(saved(), rows);

    // What it throws away is known before.
    let known = s.0.presses("t", &json!({"action": "click", "target": index("Delete all", &list)}));
    assert!(matches!(known.as_slice(), [p] if p.names == ["Delete all"] && p.title == FORM), "{known:?}");
    println!("BOOKINGS linux: three of three as they were given, by set alone");
}
