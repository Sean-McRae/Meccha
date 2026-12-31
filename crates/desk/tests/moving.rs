//! A list that gets a new row on top every 700 ms, with a button and a field
//! of the same name in each. What is done to a row is done to the one that
//! was meant, or to none, however long the model thought about it. Only when
//! the new row comes in the very moment of the press can another get it, and
//! then the answer says so.

mod common;

use common::*;
use meccha_desk::hands::Ask;
use meccha_desk::Tree;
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
fn presses(kind: &str, beat: &str, many: usize) {
    let (_app, out) = list(kind, beat);
    let did = || -> Vec<u32> { std::fs::read_to_string(&out).unwrap_or_default().lines().filter_map(|l| l.strip_prefix("accept ")?.parse().ok()).collect() };
    let mut s = hands();
    s.ok(json!({"action": "wait", "window": LIST, "seconds": 60}));
    s.ok(json!({"action": "wait", "window": LIST, "text": if kind == "still" { "Request 39" } else if beat == "quick" { "Request " } else { "Request 40" }, "seconds": 30}));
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
        "\nPRESSES {kind}, {beat}, {}: of {many}: {right} right, {wrong} at another row ({silent} of them without a word), {none} without effect, {} held back ({by_mouse} of them with the mouse); a call took {} ms as a rule, {} ms for one in ten, at worst {} ms; from the last look to the act {:.1} ms, at worst {:.1} ms",
        std::env::consts::OS,
        held.len(),
        at(&took, 5),
        at(&took, 9),
        at(&took, 10),
        gaps[gaps.len() / 2],
        gaps[gaps.len() - 1]
    );
    println!("AFTER one held back, {kind}, {beat}, {}: the stand-in did as the answer said and got there at the first try {}, the second {}, the third {}, not at all {}", std::env::consts::OS, tries[0], tries[1], tries[2], tries[3]);
    held.sort();
    held.dedup();
    held.iter().take(6).for_each(|h| println!("HELD BACK: {h}"));
    assert_eq!((wrong, none, tries[3]), (0, 0, 0));
    if kind == "still" {
        assert!(held.is_empty(), "a clock makes no list go on");
        assert!(at(&took, 5) < 1_000, "it waited for nothing");
    } else if beat == "quick" {
        assert!(!held.is_empty(), "nobody can be sure of a row in so quick a list");
    } else {
        assert!(right > many / 2, "too many were held back");
    }
}

#[test]
fn two_hundred_presses_where_rows_keep_their_controls() {
    if asked() && !cfg!(target_os = "macos") {
        presses("kept", "wild", 200);
    }
}

#[test]
fn two_hundred_presses_where_they_hand_them_on() {
    if asked() && !cfg!(target_os = "macos") {
        presses("reused", "wild", 200);
    }
}

#[test]
fn a_clock_and_a_progress_bar_make_no_list_go_on() {
    if asked() && !cfg!(target_os = "macos") {
        presses("still", "wild", 40);
    }
}

/// Rows come so quickly that no press can be sure of one: then the way is the
/// one the answer names.
#[test]
fn a_list_too_quick_for_a_press_is_paused_first() {
    if asked() && !cfg!(target_os = "macos") {
        presses("kept", "quick", 30);
        presses("reused", "quick", 30);
    }
}

