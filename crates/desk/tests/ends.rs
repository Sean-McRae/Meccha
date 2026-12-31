//! Meccha comes and goes many times on one desktop, and the desktop stays:
//! on X11 its second pointer is made and taken away again each time, also
//! when Meccha is killed in the middle of something.

mod common;

use common::*;
use serde_json::json;
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[test]
fn the_desktop_outlives_every_end() {
    if !asked() || !cfg!(target_os = "linux") {
        return;
    }
    let _app = app(&[]);
    for round in 0..12 {
        let mut s = hands();
        s.ok(json!({"action": "wait", "window": "Desk test", "text": "Greet", "seconds": 60}));
        s.ok(json!({"action": "hover", "target": "Greet", "window": "Desk test"}));
        // Gone while its pointer still shows, fades, or has just moved.
        std::thread::sleep(Duration::from_millis(round * 150));
        drop(s);
        std::thread::sleep(Duration::from_millis(600));
    }
    std::thread::sleep(Duration::from_secs(4));
    let mut s = hands();
    s.ok(json!({"action": "click", "target": "Greet", "window": "Desk test"}));
    println!("ENDS linux: twelve times, and the desktop is still there");
}

/// The Meccha that the test below kills, in a process of its own.
#[test]
fn one_that_is_killed() {
    let Ok(at) = std::env::var("MECCHA_DESK_KILLED") else { return };
    let mut s = hands();
    s.ok(json!({"action": "click", "target": "Greet", "window": "Desk test"}));
    if at == "holding" {
        println!("AT WORK");
        s.call(json!({"action": "hold", "keys": "shift", "seconds": 20, "by": "shared"}));
        return;
    }
    let shot = s.ok(json!({"action": "screenshot", "window": "Desk test"})).shown.picture.unwrap();
    println!("AT WORK");
    loop {
        s.call(json!({"action": "drag", "window": "Desk test", "x": 300, "y": shot.h - 60, "to_x": 400, "to_y": shot.h - 40}));
        s.call(json!({"action": "hover", "window": "Desk test", "target": "Greet"}));
    }
}

fn xinput(args: &[&str]) -> String {
    String::from_utf8_lossy(&Command::new("xinput").args(args).output().expect("xinput").stdout).into_owned()
}

/// What a Meccha that was killed left behind: a pointer of its own, a key or
/// a button of the person's that is down.
fn left() -> Vec<String> {
    let all = xinput(&["list", "--name-only"]);
    let mut out: Vec<String> = all.lines().filter(|l| l.contains("Meccha")).map(str::to_string).collect();
    for device in ["Virtual core pointer", "Virtual core keyboard"] {
        out.extend(xinput(&["query-state", device]).lines().filter(|l| l.contains("=down")).map(|l| format!("{device}: {}", l.trim())));
    }
    out
}

#[test]
fn nothing_stays_behind_when_it_is_killed() {
    if !asked() || !cfg!(target_os = "linux") {
        return;
    }
    let _app = app(&[]);
    hands().ok(json!({"action": "wait", "window": "Desk test", "text": "Greet", "seconds": 60}));
    let mut seen = false;
    for round in 0..8u64 {
        let at = if round % 4 == 3 { "holding" } else { "moving" };
        let mut child = Command::new(std::env::current_exe().unwrap()).args(["--exact", "one_that_is_killed", "--nocapture"]).env("MECCHA_DESK_KILLED", at).stdout(Stdio::piped()).spawn().unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines().map_while(Result::ok);
        assert!(lines.any(|l| l.contains("AT WORK")), "it did not begin");
        let heard = std::thread::spawn(move || lines.count());
        std::thread::sleep(Duration::from_millis(if at == "holding" { 2_500 } else { 300 + round * 137 }));
        let before = left();
        seen |= before.iter().any(|l| l.contains("Meccha")) && (at == "moving" || before.iter().any(|l| l.contains("=down")));
        // Kill -9: it gets no word in.
        child.kill().unwrap();
        child.wait().unwrap();
        let began = Instant::now();
        while !left().is_empty() && began.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(20));
        }
        println!("KILLED while {at}: {before:?}, then {:?} after {} ms", left(), began.elapsed().as_millis());
        assert!(left().is_empty(), "{at}: {:?}", left());
        // And nobody holds on to what was open in it.
        heard.join().unwrap();
        // The next one works as ever.
        hands().ok(json!({"action": "click", "target": "Greet", "window": "Desk test"}));
    }
    assert!(seen, "it was never in the middle of something");
}
