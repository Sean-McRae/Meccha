//! Two at one desk: a person types a long text and moves the pointer without
//! a pause in a window of their own, while Meccha fills in a form, scrolls,
//! picks from a menu, drags and draws in another one that lies under it.
//! Every letter must arrive, their pointer must be where they left it and
//! their window must keep the keyboard.

mod common;

use common::*;
use meccha_desk::{Act, Desk, Step, WindowDo};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const WORDS: &str = "the quick brown fox jumps over the lazy dog while nobody takes its keys ";

/// What went wrong for the person.
#[derive(Debug, Default)]
struct Told {
    typed: String,
    read: String,
    /// The pointer was not where they had left it.
    pushed: Vec<(i32, i32, i32, i32)>,
    /// Another window had their keyboard.
    lost: usize,
    /// Which windows had it, and after how many letters first.
    who: std::collections::BTreeMap<u64, (usize, String)>,
    looked: usize,
}

/// The person at their keyboard. They stop when the test ends, however it
/// ends: a key of theirs that stays down would be taken for one held on
/// purpose by every test after this.
struct Typing {
    stop: Arc<AtomicBool>,
    hand: Option<std::thread::JoinHandle<Told>>,
}

impl Typing {
    fn ends(&mut self) -> Option<std::thread::Result<Told>> {
        self.stop.store(true, Ordering::Relaxed);
        self.hand.take().map(|h| h.join())
    }
}

impl Drop for Typing {
    fn drop(&mut self) {
        if let Some(Ok(told)) = self.ends() {
            println!("PERSON until then: {told:?}");
        }
    }
}

/// The person, until they are told to stop.
fn person(ready: Arc<AtomicBool>, stop: Arc<AtomicBool>) -> Told {
    let mut desk = meccha_desk::open(&backend()).unwrap();
    let mut told = Told::default();
    let w = window(desk.as_mut(), "Person");
    desk.window(w.id, WindowDo::Focus).unwrap();
    std::thread::sleep(Duration::from_millis(600));
    let notes = |desk: &mut dyn Desk| desk.tree(w.id, 4_000).unwrap().nodes.into_iter().find(|n| n.name.contains("Notes") && n.role != "text" && !n.rect.empty()).expect("a place for notes");
    let n = notes(desk.as_mut());
    let (x, y) = n.rect.center();
    desk.input(&[Step::Move { x, y }, Step::Down { button: meccha_desk::Button::Left, count: 1 }, Step::Up { button: meccha_desk::Button::Left, count: 1 }]).unwrap();
    let _ = desk.act(&n.id, &Act::Focus);
    std::thread::sleep(Duration::from_millis(400));
    // A slow system brings their window to the front late: until then what
    // they type is nobody's fault.
    let end = Instant::now() + Duration::from_secs(20);
    while desk.person().unwrap().window != w.id {
        assert!(Instant::now() < end, "their window does not come to the front");
        desk.window(w.id, WindowDo::Focus).unwrap();
        std::thread::sleep(Duration::from_millis(500));
    }
    let mut left = (x, y);
    ready.store(true, Ordering::Relaxed);
    for (i, c) in WORDS.chars().cycle().enumerate() {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let p = desk.pointer().unwrap();
        if (p.x - left.0).abs().max((p.y - left.1).abs()) > 1 {
            told.pushed.push((left.0, left.1, p.x, p.y));
        }
        let now = desk.person().unwrap().window;
        if now != w.id {
            told.lost += 1;
            if !told.who.contains_key(&now) {
                let name = desk.windows().unwrap().iter().find(|w| w.id == now).map_or("no window".into(), |w| format!("{} {:?}", w.program, w.title));
                #[cfg(windows)]
                let name = format!("{name}: {}; theirs is {}: {}", meccha_desk::win::describe(now), w.id, meccha_desk::win::describe(w.id));
                told.who.insert(now, (i, name));
            }
        }
        told.looked += 1;
        desk.input(&[Step::Text { text: c.to_string() }]).unwrap();
        told.typed.push(c);
        left = (x + (i as i32 % 40) - 20, y + (i as i32 % 14) - 7);
        desk.input(&[Step::Move { x: left.0, y: left.1 }]).unwrap();
        std::thread::sleep(Duration::from_millis(18));
        // Where it came to rest: the system may round, and a busy one moves
        // it late. What is elsewhere after that was pushed.
        let late = Instant::now() + Duration::from_millis(500);
        let mut p = desk.pointer().unwrap();
        while (p.x - left.0).abs().max((p.y - left.1).abs()) > 1 && Instant::now() < late {
            std::thread::sleep(Duration::from_millis(5));
            p = desk.pointer().unwrap();
        }
        if (p.x - left.0).abs().max((p.y - left.1).abs()) <= 1 {
            left = (p.x, p.y);
        }
    }
    std::thread::sleep(Duration::from_millis(800));
    told.read = notes(desk.as_mut()).value.unwrap_or_default();
    desk.release();
    told
}

