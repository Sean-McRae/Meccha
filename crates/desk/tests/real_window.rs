//! A real window on a real desktop, worked with as a model works with it.
//! It moves the mouse and types, so it runs only where nobody else does:
//! `MECCHA_DESK_TEST=1`, and `MECCHA_DESK_APP` starts the window (on Windows
//! the example `test_window` is found by itself).

mod common;

use common::*;
use meccha_desk::Step;
use serde_json::json;
use std::time::{Duration, Instant};

fn many(ms: &mut [u128]) -> String {
    ms.sort_unstable();
    format!("median {} ms, slowest {} ms", ms[ms.len() / 2], ms[ms.len() - 1])
}

#[test]
fn a_window_is_worked_with_from_start_to_end() {
    if !asked() {
        return;
    }
    let _app = app(&[]);
    let mut s = hands();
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
    if !asked() {
        return;
    }
    let mut s = hands();
    let r = s.ok(json!({"action": "open", "name": "notepad"}));
    assert!(r.text.contains("Opened") && r.text.contains("Notepad"), "{}", r.text);
    let r = s.ok(json!({"action": "type", "text": "Line one\nLine two: äöü 語 😀"}));
    assert!(r.text.contains("Line two: äöü 語 😀"), "{}", r.text);
    let r = s.ok(json!({"action": "window", "do": "close"}));
    assert!(r.text.contains("asking") || r.text.contains("save") || r.text.contains("Save"), "{}", r.text);
    s.ok(json!({"action": "click", "target": "Don't Save"}));
}

