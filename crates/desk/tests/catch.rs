//! A game that does not wait, played by a stand-in for a model that thinks
//! five seconds before every turn. It knows what the task says (orange fish,
//! grey stones, arrow keys) and what the answers tell it, nothing else: it
//! never looks into a picture and never into the game.

mod common;

use common::*;
use meccha_desk::hands::{Ask, Reply, Shared};
use meccha_desk::worker;
use serde_json::{json, Value};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, Instant};

const THINKS: Duration = Duration::from_secs(5);

fn call(session: &str, input: Value) -> Reply {
    let ask = Ask { session: session.into(), input: input.clone(), sees: true, pointer: false, shared: Shared::Idle, stop: Arc::new(AtomicBool::new(false)), more: None };
    let began = Instant::now();
    let r = worker::run(&backend(), ask, Box::new(All)).unwrap();
    if session == "model" {
        println!("\n>>> {input}\n    {} ms{}\n{}", began.elapsed().as_millis(), if r.error { ", an error" } else { "" }, r.text);
    }
    r
}

fn rgb(hex: &str) -> Option<[i32; 3]> {
    let part = |from: usize| i32::from_str_radix(hex.get(from..from + 2)?, 16).ok();
    Some([part(1)?, part(3)?, part(5)?])
}

/// The first color in an answer that people would call so.
fn told(text: &str, is: fn([i32; 3]) -> bool) -> Option<String> {
    text.match_indices('#').filter_map(|(at, _)| text.get(at..at + 7)).find(|c| rgb(c).is_some_and(is)).map(String::from)
}

const ORANGE: fn([i32; 3]) -> bool = |[r, g, b]| r > 200 && (90..190).contains(&g) && b < 100;
const TEAL: fn([i32; 3]) -> bool = |[r, g, b]| r < 90 && g > 150 && b > 130;
const GREY: fn([i32; 3]) -> bool = |[r, g, b]| r.max(g).max(b) - r.min(g).min(b) < 36 && (80..200).contains(&g);

/// What was told so far, and the words of the task for the rest.
#[derive(Default)]
struct Mind {
    fish: Option<String>,
    stone: Option<String>,
    basket: Option<String>,
}

impl Mind {
    fn reads(&mut self, text: &str) {
        // What stands still is neither.
        let falls = text.split("Still so far").next().unwrap_or(text);
        self.fish = self.fish.take().or_else(|| told(falls, ORANGE));
        self.stone = self.stone.take().or_else(|| told(falls, GREY));
        self.basket = self.basket.take().or_else(|| told(text, TEAL));
    }

    fn order(&self, title: &str) -> Value {
        let or = |c: &Option<String>, word: &str| c.clone().unwrap_or(word.into());
        json!({"action": "play", "order": "catch the fish, let the stones fall", "window": title, "keys": "left right",
            "see": {"basket": or(&self.basket, "teal"), "fish*": or(&self.fish, "orange"), "stone*": or(&self.stone, "grey")},
            "code": "gather(basket, fish, stone, 'left', 'right')"})
    }
}

/// Look every turn, and give the order again when it has ended.
fn follow(mind: &mut Mind, title: &str, over: &dyn Fn() -> Option<[f64; 3]>) -> [f64; 3] {
    let end = Instant::now() + Duration::from_secs(120);
    loop {
        std::thread::sleep(THINKS);
        if let Some(r) = over() {
            call("model", json!({"action": "play"}));
            return r;
        }
        assert!(Instant::now() < end, "the game does not end");
        let r = call("model", json!({"action": "play"}));
        mind.reads(&r.text);
        if r.error || r.text.contains(" ended after ") {
            std::thread::sleep(THINKS);
            call("model", mind.order(title));
        }
    }
}

fn judge(kind: &str, [caught, missed, stones]: [f64; 3]) {
    println!("\nCATCH {kind}, {}, {} s of thought a turn: {caught} caught, {missed} missed, {stones} stones", std::env::consts::OS, THINKS.as_secs());
    assert!(caught * 30.0 > (caught + missed) * 25.0 && stones <= 1.0, "more than 25 of 30, and at most one stone");
}

/// The order stands before the game begins, and begins it. What it names is
/// not to be seen yet; a better order follows while it runs.
#[cfg(target_os = "linux")]
#[test]
fn a_game_in_a_window() {
    if !asked() {
        return;
    }
    let out = std::env::temp_dir().join(format!("desk-fish-{}.json", std::process::id()));
    let _ = std::fs::remove_file(&out);
    let title = "Catch the fish";
    let _app = run("python3", &[file("fish.py"), out.to_string_lossy().into_owned(), "7".into()]).unwrap();
    assert!(!call("model", json!({"action": "wait", "window": title, "seconds": 40})).error);
    std::thread::sleep(Duration::from_millis(500));
    let over = || {
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&out).ok()?).ok()?;
        (v["over"] == true).then(|| ["caught", "missed", "stones"].map(|k| v[k].as_f64().unwrap()))
    };
    let mut mind = Mind::default();
    // As a real model did it: a picture of the whole desktop.
    call("model", json!({"action": "screenshot"}));
    std::thread::sleep(THINKS);
    let mut first = mind.order(title);
    first["start"] = json!("space");
    let r = call("model", first);
    assert!(!r.error, "{}", r.text);
    mind.reads(&r.text);
    std::thread::sleep(THINKS);
    let r = call("model", json!({"action": "play"}));
    mind.reads(&r.text);
    std::thread::sleep(THINKS);
    let r = call("model", mind.order(title));
    assert!(!r.error && r.text.contains("It took over from") && r.text.contains(" ms in between."), "{}", r.text);
    let r = follow(&mut mind, title, &over);
    judge("in a window", r);
}

/// The game begins first, with a press of its button. The answer to that says
/// what moves, and the order is written from it.
#[test]
fn a_game_in_a_browser() {
    let Some((program, args)) = browser("catch.html").filter(|_| asked() && !cfg!(target_os = "macos")) else { return };
    let title = "Desk catch";
    let _app = if cfg!(target_os = "linux") {
        // There it names its controls only when Meccha opens it.
        call("model", json!({"action": "open", "name": program, "args": args}));
        None
    } else {
        run(&program, &args)
    };
    assert!(!call("model", json!({"action": "wait", "window": title, "text": "Start", "seconds": 60})).error);
    let over = || {
        let text = call("judge", json!({"action": "state", "window": title})).text;
        let rest = text.split("Desk catch over ").nth(1)?;
        let all: Vec<f64> = rest.split(|c: char| !c.is_ascii_digit()).filter(|n| !n.is_empty()).take(3).filter_map(|n| n.parse().ok()).collect();
        <[f64; 3]>::try_from(all).ok()
    };
    let mut mind = Mind::default();
    let r = call("model", json!({"action": "click", "target": "Start", "window": title}));
    assert!(!r.error && r.text.contains("Moving (middle, pixels a second): "), "it is told what moves: {}", r.text);
    mind.reads(&r.text);
    // How long a look takes that says what moves.
    let r = call("model", json!({"action": "screenshot", "window": title}));
    assert!(r.text.contains("Moving (middle"), "{}", r.text);
    mind.reads(&r.text);
    assert!(mind.fish.is_some() && mind.basket.is_some(), "with its colors: {}", r.text);
    std::thread::sleep(THINKS);
    let r = call("model", mind.order(title));
    assert!(!r.error && r.text.contains(" s went by since your last picture"), "{}", r.text);
    let r = follow(&mut mind, title, &over);
    judge("in a browser", r);
    call("model", json!({"action": "window", "window": title, "do": "close"}));
}
