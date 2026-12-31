//! A list that gets a new row on top every 700 ms, with a button and a field
//! of the same name in each. What is done to a row is done to the one that
//! was meant, or to none, however long the model thought about it. Only when
//! the new row comes in the very moment of the press can another get it, and
//! then the answer says so.

mod common;

use common::*;
use serde_json::{json, Value};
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

/// What came of a press.
enum Came {
    Right,
    /// Another row got it; whether that was said.
    Wrong(bool),
    Nothing,
    Held(String),
}

/// Two hundred presses while new rows come at any time: how many were right,
/// how many another row got, and how many were held back. After one that was
/// held back a stand-in for the model does what the answer says, and it is
/// counted whether it gets there.
fn presses(kind: &str) {
    let (_app, out) = list(kind, "wild");
    let did = || -> Vec<u32> { std::fs::read_to_string(&out).unwrap_or_default().lines().filter_map(|l| l.strip_prefix("accept ")?.parse().ok()).collect() };
    let mut s = hands();
    s.ok(json!({"action": "wait", "window": LIST, "seconds": 60}));
    s.ok(json!({"action": "wait", "window": LIST, "text": if kind == "still" { "Request 39" } else { "Request 40" }, "seconds": 30}));
    gaps();
    // Some chance, the same each time.
    let mut seed = 11u64;
    let mut chance = |below: u64| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) % below
    };
    // A row that is in view, by its number and the index of its button.
    let pick = |s: &mut Session, at: usize| {
        let text = s.0.run(&ask(json!({"action": "state", "window": LIST})), &mut All).text;
        let all = rows(&text);
        assert!(all.len() > 5, "{text}");
        (all[at].0, all[at].2)
    };
    let press = |s: &mut Session, n: u32, input: Value| {
        let had = did().len();
        let r = s.0.run(&ask(input.clone()), &mut All);
        let end = Instant::now() + Duration::from_millis(if r.error { 200 } else { 3_000 });
        while did().len() == had && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
        let now = did()[had..].to_vec();
        match now.as_slice() {
            [d] if *d == n && !r.error => Came::Right,
            [] if r.error => Came::Held(r.text.lines().next().unwrap_or("").to_string()),
            [] => {
                println!("NOTHING came of {input}: {}", r.text);
                Came::Nothing
            }
            _ => {
                println!("WRONG ROW, {input}: {n} was meant, done was {now:?}: {}", r.text);
                Came::Wrong(r.text.contains("another row may have got it") || r.text.contains("the WRONG row"))
            }
        }
    };
    let many = if kind == "still" { 40 } else { 200 };
    let (mut right, mut wrong, mut silent, mut none) = (0, 0, 0, 0);
    let (mut held, mut by_mouse, mut tries, mut took) = (Vec::new(), 0, [0; 4], Vec::new());
    for i in 0..many {
        let (n, yes) = pick(&mut s, 1 + chance(4) as usize);
        std::thread::sleep(Duration::from_millis(chance(400)));
        let mouse = i % 4 == 3;
        let input = match i % 4 {
            0 | 2 => json!({"action": "click", "target": yes}),
            1 => json!({"action": "click", "target": format!("Accept Request {n}"), "window": LIST}),
            _ => json!({"action": "click", "target": yes, "by": "mouse"}),
        };
        let mut count = |came: &Came| match came {
            Came::Right => {}
            Came::Wrong(said) => {
                wrong += 1;
                silent += usize::from(!said);
            }
            Came::Nothing => none += 1,
            Came::Held(_) => {}
        };
        let began = Instant::now();
        let came = press(&mut s, n, input);
        count(&came);
        match came {
            Came::Right => {
                right += 1;
                took.push(began.elapsed().as_millis());
            }
            Came::Held(why) => {
                held.push(why.split(':').next().unwrap_or("").to_string() + " ... " + &why.chars().rev().take(160).collect::<Vec<_>>().into_iter().rev().collect::<String>());
                by_mouse += usize::from(mouse);
                // First without the mouse on a row that is there now, then
                // with the list paused, then paused once more.
                let mut there = 3;
                for again in 0..3 {
                    if again > 0 {
                        s.ok(json!({"action": "set", "target": "Pause", "value": true, "window": LIST}));
                    }
                    let (n, yes) = pick(&mut s, 2);
                    let came = press(&mut s, n, json!({"action": "click", "target": yes}));
                    count(&came);
                    if again > 0 {
                        s.ok(json!({"action": "set", "target": "Pause", "value": false, "window": LIST}));
                    }
                    if matches!(came, Came::Right) {
                        there = again;
                        break;
                    }
                }
                tries[there] += 1;
            }
            _ => {}
        }
    }
    took.sort_unstable();
    let mut gaps = gaps();
    gaps.sort_by(f64::total_cmp);
    println!(
        "\nPRESSES {kind}, {}: of {many}: {right} right, {wrong} at another row ({silent} of them without a word), {none} without effect, {} held back ({by_mouse} of them with the mouse); a call took {} ms as a rule, {} ms for one in ten, at worst {} ms; from the last look to the act {:.1} ms, at worst {:.1} ms",
        std::env::consts::OS,
        held.len(),
        took[took.len() / 2],
        took[took.len() * 9 / 10],
        took[took.len() - 1],
        gaps[gaps.len() / 2],
        gaps[gaps.len() - 1]
    );
    println!("AFTER one held back, {kind}, {}: the stand-in did as the answer said and got there at the first try {}, the second {}, the third {}, not at all {}", std::env::consts::OS, tries[0], tries[1], tries[2], tries[3]);
    held.sort();
    held.dedup();
    held.iter().take(6).for_each(|h| println!("HELD BACK: {h}"));
    assert_eq!((wrong, none, tries[3]), (0, 0, 0));
    if kind == "still" {
        assert!(held.is_empty(), "a clock makes no list go on");
        assert!(took[took.len() / 2] < 1_000, "it waited for nothing");
    } else {
        assert!(right > many / 2, "too many were held back");
    }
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

#[test]
fn a_clock_and_a_progress_bar_make_no_list_go_on() {
    if asked() && !cfg!(target_os = "macos") {
        presses("still");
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
        assert!(r.error && (r.text.contains("went on since the picture") && r.text.contains("(Request ") || r.text.contains("keeps changing")), "{}", r.text);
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