/// Two programs press keys: each knows its own from the other's. So the person
/// ends what works with their keyboard by any key.
#[test]
fn a_key_of_the_persons_is_told_from_mecchas() {
    if !asked() {
        return;
    }
    let _app = app(&[]);
    let mut mine = meccha_desk::open(&backend()).unwrap();
    let w = window(mine.as_mut(), "Desk test").id;
    mine.window(w, meccha_desk::WindowDo::Focus).unwrap();
    let mut theirs = meccha_desk::open(&backend()).unwrap();
    let pressed = |d: &mut Box<dyn meccha_desk::Desk>| d.person().unwrap().key.expect("this system tells");
    let rest = || std::thread::sleep(Duration::from_millis(700));
    let (press, letgo) = (|k: &str| [Step::Press { key: k.into() }], |k: &str| [Step::Let { key: k.into() }]);
    rest();
    assert!(!pressed(&mut mine), "nobody holds a key");
    for key in ["shift", "right", "b"] {
        mine.input(&press(key)).unwrap();
        assert!(!pressed(&mut mine), "{key} is Meccha's");
        rest();
        assert!(!pressed(&mut mine), "{key} still is");
        assert!(pressed(&mut theirs), "for another program {key} is not its own");
        theirs.input(&press("down")).unwrap();
        let began = Instant::now();
        while !pressed(&mut mine) {
            assert!(began.elapsed().as_secs() < 2, "a key of somebody else is not noticed beside {key}");
        }
        println!("KEY of the person beside {key}: known after {:.1} ms", began.elapsed().as_secs_f64() * 1e3);
        theirs.input(&letgo("down")).unwrap();
        rest();
        assert!(!pressed(&mut mine));
        // The very key that Meccha holds.
        theirs.input(&press(key)).unwrap();
        theirs.input(&letgo(key)).unwrap();
        rest();
        println!("KEY of the person, the same as Meccha's ({key}): {}", if pressed(&mut mine) { "known" } else { "not known" });
        assert!(pressed(&mut mine) || cfg!(target_os = "linux") || cfg!(target_os = "macos") && key == "shift", "they pressed the {key} that Meccha holds");
        mine.input(&letgo(key)).unwrap();
        for _ in 0..20 {
            assert!(!pressed(&mut mine), "{key} was Meccha's a moment ago");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

/// With one keyboard for both, the key that the person holds as well stays
/// down when Meccha has done with it.
#[cfg(any(windows, target_os = "linux"))]
#[test]
fn meccha_does_not_let_go_of_the_persons_key() {
    if !asked() || std::env::var_os("MECCHA_DESK_HELPER").is_some() {
        return;
    }
    let _app = app(&[]);
    let mut d = meccha_desk::open(&backend()).unwrap();
    let w = window(d.as_mut(), "Desk test");
    d.window(w.id, meccha_desk::WindowDo::Focus).unwrap();
    let person = |how: &str| {
        let done = std::process::Command::new(if cfg!(windows) { "python" } else { "python3" }).args([file("person.py").as_str(), "b", how]).status().unwrap();
        assert!(done.success());
        std::thread::sleep(Duration::from_millis(300));
    };
    // It listens from the first question on.
    d.person().unwrap();
    std::thread::sleep(Duration::from_millis(500));
    for round in 0..3 {
        assert_eq!(d.person().unwrap().key, Some(false), "nobody holds a key");
        d.input(&[Step::Press { key: "b".into() }]).unwrap();
        person("down");
        d.input(&[Step::Let { key: "b".into() }]).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(d.person().unwrap().key, Some(true), "round {round}: the person still holds it");
        person("up");
        assert_eq!(d.person().unwrap().key, Some(false), "round {round}: now they let go");
        // And Meccha can press it again.
        d.input(&[Step::Press { key: "b".into() }]).unwrap();
        assert_eq!(d.person().unwrap().key, Some(false), "it is Meccha's own");
        let mut other = meccha_desk::open(&backend()).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(other.person().unwrap().key, Some(true), "round {round}: it is down");
        d.input(&[Step::Let { key: "b".into() }]).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(other.person().unwrap().key, Some(false), "round {round}: and up again");
    }
    println!("BOTH hold one key, {}: it stays with the person", std::env::consts::OS);
}

/// What the person does is known by where it comes from: also the very key
/// that Meccha holds, and while it moves the mouse. What Meccha does is not
/// taken for theirs.
#[cfg(any(windows, target_os = "linux"))]
#[test]
fn what_the_person_does_is_known_by_where_it_comes_from() {
    if !asked() || std::env::var_os("MECCHA_DESK_HELPER").is_some() {
        return;
    }
    let _app = app(&[]);
    let mut d = meccha_desk::open(&backend()).unwrap();
    let w = window(d.as_mut(), "Desk test");
    d.window(w.id, meccha_desk::WindowDo::Focus).unwrap();
    d.person().unwrap();
    std::thread::sleep(Duration::from_millis(1_000));
    let ours = Instant::now();
    d.input(&[Step::Press { key: "b".into() }]).unwrap();
    for i in 0..100 {
        d.input(&[Step::Move { x: w.rect.x + 40 + i, y: w.rect.y + 60 }]).unwrap();
        std::thread::sleep(Duration::from_millis(16));
        let theirs = d.person().unwrap().theirs;
        assert!(theirs.is_none_or(|ms| ms as u128 > ours.elapsed().as_millis()), "Meccha's own is taken for the person's: {theirs:?}");
    }
    let began = Instant::now();
    let mut person = std::process::Command::new(if cfg!(windows) { "python" } else { "python3" }).args([file("person.py"), "b".to_string()]).spawn().unwrap();
    let mut done = None;
    // Meccha goes on all the while.
    let known = loop {
        d.input(&[Step::Move { x: w.rect.x + 50, y: w.rect.y + 60 }]).unwrap();
        if d.person().unwrap().theirs.is_some_and(|ms| (ms as u128) < began.elapsed().as_millis()) {
            break Instant::now();
        }
        if done.is_none() && person.try_wait().unwrap().is_some() {
            done = Some(Instant::now());
        }
        assert!(done.is_none_or(|t: Instant| t.elapsed().as_secs() < 2), "the person pressed the key that Meccha holds, and nobody knew");
        std::thread::sleep(Duration::from_millis(1));
    };
    println!("SOURCE, {}: a key of the person, the same that Meccha holds, is known {}", std::env::consts::OS, done.map_or("before their program has ended".to_string(), |t| format!("{} ms after their program ended", (known - t).as_millis())));
    let _ = person.wait();
    d.input(&[Step::Let { key: "b".into() }]).unwrap();
}
