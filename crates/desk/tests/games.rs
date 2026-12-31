//! Games on a real desktop, played by a stand-in for the model through the
//! tool's own calls. Two speeds are printed and never mixed up: how quickly
//! the agent itself sees, judges and acts, one call after another, and how
//! quickly its hands follow an order it has given.

mod common;

use common::*;
use meccha_desk::hands::{Ask, Reply, Shared};
use meccha_desk::{worker, Picture};
use serde_json::{json, Value};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// A call as Meccha makes it: orders go on between calls.
fn call(input: Value) -> Reply {
    let ask = Ask { session: "g".into(), input, sees: true, pointer: false, shared: Shared::Idle, stop: Arc::new(AtomicBool::new(false)), hold: Arc::default(), more: None };
    worker::run(&backend(), ask, Box::new(All)).unwrap()
}

struct Played {
    _app: App,
    out: std::path::PathBuf,
}

impl Played {
    fn new(kind: &str) -> Played {
        let out = std::env::temp_dir().join(format!("desk-game-{kind}-{}.txt", std::process::id()));
        let _ = std::fs::remove_file(&out);
        let app = game(&[kind, &out.to_string_lossy()]);
        let r = call(json!({"action": "wait", "window": "Desk game", "seconds": 40}));
        assert!(!r.error, "{}", r.text);
        std::thread::sleep(Duration::from_millis(500));
        Played { _app: app, out }
    }

    /// Hits, misses, the typical and the longest time between two hits.
    fn result(&self) -> Option<Vec<f64>> {
        let all: Vec<f64> = std::fs::read_to_string(&self.out).ok()?.split(' ').filter_map(|n| n.parse().ok()).collect();
        (all.len() == 4).then_some(all)
    }
}

/// Whether nobody watches the desktop between the calls: how much the eye
/// costs the hands is the difference.
fn blind() -> &'static str {
    if std::env::var_os("MECCHA_DESK_TEST_BLIND").is_some() { " without the eye" } else { "" }
}

/// Where the red thing is in a picture: the middle one of all red points, so
/// that the few of the button that closes a window on macOS count for nothing.
fn red(p: &Picture) -> Option<(i32, i32)> {
    let (mut xs, mut ys): (Vec<i32>, Vec<i32>) = p.rgb.chunks_exact(3).enumerate().filter(|(_, c)| c[0] > 200 && c[1] < 80 && c[2] < 80).map(|(i, _)| (i as i32 % p.w as i32, i as i32 / p.w as i32)).unzip();
    (xs.sort_unstable(), ys.sort_unstable());
    (xs.len() > 40).then(|| (xs[xs.len() / 2], ys[ys.len() / 2]))
}

/// With the average, every click on macOS went beside its target.
#[test]
fn the_red_button_of_a_window_is_no_target() {
    let mut p = Picture::new(960, 784);
    for (x, y, side) in [(794, 110, 48), (22, 26, 12)] {
        for i in 0..side * side {
            let at = ((y + i / side) * 960 + x + i % side) as usize * 3;
            p.rgb[at..at + 3].copy_from_slice(&[255, 48, 48]);
        }
    }
    let (x, y) = red(&p).unwrap();
    assert!((800..836).contains(&x) && (116..152).contains(&y), "{x}, {y}");
}

