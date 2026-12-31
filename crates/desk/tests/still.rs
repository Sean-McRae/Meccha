//! Single clicks on a target that stays, in a program that names no controls
//! and writes down every event it gets; and what becomes of a key that is
//! held when Meccha is killed.
#![cfg(target_os = "macos")]

mod common;

use common::*;
use meccha_desk::{Step, WindowDo};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGEventSourceKeyState(state: i32, key: u16) -> bool;
}

fn target(name: &str) -> (App, PathBuf) {
    let out = std::env::temp_dir().join(format!("desk-still-{name}-{}.txt", std::process::id()));
    let _ = std::fs::remove_file(&out);
    (game(&["still", &out.to_string_lossy()]), out)
}

fn events(out: &Path) -> Vec<String> {
    std::fs::read_to_string(out).unwrap_or_default().lines().map(str::to_string).collect()
}

/// The first of the events from `from` on that begins so, once it is there.
fn comes(out: &Path, from: usize, begins: &str, within: u64) -> Option<Duration> {
    let began = Instant::now();
    while began.elapsed() < Duration::from_secs(within) {
        if events(out).iter().skip(from).any(|e| e.starts_with(begins)) {
            return Some(began.elapsed());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    None
}

#[test]
fn a_single_click_arrives_where_it_was_meant() {
    if !asked() {
        return;
    }
    let (_game, out) = target("clicks");
    let _app = app(&[]);
    let mut desk = meccha_desk::open(&backend()).unwrap();
    let (game, other) = (window(desk.as_mut(), "Desk game"), window(desk.as_mut(), "Desk test"));
    // Beside each other, so that neither covers the other's middle.
    let _ = desk.window(other.id, WindowDo::Move { x: game.rect.x + game.rect.w + 10, y: 40 });
    let mut s = hands();
    let mut told = Vec::new();
    for (way, front, shared) in [("handed to the window, in front", true, false), ("handed to the window, behind", false, false), ("the real mouse, in front", true, true), ("the real mouse, behind", false, true)] {
        let (mut hit, mut beside, mut unknown, mut silent, mut far) = (0, 0, 0, 0, 0.0f64);
        for i in 0..20 {
            desk.window(if front { game.id } else { other.id }, WindowDo::Focus).unwrap();
            std::thread::sleep(Duration::from_millis(150));
            let p = s.ok(json!({"action": "screenshot", "window": "Desk game"})).shown.picture.unwrap();
            let before = events(&out).len();
            // The middle of what it draws, 480 by 360 below a title of 32.
            let mut click = json!({"action": "click", "x": p.w / 2, "y": p.h * 212 / 392, "wait": false});
            if shared {
                click["by"] = json!("shared");
            }
            let r = s.call(click);
            std::thread::sleep(Duration::from_millis(100));
            let new = events(&out).split_off(before);
            if i < 3 {
                println!("STILL {way}: {}x{} {new:?}", p.w, p.h);
            }
            let place = new.iter().find_map(|e| e.strip_prefix("down ")).map(|e| e.split(' ').filter_map(|n| n.parse::<f64>().ok()).collect::<Vec<_>>());
            let off = place.map(|p| (p[0] - 240.0).abs().max((p[1] - 180.0).abs()));
            far = far.max(off.unwrap_or(0.0));
            let open = r.error || r.text.contains("not known whether it arrived");
            match off {
                Some(d) if d <= 12.0 => hit += 1,
                Some(_) => beside += 1,
                None if !open => silent += 1,
                None => {}
            }
            unknown += open as i32;
        }
        let line = format!("STILL {way}: {hit} of 20 hit, {beside} beside it (at most {far:.0} points off), {} never came, of these {silent} without a word; {unknown} times the answer left it open", 20 - hit - beside);
        println!("{line}");
        told.push((line, beside, silent));
    }
    println!("\n{}", told.iter().map(|t| t.0.as_str()).collect::<Vec<_>>().join("\n"));
    assert!(told.iter().all(|t| t.1 == 0 && t.2 == 0), "a click went wrong and nobody was told");
}

/// The Meccha that is killed below, in a process of its own.
#[test]
fn one_that_holds() {
    let Ok(way) = std::env::var("MECCHA_DESK_KILLED") else { return };
    let mut s = hands();
    let p = s.ok(json!({"action": "screenshot", "window": "Desk game"})).shown.picture.unwrap();
    s.ok(json!({"action": "click", "x": p.w / 2, "y": p.h * 212 / 392, "by": "shared"}));
    let mut hold = json!({"action": "hold", "keys": "right", "seconds": 60, "window": "Desk game"});
    if way == "shared" {
        hold["by"] = json!("shared");
    }
    s.call(hold);
}

#[test]
fn a_held_key_comes_up_when_meccha_is_killed() {
    if !asked() {
        return;
    }
    let mut bad = Vec::new();
    for way in ["shared", "beside"] {
        let (_game, out) = target(way);
        let mut desk = meccha_desk::open(&backend()).unwrap();
        let w = window(desk.as_mut(), "Desk game");
        desk.window(w.id, WindowDo::Focus).unwrap();
        let mut child = Command::new(std::env::current_exe().unwrap()).args(["--exact", "one_that_holds", "--nocapture"]).env("MECCHA_DESK_KILLED", way).spawn().unwrap();
        let down = comes(&out, 0, "keydown 124", 40);
        std::thread::sleep(Duration::from_millis(500));
        let from = events(&out).len();
        // Kill -9: it gets no word in.
        child.kill().unwrap();
        child.wait().unwrap();
        let up = comes(&out, from, "keyup 124", 8);
        println!("KILLED with a key held, {way}: down after {down:?}, up {up:?} after the kill; {:?}", events(&out));
        if down.is_none() || up.is_none() {
            bad.push(way);
        }
    }
    assert!(bad.is_empty(), "{bad:?}");
}

/// Which key the system says is down after the person let go of theirs, while
/// Meccha still holds another.
#[test]
fn what_is_down_after_the_person_let_go() {
    if !asked() {
        return;
    }
    let (_game, _out) = target("keys");
    let (mut mine, mut theirs) = (meccha_desk::open(&backend()).unwrap(), meccha_desk::open(&backend()).unwrap());
    let w = window(mine.as_mut(), "Desk game");
    mine.window(w.id, WindowDo::Focus).unwrap();
    std::thread::sleep(Duration::from_secs(1));
    let down = || [0, 1].map(|state| (0..127u16).filter(|k| unsafe { CGEventSourceKeyState(state, *k) }).collect::<Vec<_>>());
    for key in ["shift", "right", "b"] {
        mine.input(&[Step::Press { key: key.into() }]).unwrap();
        std::thread::sleep(Duration::from_millis(700));
        println!("KEYS {key} held by Meccha: {:?}, told {:?}", down(), mine.person().unwrap().key);
        theirs.input(&[Step::Press { key: "down".into() }]).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        println!("KEYS beside it the person's \"down\": {:?}, told {:?}", down(), mine.person().unwrap().key);
        theirs.input(&[Step::Let { key: "down".into() }]).unwrap();
        for ms in [20, 700, 1500] {
            std::thread::sleep(Duration::from_millis(ms));
            println!("KEYS let go, {ms} ms more: {:?}, told {:?}", down(), mine.person().unwrap().key);
        }
        mine.input(&[Step::Let { key: key.into() }]).unwrap();
        std::thread::sleep(Duration::from_millis(700));
        println!("KEYS all let go: {:?}, told {:?}", down(), mine.person().unwrap().key);
    }
}

/// Whether the system keeps what a program sends apart from what the hardware
/// does: by where it is put in, and by what it says it comes from.
#[test]
fn which_state_a_sent_key_is_in() {
    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGEventSourceCreate(state: i32) -> *const std::ffi::c_void;
        fn CGEventCreateKeyboardEvent(source: *const std::ffi::c_void, key: u16, down: bool) -> *const std::ffi::c_void;
        fn CGEventPost(tap: u32, event: *const std::ffi::c_void);
    }
    if !asked() {
        return;
    }
    let (_game, out) = target("states");
    let mut desk = meccha_desk::open(&backend()).unwrap();
    let w = window(desk.as_mut(), "Desk game");
    desk.window(w.id, WindowDo::Focus).unwrap();
    std::thread::sleep(Duration::from_secs(1));
    let post = |source: Option<i32>, tap: u32, down: bool| unsafe {
        let from = source.map_or(std::ptr::null(), |s| CGEventSourceCreate(s));
        CGEventPost(tap, CGEventCreateKeyboardEvent(from, 11, down));
        std::thread::sleep(Duration::from_millis(300));
    };
    let states = || [0, 1].map(|s| unsafe { CGEventSourceKeyState(s, 11) });
    for (name, source) in [("no source", None), ("private", Some(-1)), ("session", Some(0)), ("hardware", Some(1))] {
        for tap in [0, 1] {
            let from = events(&out).len();
            post(source, tap, true);
            let down = states();
            // The person, as far as a program can be one, holds the same.
            post(Some(1), 0, true);
            post(source, tap, false);
            let after = states();
            post(Some(1), 0, false);
            println!("STATES {name}, put in at {tap}: down [session, hardware] {down:?}; let go while the other holds it {after:?}; at the end {:?}; the program got {:?}", states(), events(&out).split_off(from));
        }
    }
}
