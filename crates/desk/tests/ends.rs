//! Meccha comes and goes many times on one desktop, and the desktop stays:
//! also when it is killed in the middle of something. No second keyboard is
//! ever left on it: some programs would no longer hear the person's.

mod common;

use common::*;
use serde_json::json;
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::sync::mpsc::RecvTimeoutError;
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
    if at == "handing" {
        s.call(json!({"action": "hold", "keys": "right", "seconds": 30, "window": "Desk game"}));
        return;
    }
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

/// What a Meccha that was killed left behind: its pointer somewhere on the
/// screen, a key or a button that is down.
#[cfg(target_os = "linux")]
fn left() -> Vec<String> {
    let out = Command::new("python3").arg(file("pointers.py")).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).lines().map(str::to_string).collect()
}

#[cfg(windows)]
fn left() -> Vec<String> {
    #[link(name = "user32")]
    extern "system" {
        fn GetAsyncKeyState(key: i32) -> i16;
    }
    let all = [(1, "left button"), (2, "right button"), (0x10, "Shift"), (0x11, "Ctrl"), (0x12, "Alt")];
    all.iter().filter(|(key, _)| unsafe { GetAsyncKeyState(*key) } < 0).map(|(_, name)| format!("{name}=down")).collect()
}

#[cfg(target_os = "macos")]
fn left() -> Vec<String> {
    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGEventSourceKeyState(state: i32, key: u16) -> bool;
        fn CGEventSourceButtonState(state: i32, button: u32) -> bool;
    }
    let mut out: Vec<String> = [(56, "Shift"), (59, "Ctrl"), (55, "Cmd")].iter().filter(|(key, _)| unsafe { CGEventSourceKeyState(0, *key) }).map(|(_, name)| format!("{name}=down")).collect();
    if unsafe { CGEventSourceButtonState(0, 0) } {
        out.push("left button=down".into());
    }
    out.extend(meccha_desk::mac::cursor::seen().map(|at| format!("Meccha's pointer at {at:?}")));
    out
}

/// How far to the right the catcher is, of a thousand.
#[cfg(not(target_os = "linux"))]
fn catcher(s: &mut Session) -> i64 {
    // The game wipes its window before it draws, so a picture may be from
    // between the two.
    for _ in 0..8 {
        let p = s.ok(json!({"action": "screenshot", "window": "Desk game"})).shown.picture.unwrap();
        let xs: Vec<i64> = p.rgb.chunks_exact(3).enumerate().filter(|(_, c)| c[0] < 100 && c[1] > 170 && c[2] < 120).map(|(i, _)| i as i64 % p.w as i64).collect();
        if xs.len() > 40 {
            return xs.iter().sum::<i64>() / xs.len() as i64 * 1_000 / p.w as i64;
        }
        println!("A picture without the catcher: {} other colors in it", p.rgb.chunks_exact(3).collect::<std::collections::HashSet<_>>().len());
    }
    panic!("the catcher is in none of eight pictures")
}

/// A key handed to one window: a program that never hears it come up goes on
/// as if it were held, and the other direction does nothing.
#[cfg(not(target_os = "linux"))]
#[test]
fn a_key_handed_to_a_window_comes_up_when_it_is_killed() {
    if !asked() {
        return;
    }
    let _game = game(&["fall", &std::env::temp_dir().join("desk-game-killed.txt").to_string_lossy()]);
    let mut s = hands();
    s.ok(json!({"action": "wait", "window": "Desk game", "seconds": 60}));
    // Killed also when this fails: it would hold its key into the next test.
    let child = App(Command::new(std::env::current_exe().unwrap()).args(["--exact", "one_that_is_killed", "--nocapture"]).env("MECCHA_DESK_KILLED", "handing").spawn().unwrap());
    let began = Instant::now();
    while catcher(&mut s) < 800 {
        if began.elapsed() > Duration::from_secs(9) {
            stuck(child.0.id());
            stuck_by_name("replayd");
            panic!("the key never went down");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    drop(child);
    std::thread::sleep(Duration::from_millis(1_500));
    let before = catcher(&mut s);
    s.ok(json!({"action": "hold", "keys": "left", "seconds": 0.5, "window": "Desk game"}));
    let after = catcher(&mut s);
    println!("KILLED with a key handed to a window: the catcher at {before}, then with the other key at {after}");
    assert!(after < before - 100, "the first key is still down in the program");
}

#[test]
fn nothing_stays_behind_when_it_is_killed() {
    if !asked() {
        return;
    }
    let _app = app(&[]);
    hands().ok(json!({"action": "wait", "window": "Desk test", "text": "Greet", "seconds": 60}));
    let mut seen = false;
    for round in 0..8u64 {
        let at = if round % 4 == 3 { "holding" } else { "moving" };
        let mut child = Command::new(std::env::current_exe().unwrap()).args(["--exact", "one_that_is_killed", "--nocapture"]).env("MECCHA_DESK_KILLED", at).stdout(Stdio::piped()).spawn().unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines().map_while(Result::ok);
        // What it does until then is told, with its time: on macOS that took
        // minutes, and nobody saw why.
        let began = Instant::now();
        let (tx, rx) = std::sync::mpsc::channel();
        let heard = std::thread::spawn(move || {
            for l in lines.by_ref() {
                println!("  {} ms, the one to be killed: {l}", began.elapsed().as_millis());
                if l.contains("AT WORK") {
                    let _ = tx.send(());
                    break;
                }
            }
            drop(tx);
            lines.collect::<Vec<_>>()
        });
        let mut begun = rx.recv_timeout(Duration::from_secs(20));
        for _ in 0..2 {
            if begun == Err(RecvTimeoutError::Timeout) {
                stuck(child.id());
                stuck_by_name("replayd");
                begun = rx.recv_timeout(Duration::from_secs(20));
            }
        }
        if begun.is_err() {
            let _ = child.kill();
            let _ = child.wait();
            panic!("it did not begin within {} s", began.elapsed().as_secs());
        }
        std::thread::sleep(Duration::from_millis(300 + round * 137));
        let mut before = left();
        // It reads the desktop first, which takes long on a slow one.
        let waited = Instant::now();
        while at == "holding" && !before.iter().any(|l| l.contains("=down")) && waited.elapsed() < Duration::from_secs(15) {
            std::thread::sleep(Duration::from_millis(50));
            before = left();
        }
        seen |= at == "holding" && before.iter().any(|l| l.contains("=down"));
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
        let heard = heard.join().unwrap();
        if at == "holding" && !before.iter().any(|l| l.contains("=down")) {
            println!("It held nothing, and said:\n{}", heard.join("\n"));
        }
        // The next one works as ever, and there is only the person's pointer.
        #[cfg(target_os = "linux")]
        {
            let all = Command::new("xinput").args(["list", "--name-only"]).output().unwrap().stdout;
            assert_eq!(String::from_utf8_lossy(&all).lines().filter(|l| l.contains("Meccha")).count(), 0);
        }
        hands().ok(json!({"action": "click", "target": "Greet", "window": "Desk test"}));
    }
    assert!(seen, "it never held anything");
}