/// Presses by their place in pictures that are one to five seconds old. What
/// a picture shows there is known from the program itself. After one that was
/// held back the stand-in does what the answer says, once.
fn by_place(kind: &str, many: usize) {
    let (_app, out) = list(kind, "wild");
    let told = |what: &str| -> Vec<u32> { std::fs::read_to_string(&out).unwrap_or_default().lines().filter_map(|l| l.strip_prefix(what)?.parse().ok()).collect() };
    // Which row was on top since when, noted all the while.
    let tops: std::sync::Arc<std::sync::Mutex<Vec<(Instant, u32)>>> = Default::default();
    let (note, from) = (tops.clone(), out.clone());
    std::thread::spawn(move || {
        while std::sync::Arc::strong_count(&note) > 1 {
            let top = std::fs::read_to_string(&from).unwrap_or_default().lines().rev().find_map(|l| if l == "goes" { Some(0) } else { l.strip_prefix("top ")?.parse().ok() });
            let mut all = note.lock().unwrap();
            if let Some(top) = top.filter(|t| all.last().is_none_or(|l| l.1 != *t)) {
                all.push((Instant::now(), top));
            }
            drop(all);
            std::thread::sleep(Duration::from_millis(4));
        }
    });
    let mut s = hands();
    s.ok(json!({"action": "wait", "window": LIST, "seconds": 60}));
    let pause = |s: &mut Session, on: bool| {
        if kind != "still" {
            s.ok(json!({"action": "set", "target": "Pause", "value": on, "window": LIST}));
        }
    };
    // Where the rows are: always the same places, whatever stands there.
    pause(&mut s, true);
    std::thread::sleep(Duration::from_millis(500));
    let w = window(s.0.desk(), LIST);
    let nodes = s.0.desk().tree(w.id, 4_000).unwrap().nodes;
    let mut places: Vec<(i32, i32)> = nodes.iter().filter(|n| n.name == "Accept" && n.role == "button" && !n.rect.empty()).map(|n| n.rect.center()).collect();
    places.sort_by_key(|p| p.1);
    assert!(places.len() > 5, "{places:?}");
    let in_view = places.iter().filter(|p| p.1 < w.rect.y + w.rect.h - 70).count() as u32;
    pause(&mut s, false);
    gaps();
    let mut seed = 23u64;
    let mut chance = |below: u64| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) % below
    };
    // The number of a picture, when it was taken, its scale and the top row.
    let mut shots: std::collections::VecDeque<(u32, Instant, f64, u32)> = Default::default();
    let shoot = |s: &mut Session| -> Option<(u32, Instant, f64, u32)> {
        let r = s.0.run(&ask(json!({"action": "screenshot", "window": LIST})), &mut All);
        std::thread::sleep(Duration::from_millis(40));
        if let (Some(p), Some((began, taken))) = (&r.shown.picture, *TAKEN.lock().unwrap()) {
            // Not one that was taken just as a row came.
            let near = |t: Instant| t + Duration::from_millis(120) > began && t < taken + Duration::from_millis(30);
            let all = tops.lock().unwrap().clone();
            // Nor one from between two states of the list (0).
            if let Some((_, first)) = all.iter().rev().find(|t| t.0 <= began).filter(|t| t.1 > 0 && !all.iter().any(|t| near(t.0))) {
                let number = r.text.split("Picture ").nth(1).and_then(|t| t.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()).unwrap_or_else(|| panic!("{}", r.text));
                return Some((number, taken, p.w as f64 / w.rect.w as f64, *first));
            }
        }
        None
    };
    let (mut right, mut wrong, mut silent, mut none, mut held, mut took, mut ages) = (0, 0, 0, 0, Vec::new(), Vec::new(), Vec::new());
    // By the age of the picture in whole seconds: right, held back.
    let mut by_age = [[0; 2]; 6];
    // The very next call after one held back: right, held back again, and
    // where the row had left the list.
    let mut next = [0; 3];
    while right + wrong + none + held.len() < many {
        shots.extend(shoot(&mut s));
        shots.retain(|s| s.1.elapsed() < Duration::from_secs(5));
        let old: Vec<_> = shots.iter().filter(|s| s.1.elapsed() > Duration::from_secs(1)).copied().collect();
        if old.is_empty() {
            std::thread::sleep(Duration::from_millis(200));
            continue;
        }
        let (number, taken, k, first) = old[chance(old.len() as u64) as usize];
        let row = chance(5) as usize;
        let (n, at) = (first - row as u32, places[row]);
        let had = told("accept ").len();
        // Its answer brings no new picture.
        let input = json!({"action": "click", "x": (at.0 - w.rect.x) as f64 * k, "y": (at.1 - w.rect.y) as f64 * k, "picture": number});
        let began = Instant::now();
        let age = taken.elapsed();
        ages.push(age.as_millis());
        let by_age = &mut by_age[(age.as_secs() as usize).min(5)];
        let r = s.0.run(&Ask { sees: false, ..ask(input.clone()) }, &mut All);
        took.push(began.elapsed().as_millis());
        let end = Instant::now() + Duration::from_millis(if r.error { 200 } else { 3_000 });
        while told("accept ").len() == had && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
        let now = told("accept ")[had..].to_vec();
        match now.as_slice() {
            [d] if *d == n && !r.error => {
                right += 1;
                by_age[0] += 1;
            }
            [] if r.error => {
                let why = r.text.lines().next().unwrap_or("").to_string();
                by_age[1] += 1;
                // The [index] it names for that row, else a new picture.
                let named = why.split('[').skip(1).find(|p| p.split(')').next().is_some_and(|p| p.ends_with(&format!("(Request {n}"))));
                let named: Option<u32> = named.and_then(|p| p.split(']').next()?.parse().ok());
                let input = match named {
                    Some(i) => Some(json!({"action": "click", "target": i})),
                    None => (0..8).find_map(|_| shoot(&mut s)).filter(|(.., first)| first - n < in_view.min(places.len() as u32)).map(|(number, _, k, first)| {
                        let at = places[(first - n) as usize];
                        json!({"action": "click", "x": (at.0 - w.rect.x) as f64 * k, "y": (at.1 - w.rect.y) as f64 * k, "picture": number})
                    }),
                };
                held.push(why);
                if let Some(input) = input {
                    let r = s.0.run(&Ask { sees: false, ..ask(input.clone()) }, &mut All);
                    let end = Instant::now() + Duration::from_millis(if r.error { 200 } else { 3_000 });
                    while told("accept ").len() == had && Instant::now() < end {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    match told("accept ")[had..] {
                        [d] if d == n && !r.error => next[0] += 1,
                        [] => {
                            next[1] += 1;
                            println!("HELD BACK AGAIN, {input}: {}", r.text.lines().next().unwrap_or(""));
                        }
                        _ => {
                            wrong += 1;
                            println!("WRONG ROW at the next call, {input}: {n} was meant, done was {:?}: {}", &told("accept ")[had..], r.text);
                        }
                    }
                } else {
                    next[2] += 1;
                }
            }
            [] => {
                none += 1;
                println!("NOTHING came of {input}: {}", r.text);
            }
            _ => {
                wrong += 1;
                silent += usize::from(!r.text.contains("another row may have got it") && !r.text.contains("the WRONG row") && !r.text.contains("may have got this"));
                println!("WRONG ROW, {input}: the picture showed {n} there, done was {now:?}: {}", r.text);
            }
        }
    }
    took.sort_unstable();
    ages.sort_unstable();
    let mut gaps = gaps();
    gaps.sort_by(f64::total_cmp);
    println!(
        "\nBY PLACE {kind}, {}: of {many} from pictures {} to {} ms old: {right} right, {wrong} at another row ({silent} of them without a word), {none} without effect, {} held back; a call took {} ms as a rule, {} ms for one in ten, at worst {} ms; from the last look to the act {:.1} ms, at worst {:.1} ms",
        std::env::consts::OS,
        ages[0],
        ages[ages.len() - 1],
        held.len(),
        at(&took, 5),
        at(&took, 9),
        at(&took, 10),
        gaps.get(gaps.len() / 2).unwrap_or(&0.0),
        gaps.last().unwrap_or(&0.0)
    );
    let mut why: std::collections::BTreeMap<String, usize> = Default::default();
    held.iter().for_each(|h| *why.entry(h.chars().filter(|c| !c.is_ascii_digit()).take(150).collect()).or_default() += 1);
    why.iter().for_each(|(h, n)| println!("HELD BACK {n} times: {h}"));
    let ages: Vec<String> = by_age.iter().enumerate().skip(1).map(|(i, [r, h])| format!("{i} to {} s: {r} right, {h} held back", i + 1)).collect();
    println!("BY AGE {kind}, {}: {}", std::env::consts::OS, ages.join("; "));
    println!("AFTER one held back by place, {kind}, {}: the very next call got there {}, was held back again {}; {} had left the list", std::env::consts::OS, next[0], next[1], next[2]);
    assert_eq!((wrong, none), (0, 0));
    if kind == "still" {
        assert!(held.is_empty(), "what stands still is pressed where the picture shows it");
    } else if kind != "crowd" {
        assert!(by_age[1][0] > by_age[1][1], "most rows of a picture up to two seconds old have to be found again");
        assert!(next[0] >= next[1] * 4, "the answer did not lead there");
    }
}

