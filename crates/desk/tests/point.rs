//! What lies at one point, asked of the system: what that costs, and how long
//! after a control can be seen the system knows of it, and still tells of one
//! that has gone.

mod common;

use common::*;
use meccha_desk::{Desk, Node, Rect};
use std::time::{Duration, Instant};

const YOUNG: &str = "Desk young";
const TIMES: usize = 30;

fn ms(all: &mut [f64], what: &str) -> String {
    all.sort_by(f64::total_cmp);
    if all.is_empty() {
        return format!("{what}: never");
    }
    format!("{what} {:.1} ms as a rule, {:.1} for one in ten, at worst {:.1} (of {})", all[all.len() / 2], all[all.len() * 9 / 10], all[all.len() - 1], all.len())
}

fn young(kind: &str, start: impl FnOnce(&mut dyn Desk) -> Option<App>) {
    let mut s = hands();
    let started = start(s.0.desk());
    let id = window(s.0.desk(), YOUNG).id;
    let is = |n: &Node| n.role == "button" && n.name.starts_with("Young");
    let end = Instant::now() + Duration::from_secs(60);
    let place: Rect = loop {
        let read = s.0.desk().tree(id, 4_000);
        if let Some(n) = read.iter().flat_map(|t| &t.nodes).find(|n| is(n) && !n.rect.empty()) {
            break n.rect;
        }
        assert!(Instant::now() < end, "{kind}: no button was ever read, at last {read:?}");
        std::thread::sleep(Duration::from_millis(100));
    };
    let (x, y) = place.center();
    let look = Rect::new(place.x + 8, place.y + 8, place.w - 16, place.h - 16);
    let (mut cost, mut glance, mut came, mut left, mut read, mut mute) = (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new(), 0);
    let since = |t: Instant| t.elapsed().as_secs_f64() * 1_000.0;
    // Until the picture is dark or bright there; when it was last otherwise.
    let turned = |desk: &mut dyn Desk, dark: bool, glance: &mut Vec<f64>| -> Option<Instant> {
        let end = Instant::now() + Duration::from_secs(10);
        while Instant::now() < end {
            let began = Instant::now();
            let all = desk.glimpse(look).unwrap();
            glance.push(since(began));
            let mean = all.iter().map(|b| *b as u32).sum::<u32>() / all.len().max(1) as u32;
            if (mean < 128) == dark {
                return Some(Instant::now());
            }
        }
        None
    };
    // From a bright place on.
    turned(s.0.desk(), true, &mut glance);
    turned(s.0.desk(), false, &mut glance);
    for i in 0..TIMES * 2 {
        let dark = i % 2 == 0;
        let Some(shown) = turned(s.0.desk(), dark, &mut glance) else { break };
        // Every other time the whole window is read once, for comparison.
        if dark && i % 4 == 0 {
            while shown.elapsed() < Duration::from_millis(600) {
                if s.0.desk().tree(id, 4_000).unwrap().nodes.iter().any(is) {
                    read.push(since(shown));
                    break;
                }
            }
            continue;
        }
        while shown.elapsed() < Duration::from_millis(600) {
            let began = Instant::now();
            let all = s.0.desk().under(id, x, y, "").unwrap();
            cost.push(since(began));
            match all {
                None => mute += 1,
                Some(all) if all.iter().any(is) == dark => {
                    let told = if dark { &mut came } else { &mut left };
                    told.push(since(shown));
                    break;
                }
                Some(_) => {}
            }
        }
    }
    println!("\nPOINT {kind}, {}: {}; {}", std::env::consts::OS, ms(&mut cost, "asking what lies at a point took"), ms(&mut came, "a new control was told after"));
    println!("POINT {kind}, {}: {}; {}; {}; {mute} times it could not tell", std::env::consts::OS, ms(&mut left, "one that has gone was no longer told after"), ms(&mut read, "a whole read told of a new one after"), ms(&mut glance, "a glance at the picture took"));
    if started.is_none() {
        let _ = s.0.desk().window(id, meccha_desk::WindowDo::Close);
        // The next one looks for a window of the same title.
        let end = Instant::now() + Duration::from_secs(20);
        while s.0.desk().windows().unwrap().iter().any(|w| w.id == id) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    assert!(came.len() > TIMES / 4, "{kind}: what lies at the point is hardly ever told");
}

#[test]
fn a_young_control_in_a_plain_program() {
    if !asked() || cfg!(target_os = "macos") {
        return;
    }
    young("plain", |_| {
        if cfg!(windows) {
            run("powershell", &["-NoProfile", "-STA", "-ExecutionPolicy", "Bypass", "-File", &file("young.ps1")].map(String::from))
        } else {
            run("python3", &[file("young.py")])
        }
    });
}

#[test]
fn a_young_control_in_a_browser() {
    let Some((program, args)) = browser("young.html").filter(|_| asked() && !cfg!(target_os = "macos")) else { return };
    young("Chromium", |desk| {
        if cfg!(target_os = "linux") {
            // There it names its controls only when Meccha opens it.
            desk.open(&program, &args).unwrap();
            return None;
        }
        run(&program, &args)
    });
}
