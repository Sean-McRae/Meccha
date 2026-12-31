//! The eye on the whole desktop, on a real one: how soon a notice is known,
//! how short a flash may be and still be seen, that a covered window is
//! looked at, and what watching costs while nothing happens.

mod common;

use common::*;
use meccha_desk::Rect;
use serde_json::json;
use std::io::Write as _;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs_f64() * 1_000.0
}

/// The program that does what a file says.
struct Doer {
    _app: App,
    order: String,
}

impl Doer {
    fn new() -> Option<Doer> {
        let order = std::env::temp_dir().join(format!("desk-eye-{}.txt", std::process::id())).to_string_lossy().into_owned();
        std::fs::write(&order, "").ok()?;
        let _ = std::fs::remove_file(format!("{order}.log"));
        let app = if cfg!(windows) {
            run("powershell", &["-NoProfile", "-STA", "-ExecutionPolicy", "Bypass", "-File", &file("eye.ps1"), &order].map(String::from))
        } else {
            run("python3", &[file("eye.py"), order.clone()])
        };
        Some(Doer { _app: app?, order })
    }

    /// Have it done, and when it was.
    fn says(&self, line: &str, note: &str) -> f64 {
        let before = self.notes().len();
        writeln!(std::fs::OpenOptions::new().append(true).open(&self.order).unwrap(), "{line}").unwrap();
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(l) = self.notes().into_iter().skip(before).find(|l| l.starts_with(note)) {
                return l.rsplit(' ').next().unwrap().parse().unwrap();
            }
            assert!(Instant::now() < end, "it never did: {line}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn notes(&self) -> Vec<String> {
        let all = std::fs::read_to_string(format!("{}.log", self.order)).unwrap_or_default();
        // The last line may be half written.
        all.rsplit_once('\n').map(|(all, _)| all.lines().map(String::from).collect()).unwrap_or_default()
    }
}

/// How long this program has kept a processor busy, in seconds.
fn busy() -> f64 {
    let pid = std::process::id().to_string();
    let said = |program: &str, args: &[&str]| String::from_utf8_lossy(&std::process::Command::new(program).args(args).output().unwrap().stdout).trim().to_string();
    if cfg!(windows) {
        return said("powershell", &["-NoProfile", "-Command", &format!("(Get-Process -Id {pid}).TotalProcessorTime.TotalMilliseconds.ToString('0')")]).parse::<f64>().unwrap() / 1_000.0;
    }
    let stat = std::fs::read_to_string("/proc/self/stat").unwrap();
    // In hundredths, after the name in brackets.
    let all: Vec<f64> = stat.rsplit(')').next().unwrap().split_whitespace().filter_map(|n| n.parse().ok()).collect();
    (all[10] + all[11]) / 100.0
}

/// Every [x,y,w,h] in a text.
fn places(text: &str) -> Vec<Rect> {
    let four = |s: &str| {
        let n: Vec<i32> = s.split(']').next()?.split(',').filter_map(|n| n.trim().parse().ok()).collect();
        (n.len() == 4).then(|| Rect::new(n[0], n[1], n[2], n[3]))
    };
    text.split('[').skip(1).filter_map(four).collect()
}

#[test]
fn the_whole_desktop_is_watched() {
    if !asked() || cfg!(target_os = "macos") {
        return;
    }
    let system = std::env::consts::OS;
    let mut s = Session(hands().0.watching(Some(Box::new(|| meccha_desk::open(&backend())))));
    let doer = Doer::new().unwrap();
    window(s.0.desk(), "Desk eye");
    s.ok(json!({"action": "state", "window": "Desk eye"}));
    std::thread::sleep(Duration::from_secs(3));

    // What it costs while nothing happens.
    let (began, had) = (Instant::now(), busy());
    std::thread::sleep(Duration::from_secs(20));
    let share = (busy() - had) / began.elapsed().as_secs_f64() * 100.0;
    println!("\nEYE {system}: at rest it takes {share:.2} % of one core");

    // A notice while a wait goes on, and while the agent thinks.
    let mut soon = Vec::new();
    for i in 0..10 {
        let words = format!("Notice {i}");
        // It is there when the wait begins to look for the next one.
        let waits = std::thread::scope(|all| {
            let doing = all.spawn(|| {
                std::thread::sleep(Duration::from_millis(700));
                doer.says(&format!("toast {words}"), "toast")
            });
            let r = s.call(json!({"action": "wait", "screen": "all", "seconds": 6}));
            let known = now();
            assert!(!r.error, "{}", r.text);
            known - doing.join().unwrap()
        });
        soon.push(waits);
        std::thread::sleep(Duration::from_millis(400));
        writeln!(std::fs::OpenOptions::new().append(true).open(&doer.order).unwrap(), "gone").unwrap();
        std::thread::sleep(Duration::from_millis(1_800));
        s.call(json!({"action": "state", "window": "Desk eye"}));
    }
    soon.sort_by(f64::total_cmp);
    println!("EYE {system}: a wait had answered to a notice after {:.0} ms as a rule, at worst {:.0}, at best {:.0}", soon[5], soon[9], soon[0]);
    let words = "Dinner is ready";
    doer.says(&format!("toast {words}"), "toast");
    std::thread::sleep(Duration::from_millis(1_500));
    writeln!(std::fs::OpenOptions::new().append(true).open(&doer.order).unwrap(), "gone").unwrap();
    std::thread::sleep(Duration::from_millis(1_500));
    let r = s.ok(json!({"action": "state", "window": "Desk eye"}));
    let told = r.text.contains("Since the last answer:") && r.text.contains("came up");
    println!("EYE {system}: a notice that came and went while nobody asked: told {told}, with its words {}", r.text.contains(words));

    // Flashes, each in a place of its own.
    let mut seen = Vec::new();
    for (row, ms) in [20, 40, 60, 100, 200].into_iter().enumerate() {
        for i in 0..8 {
            doer.says(&format!("flash {} {ms}", row * 8 + i), "white");
            std::thread::sleep(Duration::from_millis(500));
        }
    }
    let r = s.ok(json!({"action": "watch", "since": 60, "window": "Desk eye"}));
    let found = places(&r.text);
    let at = window(s.0.desk(), "Desk eye").rect;
    // The board begins somewhere below the title: the lowest and rightmost
    // that was surely seen tells where.
    let notes = doer.notes();
    for (row, ms) in [20, 40, 60, 100, 200].into_iter().enumerate() {
        let mut lasted = Vec::new();
        let mut n = 0;
        for i in 0..8 {
            let cell = row as i32 * 8 + i;
            let when = |what: &str| notes.iter().find(|l| l.starts_with(&format!("{what} {cell} "))).and_then(|l| l.rsplit(' ').next()?.parse::<f64>().ok()).unwrap_or(0.0);
            lasted.push(when("white") - when("red"));
            let (x, y) = (at.x + 20 + i * 60, at.y + 20 + row as i32 * 60);
            n += found.iter().any(|f| !f.meet(&Rect::new(x, y, 34, 56)).empty() && f.w < 60 && f.h < 60) as i32;
        }
        lasted.sort_by(f64::total_cmp);
        println!("EYE {system}: a flash of {ms} ms (it lasted {:.0} to {:.0}) was seen {n} of 8 times", lasted[0], lasted[7]);
        seen.push(n);
    }

    // A window that this one covers in part or whole.
    let behind = doer.says("behind 0.9", "behind");
    let end = Instant::now() + Duration::from_secs(25);
    let mut after = None;
    while after.is_none() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(500));
        let r = s.call(json!({"action": "watch", "since": 30}));
        after = r.text.contains("\"Desk behind\": changed").then(|| now() - behind);
    }
    println!("EYE {system}: a change in a covered window was known after {after:.0?} ms");
    assert!(told, "a notice was not told");
    assert!(soon[5] < 400.0, "a notice is known late: {soon:?}");
    assert_eq!(seen[4], 8, "a flash of 200 ms was not seen");
    assert!(after.is_some(), "the covered window was not looked at");
    assert!(share < 4.0, "watching costs too much: {share} %");
}