/// Of what is sorted, the one so many tenths up.
fn at(all: &[u128], tenths: usize) -> u128 {
    all.get((all.len() * tenths / 10).min(all.len().saturating_sub(1))).copied().unwrap_or(0)
}

#[test]
fn places_in_old_pictures_where_nothing_moves() {
    if asked() && !cfg!(target_os = "macos") {
        by_place("still", 40);
    }
}

#[test]
fn places_in_old_pictures_where_rows_keep_their_controls() {
    if asked() && !cfg!(target_os = "macos") {
        by_place("kept", 200);
    }
}

#[test]
fn places_in_old_pictures_where_they_hand_them_on() {
    if asked() && !cfg!(target_os = "macos") {
        by_place("reused", 200);
    }
}

/// A window that was read before has to be told as one that never was, and
/// quickly.
#[test]
fn a_long_list_read_again_is_the_same_as_read_anew() {
    if !asked() || !cfg!(windows) {
        return;
    }
    let (_app, _) = list("crowd", "wild");
    let mut s = hands();
    s.ok(json!({"action": "wait", "window": LIST, "seconds": 60}));
    let id = window(s.0.desk(), LIST).id;
    let (mut quick, mut anew) = (Vec::new(), Vec::new());
    for round in 0..8 {
        s.ok(json!({"action": "set", "target": "Pause", "value": false, "window": LIST}));
        std::thread::sleep(Duration::from_millis(1_800));
        // A field holds something else, too.
        if round % 2 == 1 {
            let field = s.0.desk().tree(id, 4_000).unwrap().nodes.iter().filter(|n| n.role == "text box").nth(3).unwrap().id.clone();
            assert!(s.0.desk().act(&field, &meccha_desk::Act::Set(format!("note {round}"))).unwrap());
        }
        s.ok(json!({"action": "set", "target": "Pause", "value": true, "window": LIST}));
        std::thread::sleep(Duration::from_millis(300));
        let began = Instant::now();
        let again = s.0.desk().tree(id, 4_000).unwrap();
        quick.push(began.elapsed().as_millis());
        let mut other = hands();
        let began = Instant::now();
        let mut new = other.0.desk().tree(id, 4_000).unwrap();
        anew.push(began.elapsed().as_millis());
        while (new.cut || new.old > 0) && began.elapsed() < Duration::from_secs(5) {
            new = other.0.desk().tree(id, 4_000).unwrap();
        }
        let seen = |t: &Tree| t.nodes.iter().filter(|n| !n.away).cloned().collect::<Vec<_>>();
        let (again, new) = (seen(&again), seen(&new));
        assert!(new.len() > 30, "{} controls", new.len());
        assert_eq!(again.len(), new.len(), "round {round}");
        for (a, b) in again.iter().zip(&new) {
            assert_eq!(a, b, "round {round}");
        }
        // And all of it, once there was time for that.
        let end = Instant::now() + Duration::from_secs(10);
        while s.0.desk().more(id, Duration::from_millis(100)).unwrap() > 0 && Instant::now() < end {}
        let all = s.0.desk().tree(id, 4_000).unwrap();
        let many = |role: &str, name: &str| all.nodes.iter().filter(|n| n.role == role && n.name.starts_with(name)).count();
        let (texts, fields, buttons) = (many("text", "Request "), many("text box", "Note"), many("button", "Accept"));
        assert!(all.rest == 0 && texts >= 90 && fields == texts && buttons == texts, "{texts} texts, {fields} fields, {buttons} buttons, {} left", all.rest);
    }
    quick.sort_unstable();
    anew.sort_unstable();
    println!("\nAGAIN crowd, windows: {} ms as a rule, at worst {} ms; the first time {} ms, at worst {} ms", quick[quick.len() / 2], quick[quick.len() - 1], anew[anew.len() / 2], anew[anew.len() - 1]);
    assert!(quick[quick.len() / 2] < 300, "{quick:?}");
}