#[test]
fn two_work_at_one_desk() {
    if !asked() {
        return;
    }
    let _mine = app(&[]);
    let mut s = hands();
    s.ok(json!({"action": "wait", "window": "Desk test", "seconds": 60}));
    s.ok(json!({"action": "wait", "text": "Greet", "seconds": 20}));
    let _theirs = app(&["Person", "330", "250"]);
    let (ready, stop) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
    let (r, t) = (ready.clone(), stop.clone());
    let mut typing = Typing { stop, hand: Some(std::thread::spawn(move || person(r, t))) };
    let end = Instant::now() + Duration::from_secs(60);
    while !ready.load(Ordering::Relaxed) && Instant::now() < end && typing.hand.as_ref().is_some_and(|h| !h.is_finished()) {
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(300));

    let mut rows = Vec::new();
    let on = |mut v: Value| {
        v["window"] = json!("Desk test");
        v
    };
    attempt(&mut s, &mut rows, "Desk test", "read", on(json!({"action": "state"})), "Nothing yet");
    attempt(&mut s, &mut rows, "Desk test", "picture of a covered window", on(json!({"action": "screenshot"})), "Picture ");
    attempt(&mut s, &mut rows, "Desk test", "type into a field", on(json!({"action": "type", "target": "Name", "text": "Ada Ünal 語"})), "Ada Ünal 語");
    attempt(&mut s, &mut rows, "Desk test", "press a button", on(json!({"action": "click", "target": "Greet"})), "Hello Ada Ünal 語");
    attempt(&mut s, &mut rows, "Desk test", "clear and type", on(json!({"action": "type", "target": "Name", "text": "Bob", "clear": true})), "Bob");
    attempt(&mut s, &mut rows, "Desk test", "aim at a button", on(json!({"action": "click", "target": "Greet", "by": "mouse"})), "Hello Bob");
    #[cfg(target_os = "macos")]
    println!("OWN CURSOR is drawn at {:?}", meccha_desk::mac::cursor::seen());
    attempt(&mut s, &mut rows, "Desk test", "tick a box", on(json!({"action": "set", "target": "Loud", "value": true})), "Loud on");
    let choose = on(json!({"action": "set", "target": "Color", "value": "Blue"}));
    // An open list takes everybody's keys on macOS: this person goes on typing
    // all the while, and every letter has to arrive.
    attempt(&mut s, &mut rows, "Desk test", "choose from a list", choose.clone(), "Color Blue");
    if cfg!(target_os = "macos") {
        for value in ["Green", "Red", "Nothing"] {
            let r = s.call(on(json!({"action": "set", "target": "Color", "value": value})));
            println!("CHOSE {value}: {}", r.text.lines().next().unwrap_or(""));
            assert_eq!(r.error, value == "Nothing", "{}", r.text);
        }
    }
    attempt(&mut s, &mut rows, "Desk test", "take a row", on(json!({"action": "click", "target": "Banana"})), "Took Banana");
    attempt(&mut s, &mut rows, "Desk test", "scroll", on(json!({"action": "scroll", "target": "Cherry", "amount": 5})), "Scrolled");
    attempt(&mut s, &mut rows, "Desk test", "a row out of view", on(json!({"action": "click", "target": "Fruit 33"})), "Took Fruit 33");
    attempt(&mut s, &mut rows, "Desk test", "several lines", on(json!({"action": "type", "target": "Notes", "text": "one\ntwo"})), "two");
    attempt(&mut s, &mut rows, "Desk test", "a key combination", on(json!({"action": "batch", "steps": [{"action": "key", "window": "Desk test", "target": "Name", "keys": if cfg!(target_os = "macos") { "cmd+a" } else { "ctrl+a" }}, {"action": "key", "window": "Desk test", "target": "Name", "keys": "delete"}, {"action": "type", "window": "Desk test", "target": "Name", "text": "Eve"}, {"action": "click", "window": "Desk test", "target": "Greet"}]})), "Hello Eve");
    #[cfg(windows)]
    attempt(&mut s, &mut rows, "Desk test", "a shortcut", on(json!({"action": "batch", "steps": [{"action": "type", "window": "Desk test", "target": "Name", "text": "Mia", "clear": true}, {"action": "key", "window": "Desk test", "keys": "ctrl+g"}]})), "Hello Mia");
    attempt(&mut s, &mut rows, "Desk test", "an entry of a menu", on(json!({"action": "batch", "steps": [{"action": "click", "window": "Desk test", "target": "Tools"}, {"action": "click", "target": "Wipe board"}]})), "Wiped");
    attempt(&mut s, &mut rows, "Desk test", "a dialog", on(json!({"action": "click", "target": "Ask me"})), "Go on with it?");
    attempt(&mut s, &mut rows, "Desk test", "its answer", json!({"action": "click", "target": "Yes"}), "Said yes");
    // On a surface without controls, partly under the person's window.
    let shot = s.ok(on(json!({"action": "screenshot"}))).shown.picture.unwrap();
    let w = window(s.0.desk(), "Desk test");
    let k = shot.w as f64 / w.rect.w as f64;
    let (x, y) = if cfg!(windows) { (300, 470) } else if cfg!(target_os = "macos") { (300, 485) } else { (300, w.rect.h - 60) };
    attempt(&mut s, &mut rows, "Desk test", "draw by dragging", json!({"action": "drag", "x": x as f64 * k, "y": y as f64 * k, "to_x": (x + 100) as f64 * k, "to_y": (y + 20) as f64 * k}), "Drew ");

    let told = typing.ends().unwrap().unwrap();
    if cfg!(target_os = "macos") {
        attempt(&mut s, &mut rows, "Desk test", "choose, once they pause", choose, "Color Blue");
        let theirs = window(s.0.desk(), "Person").id;
        assert_eq!(s.0.desk().person().unwrap().window, theirs, "their window has the keyboard again");
    }
    // What an open menu adds to each picture of its window, when one is watched
    // or recorded: only told.
    s.call(on(json!({"action": "click", "target": "Tools"})));
    let w = window(s.0.desk(), "Desk test");
    let menu = s.0.desk().windows().unwrap().into_iter().find(|m| m.popup && m.pid == w.pid);
    for (what, id) in [("window", Some(w.id)), ("open menu", menu.map(|m| m.id))] {
        let mut took = Vec::new();
        let mut size = None;
        for _ in 0..if id.is_some() { 10 } else { 0 } {
            let t = Instant::now();
            size = s.0.desk().portrait(id.unwrap()).ok().flatten().map(|p| (p.w, p.h));
            took.push(t.elapsed().as_millis());
        }
        println!("PORTRAIT of the {what}: {size:?}, ms {took:?}");
    }
    s.call(on(json!({"action": "key", "keys": "escape"})));
    println!("\nBESIDE {} ({})", std::env::consts::OS, s.0.desk().kind());
    table(&rows);
    println!("PERSON typed {} letters, {} arrived in order; pointer pushed {} times; keyboard lost {} of {} times", told.typed.len(), told.read.len(), told.pushed.len(), told.lost, told.looked);
    if told.lost > 0 {
        println!("KEYBOARD their window; who had it, from which letter on: {:?}", told.who);
    }
    assert!(told.typed.len() > 100, "the person had time to type");
    let squeeze = |t: &str| t.split_whitespace().collect::<Vec<_>>().join(" ");
    assert_eq!(squeeze(&told.read), squeeze(&told.typed), "every letter arrives, in order");
    assert!(told.pushed.is_empty(), "their pointer stays where they put it: {:?}", told.pushed);
    // macOS names the program of an open list as the one that has the keyboard,
    // though the keys go elsewhere: that the letters arrived says it there.
    if !cfg!(target_os = "macos") {
        assert_eq!(told.lost, 0, "their window keeps the keyboard");
    }
    let failed: Vec<&str> = rows.iter().filter(|r| !r.ok).map(|r| r.what).collect();
    if s.0.desk().beside() {
        assert!(failed.is_empty(), "not done beside the person: {failed:?}");
    } else {
        // Without a keyboard of its own: what is not done is told, with the
        // reason, and never half done.
        println!("NOT BESIDE THEM HERE: {failed:?}");
        let mute: Vec<&str> = rows.iter().filter(|r| !r.ok && r.way != "none").map(|r| r.what).collect();
        assert!(mute.is_empty(), "nothing says why: {mute:?}");
    }
}
