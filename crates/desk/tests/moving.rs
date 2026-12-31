//! A list that gets a new row on top every 700 ms, with a button and a field
//! of the same name in each. What is done to a row is done to the one that
//! was meant, or to none, however long the model thought about it. Only when
//! the new row comes in the very moment of the press can another get it, and
//! then the answer says so.

mod common;

use common::*;
use serde_json::json;
use std::time::{Duration, Instant};

const LIST: &str = "Desk requests";
/// Longer than from one new row to the next.
const THOUGHT: Duration = Duration::from_millis(800);

/// Each request's number, and the indexes of its field and its button.
fn rows(text: &str) -> Vec<(u32, u32, u32)> {
    let index = |l: &str| l.split(['[', ']']).nth(1).and_then(|n| n.parse().ok());
    let (mut out, mut now, mut note) = (Vec::new(), None, None);
    for l in text.lines() {
        if let Some(n) = l.trim().strip_prefix("Request ").and_then(|n| n.parse().ok()) {
            (now, note) = (Some(n), None);
        } else if l.contains("text box \"Note\"") {
            note = index(l);
        } else if l.contains("button \"Accept\"") {
            out.extend(now.take().zip(note).zip(index(l)).map(|((n, note), yes)| (n, note, yes)));
        }
    }
    out
}

/// The list, and the file it writes to what was really done.
fn list(kind: &str, beat: &str) -> (App, std::path::PathBuf) {
    let out = std::env::temp_dir().join(format!("desk-requests-{kind}-{beat}-{}.txt", std::process::id()));
    let _ = std::fs::remove_file(&out);
    let file_of = out.to_string_lossy().into_owned();
    let app = if cfg!(windows) {
        run("powershell", &["-NoProfile", "-STA", "-ExecutionPolicy", "Bypass", "-File", &file("requests.ps1"), kind, &file_of, beat].map(String::from))
    } else {
        run("python3", &[file("requests.py"), kind.into(), file_of, beat.into()])
    };
    (app.unwrap(), out)
}

/// Two hundred presses while new rows come at any time, and how many of them
/// another row got.
fn presses(kind: &str) {
    let (_app, out) = list(kind, "wild");
    let did = || -> Vec<u32> { std::fs::read_to_string(&out).unwrap_or_default().lines().filter_map(|l| l.strip_prefix("accept ")?.parse().ok()).collect() };
    let mut s = hands();
    s.ok(json!({"action": "wait", "window": LIST, "seconds": 60}));
    s.ok(json!({"action": "wait", "window": LIST, "text": "Request 40", "seconds": 30}));
    gaps();
    // Some chance, the same each time.
    let mut seed = 11u64;
    let mut chance = |below: u64| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) % below
    };
    let (mut right, mut wrong, mut silent, mut none, mut held, mut took) = (0, 0, 0, 0, Vec::new(), Vec::new());
    for i in 0..200 {
        let text = s.0.run(&ask(json!({"action": "state", "window": LIST})), &mut All).text;
        let all = rows(&text);
        assert!(all.len() > 5, "{text}");
        let (n, _, yes) = all[1 + chance(4) as usize];
        std::thread::sleep(Duration::from_millis(chance(400)));
        let had = did().len();
        let input = match i % 4 {
            0 | 2 => json!({"action": "click", "target": yes}),
            1 => json!({"action": "click", "target": format!("Accept Request {n}"), "window": LIST}),
            _ => json!({"action": "click", "target": yes, "by": "mouse"}),
        };
        let began = Instant::now();
        let r = s.0.run(&ask(input.clone()), &mut All);
        took.push(began.elapsed().as_millis());
        let end = Instant::now() + Duration::from_millis(if r.error { 200 } else { 3_000 });
        while did().len() == had && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
        let now = did()[had..].to_vec();
        let said = r.text.contains("another row may have got it") || r.text.contains("the WRONG row");
        match now.as_slice() {
            [d] if *d == n && !r.error => right += 1,
            [] if r.error => held.push(r.text.lines().next().unwrap_or("").to_string()),
            [] => {
                none += 1;
                println!("NOTHING came of press {i}, {input}: {}", r.text);
            }
            _ => {
                wrong += 1;
                silent += usize::from(!said);
                println!("WRONG ROW at press {i}, {input}: {n} was meant, done was {now:?}: {}", r.text);
            }
        }
    }
    took.sort_unstable();
    let mut gaps = gaps();
    gaps.sort_by(f64::total_cmp);
    println!(
        "\nPRESSES {kind}, {}: 200 in a list that goes on after 200 to 1500 ms: {right} right, {wrong} at another row ({silent} of them without a word), {none} without effect, {} held back; a call takes {} ms, at worst {} ms; from the last look to the act {:.1} ms, at worst {:.1} ms",
        std::env::consts::OS,
        held.len(),
        took[took.len() / 2],
        took[took.len() - 1],
        gaps[gaps.len() / 2],
        gaps[gaps.len() - 1]
    );
    held.sort();
    held.dedup();
    held.iter().take(6).for_each(|h| println!("HELD BACK: {h}"));
    assert_eq!((wrong, none), (0, 0));
    assert!(right > 100, "too many were held back");
}