/// Ninety rows: on Windows new ones come while they are read.
#[test]
fn places_in_old_pictures_of_a_list_that_takes_long_to_read() {
    if asked() && !cfg!(target_os = "macos") {
        by_place("crowd", 60);
    }
}

fn work(kind: &str) {
    let (_app, out) = list(kind, "steady");
    // The numbers it was really done to.
    let did = || -> Vec<u32> { std::fs::read_to_string(&out).unwrap_or_default().lines().filter(|l| !l.starts_with("top ")).filter_map(|l| l.split(' ').nth(1)?.parse().ok()).collect() };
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
    // By its place in a picture that is older than the last row: the row that
    // the picture showed there gets it, or none.
    let (mut found, mut refused) = (0, 0);
    for _ in 0..4 {
        let button = |s: &mut Session| {
            let id = window(s.0.desk(), LIST).id;
            let nodes = s.0.desk().tree(id, 4_000).unwrap().nodes;
            nodes.iter().filter(|n| n.name == "Accept" && n.role == "button").nth(2).unwrap().rect.center()
        };
        let third = |s: &mut Session| rows(&s.ok(json!({"action": "state", "window": LIST})).text)[2].0;
        // All of one moment.
        let (at, shot, n) = loop {
            let (n, at) = (third(&mut s), button(&mut s));
            let shot = s.ok(json!({"action": "screenshot", "window": LIST})).shown.picture.unwrap();
            if button(&mut s) == at && third(&mut s) == n {
                break (at, shot, n);
            }
        };
        let w = window(s.0.desk(), LIST);
        let k = shot.w as f64 / w.rect.w as f64;
        std::thread::sleep(THOUGHT);
        let before = did().len();
        let r = s.call(json!({"action": "click", "x": (at.0 - w.rect.x) as f64 * k, "y": (at.1 - w.rect.y) as f64 * k}));
        std::thread::sleep(Duration::from_millis(if r.error { 150 } else { 500 }));
        let now = did()[before..].to_vec();
        if r.error {
            assert!(r.text.contains("othing was") && now.is_empty(), "{now:?}: {}", r.text);
            refused += 1;
        } else {
            assert!(now == [n], "{n} was shown there, done was {now:?}: {}", r.text);
            found += 1;
        }
    }
    let mut gaps = gaps();
    gaps.sort_by(f64::total_cmp);
    println!("\nMOVING {kind}, {}: {} of 12 done to the row that was meant, to another without a word 0, to another or to none and said so {another}; of 4 places in an old picture {found} pressed the row it showed, {refused} held back; from the last look to the act {:.1} ms, at worst {:.1} ms", std::env::consts::OS, 12 - another, gaps[gaps.len() / 2], gaps[gaps.len() - 1]);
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