#[test]
fn the_agent_aims_call_by_call() {
    if !asked() {
        return;
    }
    let g = Played::new("aim");
    let (mut looks, mut acts) = (Vec::new(), Vec::new());
    // It does as the answer says: where nobody knows whether a click arrived,
    // the next at that place is made with the real mouse.
    let (mut by, mut shared) = (None::<(i32, i32)>, 0);
    let end = Instant::now() + Duration::from_secs(120);
    while g.result().is_none() && Instant::now() < end {
        let began = Instant::now();
        let r = call(json!({"action": "screenshot", "window": "Desk game"}));
        looks.push(began.elapsed().as_millis());
        let Some((x, y)) = r.shown.picture.as_ref().and_then(red) else { continue };
        let began = Instant::now();
        let mut click = json!({"action": "click", "x": x, "y": y, "wait": false});
        if by.take() == Some((x as i32, y as i32)) {
            click["by"] = json!("shared");
            shared += 1;
        }
        let r = call(click);
        acts.push(began.elapsed().as_millis());
        if r.text.contains("not known whether it arrived") {
            by = Some((x as i32, y as i32));
        }
        // Every one: twice at the same place is a click on an old picture.
        println!("Red at {x}, {y}, looked for {} ms. {}", looks.last().unwrap_or(&0), if r.error || acts.len() <= 4 { r.text.trim() } else { r.text.lines().next().unwrap_or("") });
    }
    (looks.sort_unstable(), acts.sort_unstable());
    let mid = |v: &[u128]| v.get(v.len() / 2).copied().unwrap_or(0);
    println!("\n{} looks of {} ms, {} acts of {} ms, at worst {:?}", looks.len(), mid(&looks), acts.len(), mid(&acts), acts.last());
    println!("AGENT aim, {}: {shared} of {} clicks with the real mouse, because the other way did not say whether they arrived", std::env::consts::OS, acts.len());
    if g.result().is_none() {
        // What it says when it looks after the click, and what else is there.
        for input in [json!({"action": "state", "window": "Desk game"}), json!({"action": "screenshot", "window": "Desk game"}), json!({"action": "click", "x": 165, "y": 216}), json!({"action": "click", "x": 165, "y": 216, "by": "shared"})] {
            println!("{input}: {}", call(input.clone()).text);
        }
    }
    let r = g.result().expect("30 targets within two minutes");
    println!("\nAGENT aim, {}{}: {} targets, {} misses; from one hit to the next {} ms, at worst {} ms (a look {} ms, an act {} ms; a real model's thinking comes on top)", std::env::consts::OS, blind(), r[0], r[1], r[2], r[3], mid(&looks), mid(&acts));
    // A look right after a click shows what came of it: the same place is not
    // clicked again.
    assert!(cfg!(target_os = "macos") || r[1] <= 2.0, "{} misses", r[1]);
    // Measured, as a rule: Windows 10 to 27 ms where a look was one picture,
    // and 308 to 367 when it took the jump of the target for motion and waited
    // for more of it; Linux 7 to 15 and 50 to 55; macOS 137.
    let most = match std::env::consts::OS {
        "windows" => 200,
        "linux" => 150,
        _ => 400,
    };
    assert!(mid(&looks) < most, "a look takes {} ms, and {most} are too many: {looks:?}", mid(&looks));
}

/// Give an order and look after it as a model does that takes so long to
/// think, until the game is over.
fn follow(g: &Played, order: Value, thinks: Duration) -> String {
    call(json!({"action": "screenshot", "window": "Desk game"}));
    let r = call(order.clone());
    println!("{}", r.text);
    assert!(!r.error, "{}", r.text);
    let mut speed = r.text.clone();
    let end = Instant::now() + Duration::from_secs(90);
    while g.result().is_none() && Instant::now() < end {
        std::thread::sleep(thinks);
        let r = call(json!({"action": "play", "look": 0.2}));
        if let Some(l) = r.text.lines().find(|l| l.starts_with("Speed")) {
            speed = l.to_string();
        }
        if g.result().is_none() && (r.error || r.text.contains("ended")) {
            // It stopped for a reason: look, and give it again.
            println!("{}", r.text);
            call(json!({"action": "screenshot", "window": "Desk game"}));
            call(order.clone());
        }
    }
    let r = call(json!({"action": "play"}));
    println!("{}", r.text);
    speed
}

#[test]
fn hands_follow_an_order_to_aim() {
    if !asked() {
        return;
    }
    let g = Played::new("aim");
    let speed = follow(&g, json!({"action": "play", "order": "click each red target as soon as it is there", "window": "Desk game", "see": {"target?": "#ff3030"}, "clicks": true, "sudden": true,
        "code": "if (!target) return; if (state.x !== target.x || state.y !== target.y || t - state.at > 0.3) { click(target); state.x = target.x; state.y = target.y; state.at = t }"}), Duration::from_millis(300));
    let r = g.result().expect("30 targets");
    println!("\nHANDS aim, {}{}: {} targets, {} misses; from one hit to the next {} ms, at worst {} ms. {speed}", std::env::consts::OS, blind(), r[0], r[1], r[2], r[3]);
}

#[test]
fn hands_follow_an_order_to_catch() {
    if !asked() {
        return;
    }
    for thinks in [Duration::from_millis(200), Duration::from_secs(3)] {
        let g = Played::new("fall");
        let speed = follow(&g, json!({"action": "play", "order": "keep the green catcher under what falls", "window": "Desk game", "see": {"thing?": "#ff3030", "catcher": "#30c850"}, "keys": "left right", "seconds": 8,
            "code": "follow(catcher, thing, 'left', 'right')"}), thinks);
        let r = g.result().expect("12 things fall within a minute");
        println!("\nHANDS catch, {}{}, {} s of thought at a time: {} of 12 caught. {speed}", std::env::consts::OS, blind(), thinks.as_secs_f64(), r[0]);
        assert!(r[0] >= 10.0, "{r:?}");
    }
}