#[test]
fn two_hundred_presses_where_rows_keep_their_controls() {
    if asked() && !cfg!(target_os = "macos") {
        presses("kept");
    }
}

#[test]
fn two_hundred_presses_where_they_hand_them_on() {
    if asked() && !cfg!(target_os = "macos") {
        presses("reused");
    }
}

fn work(kind: &str) {
    let (_app, out) = list(kind, "steady");
    // The numbers it was really done to.
    let did = || -> Vec<u32> { std::fs::read_to_string(&out).unwrap_or_default().lines().filter_map(|l| l.split(' ').nth(1)?.parse().ok()).collect() };
    let mut s = hands();
    s.ok(json!({"action": "wait", "window": LIST, "seconds": 60}));
    s.ok(json!({"action": "wait", "window": LIST, "text": "Request 40", "seconds": 30}));
    gaps();
    let mut asked: Vec<u32> = Vec::new();
    // Where the new row came in the very moment of the press.
    let mut another = 0;
    for round in 0..12 {
        let text = s.ok(json!({"action": "state", "window": LIST})).text;
        let all = rows(&text);
        assert!(all.len() > 4, "{text}");
        let (n, note, yes) = all[2];
        std::thread::sleep(THOUGHT);
        asked.push(n);
        let r = s.ok(match round % 6 {
            0 | 3 => json!({"action": "click", "target": yes}),
            1 => json!({"action": "click", "target": yes, "by": "mouse"}),
            2 => json!({"action": "click", "target": format!("Accept Request {n}"), "window": LIST}),
            4 => json!({"action": "set", "target": note, "value": "yes"}),
            _ => json!({"action": "type", "target": note, "text": "yes"}),
        });
        assert!(r.text.contains(&format!("(Request {n})")), "it does not say which: {}", r.text);
        if r.text.contains("another row may have got it") || r.text.contains("went on while this was typed") {
            std::thread::sleep(Duration::from_millis(300));
            println!("THE LIST WENT ON at the press, round {round}: {n} was meant, done is {:?}", did());
            if !did().contains(&n) {
                another += 1;
                asked.extend(did());
            }
            continue;
        }
        let end = Instant::now() + Duration::from_secs(3);
        while !did().contains(&n) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(did().contains(&n), "round {round}: {n} was meant, done was {:?}", did());
        assert!(did().iter().all(|d| asked.contains(d)), "round {round}: asked were {asked:?}, done was {:?}", did());
    }
    // By its place in a picture that is older than the last row: not done, and
    // it says what lies there now.
    let mut refused = 0;
    for _ in 0..4 {
        let button = |s: &mut Session| {
            let id = window(s.0.desk(), LIST).id;
            let nodes = s.0.desk().tree(id, 4_000).unwrap().nodes;
            nodes.iter().filter(|n| n.name == "Accept" && n.role == "button").nth(2).unwrap().rect.center()
        };
        let at = button(&mut s);
        let shot = s.ok(json!({"action": "screenshot", "window": LIST})).shown.picture.unwrap();
        let w = window(s.0.desk(), LIST);
        let k = shot.w as f64 / w.rect.w as f64;
        std::thread::sleep(THOUGHT);
        let before = did().len();
        let r = s.call(json!({"action": "click", "x": (at.0 - w.rect.x) as f64 * k, "y": (at.1 - w.rect.y) as f64 * k}));
        std::thread::sleep(Duration::from_millis(150));
        assert!(r.error && r.text.contains("went on since the picture") && r.text.contains("(Request "), "{}", r.text);
        assert_eq!(did().len(), before, "it was pressed all the same");
        refused += 1;
    }
    let mut gaps = gaps();
    gaps.sort_by(f64::total_cmp);
    println!("\nMOVING {kind}, {}: {} of 12 done to the row that was meant, to another without a word 0, to another or to none and said so {another}; {refused} of 4 places in an old picture held back; from the last look to the act {:.1} ms, at worst {:.1} ms", std::env::consts::OS, 12 - another, gaps[gaps.len() / 2], gaps[gaps.len() - 1]);
}

#[test]
fn rows_that_keep_their_controls() {
    if asked() && !cfg!(target_os = "macos") {
        work("kept");
    }
}

#[test]
fn rows_that_hand_their_controls_on() {
    if asked() && !cfg!(target_os = "macos") {
        work("reused");
    }
}
