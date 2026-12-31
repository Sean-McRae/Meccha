//! Three real games on the web that anyone may play without an account, on a
//! trial that decides nothing. Each page is opened once in a run, and only on
//! a branch made for it (`.github/workflows/desk.yml`): they are other
//! people's servers.

mod common;

use common::*;
use meccha_desk::hands::Reply;
use meccha_desk::Picture;
use serde_json::{json, Value};
use std::time::Duration;

/// Chrome's own runner, a bird between pipes, and 2048.
const GAMES: [(&str, &str, &str); 3] = [
    ("runner", "https://wayou.github.io/t-rex-runner/", "t-rex runner"),
    ("bird", "https://ellisonleao.github.io/clumsy-bird/", "Clumsy Bird"),
    ("tiles", "https://ovolve.github.io/2048-AI/", "2048"),
];

/// The orders a model gives that has seen one picture of each: where things
/// are in it, and what color they have.
fn order_for(name: &str) -> Value {
    if name == "runner" {
        // The ground has the color of all the rest: the region ends above it.
        json!({"action": "play", "order": "jump over what comes", "start": "space", "region": [30, 200, 900, 156], "see": {"me": [41, 304, 62, 50], "block*": "#535353"}, "keys": "up", "seconds": 60,
            "code": "const b = first(block.filter(b => b.left > me.left + me.w), me); if (b && b.in < 0.12) press('up')"})
    } else {
        // The dark edge of the lower pipe says where the gap ends.
        json!({"action": "play", "order": "fly through the gaps", "start": "space", "region": [0, 78, 942, 522], "see": {"me": "#ffee2c", "pipe*": "#53821e"}, "keys": "space", "seconds": 60,
            "code": "const low = pipe.filter(p => p.top + p.h > 560 && p.x > me.left - 30).sort((a, b) => a.x - b.x)[0]; const deep = low ? low.top - 100 : 340; if (me.y + me.vy * 0.05 > deep && t - (state.at ?? -1) > 0.15) { state.at = t; press('space') }"})
    }
}

/// Two tries of 40 seconds each, a look every five.
fn plays(name: &str, on: &dyn Fn(Value) -> Reply) {
    for go in 1..=2 {
        let r = on(order_for(name));
        println!("REAL {name}, try {go}: {}", r.text.lines().next().unwrap_or(""));
        for look in 1..=8 {
            std::thread::sleep(Duration::from_secs(5));
            let r = on(json!({"action": "play"}));
            keep(&format!("{name}-{go}-{look}"), &r);
            if r.error || r.text.contains(" ended after ") {
                println!("REAL {name}, try {go}: {}", r.text.lines().next().unwrap_or(""));
                break;
            }
        }
        on(json!({"action": "play", "stop": true}));
        keep(&format!("{name}-{go}-end"), &on(json!({"action": "screenshot"})));
        std::thread::sleep(Duration::from_secs(2));
    }
}

/// What the model was shown, kept for the person who reads the run.
fn keep(name: &str, r: &Reply) {
    if let (Some(dir), Some(p)) = (std::env::var_os("MECCHA_DESK_PICTURES"), &r.shown.picture) {
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(std::path::Path::new(&dir).join(format!("{name}.png")), p.png().unwrap());
    }
}

fn opened(name: &str, address: &str, title: &str) -> (Option<App>, Reply) {
    let (program, mut args) = browser(address).unwrap();
    args[0] = format!("--app={address}");
    for a in args.iter_mut().filter(|a| a.starts_with("--user-data-dir=") || a.starts_with("--window-size=")) {
        if a.starts_with("--window-size=") { *a = "--window-size=940,760".into() } else { a.push_str(name) }
    }
    args.push("--mute-audio".into());
    let app = if cfg!(target_os = "linux") {
        call("model", json!({"action": "open", "name": program, "args": args}));
        None
    } else {
        run(&program, &args)
    };
    let r = call("model", json!({"action": "wait", "window": title, "seconds": 60}));
    (app, r)
}

/// The board as a model reads it: the number on each square, 0 for none.
fn board(p: &Picture) -> Option<[[u32; 4]; 4]> {
    let at = |x: usize, y: usize| <[u8; 3]>::try_from(&p.rgb[(y * p.w as usize + x) * 3..][..3]).unwrap();
    let near = |a: [u8; 3], b: [u8; 3]| a.iter().zip(b).all(|(a, b)| a.abs_diff(b) < 5);
    let frame = [0xbb, 0xad, 0xa0];
    let (w, h) = (p.w as usize, p.h as usize);
    // Its ground shows between the squares: whole lines of it.
    let down: Vec<usize> = (0..h).filter(|y| (0..w).filter(|x| near(at(*x, *y), frame)).count() > 300).collect();
    let top = *down.first()?;
    let line: Vec<usize> = (0..w).filter(|x| near(at(*x, top + 7), frame)).collect();
    let (left, wide) = (*line.first()?, line.last()? - line.first()? + 1);
    let colors = [(0, [0xcd, 0xc1, 0xb4]), (2, [0xee, 0xe4, 0xda]), (4, [0xed, 0xe0, 0xc8]), (8, [0xf2, 0xb1, 0x79]), (16, [0xf5, 0x95, 0x63]), (32, [0xf6, 0x7c, 0x5f]), (64, [0xf6, 0x5e, 0x3b]), (128, [0xed, 0xcf, 0x72]), (256, [0xed, 0xcc, 0x61]), (512, [0xed, 0xc8, 0x50])];
    let mut all = [[0; 4]; 4];
    for (r, row) in all.iter_mut().enumerate() {
        for (c, n) in row.iter_mut().enumerate() {
            // A corner of the square: the number stands in its middle.
            let place = |i: usize| (wide as f64 * (15.0 + 121.25 * i as f64 + 12.0) / 500.0) as usize;
            let (x, y) = (left + place(c), top + place(r));
            if x >= w || y >= h {
                return None;
            }
            let is = at(x, y);
            let far = |c: [u8; 3]| c.iter().zip(is).map(|(a, b)| a.abs_diff(b) as u32).sum::<u32>();
            let best = colors.iter().min_by_key(|c| far(c.1))?;
            if far(best.1) > 24 {
                return None;
            }
            *n = best.0;
        }
    }
    Some(all)
}

/// The board after a move: 0 left, 1 up, 2 right, 3 down.
fn moved(b: &[[u32; 4]; 4], way: usize) -> [[u32; 4]; 4] {
    let mut out = [[0; 4]; 4];
    for i in 0..4 {
        let place = |k: usize| match way { 0 => (i, k), 1 => (k, i), 2 => (i, 3 - k), _ => (3 - k, i) };
        let mut line: Vec<u32> = (0..4).map(|k| b[place(k).0][place(k).1]).filter(|n| *n > 0).collect();
        let mut k = 0;
        while k + 1 < line.len() {
            if line[k] == line[k + 1] {
                line[k] *= 2;
                line.remove(k + 1);
            }
            k += 1;
        }
        for (k, n) in line.into_iter().enumerate() {
            out[place(k).0][place(k).1] = n;
        }
    }
    out
}

/// How good a board is some moves on, the worst new tile taken for sure.
fn worth(b: &[[u32; 4]; 4], deep: usize) -> f64 {
    let free = b.iter().flatten().filter(|n| **n == 0).count() as f64;
    // The large ones along a snake from one corner.
    let snake: f64 = (0..16).map(|i| {
        let (r, c) = (i / 4, if i / 4 % 2 == 0 { i % 4 } else { 3 - i % 4 });
        b[r][c] as f64 * 0.5f64.powi(i as i32)
    }).sum();
    if deep == 0 {
        return snake * 4.0 + free * 8.0;
    }
    let after: Vec<_> = (0..4).map(|w| moved(b, w)).filter(|n| n != b).collect();
    after.iter().map(|n| {
        (0..16).filter(|i| n[i / 4][i % 4] == 0).map(|i| {
            let mut m = *n;
            m[i / 4][i % 4] = 2;
            worth(&m, deep - 1)
        }).fold(f64::INFINITY, f64::min)
    }).fold(-1000.0, f64::max)
}

/// 2048 waits for whoever plays: look, judge, one move, and look again.
fn slides(on: &dyn Fn(Value) -> Reply) -> String {
    let (mut moves, mut looks, mut b) = (0, 0, [[0; 4]; 4]);
    let mut r = on(json!({"action": "screenshot"}));
    while moves < 60 {
        let mut seen = r.shown.picture.as_ref().and_then(board);
        // The new tile still comes up in the picture of an act.
        for _ in 0..3 {
            if seen.is_none() || seen == Some(b) {
                looks += 1;
                std::thread::sleep(Duration::from_millis(200));
                r = on(json!({"action": "screenshot"}));
                seen = r.shown.picture.as_ref().and_then(board);
            }
        }
        let Some(now) = seen else { return format!("the board could not be read after {moves} moves") };
        b = now;
        let ways = (0..4).filter(|w| moved(&b, *w) != b);
        let Some(way) = ways.max_by(|x, y| worth(&moved(&b, *x), 1).total_cmp(&worth(&moved(&b, *y), 1))) else { break };
        let key = ["left", "up", "right", "down"][way];
        r = on(json!({"action": "key", "keys": key}));
        if r.error {
            return format!("after {moves} moves: {}", r.text);
        }
        moves += 1;
    }
    keep("tiles-end", &on(json!({"action": "screenshot"})));
    format!("{moves} moves, the largest tile {}, {looks} looks beside the pictures the acts brought", b.iter().flatten().max().unwrap())
}

#[test]
fn three_real_games() {
    if !asked() || std::env::var_os("MECCHA_DESK_WEB").is_none() {
        return;
    }
    for (name, address, title) in GAMES {
        println!("\n=================== {name}");
        let (app, r) = opened(name, address, title);
        if r.error {
            println!("REAL {name}: not there: {}", r.text);
            continue;
        }
        std::thread::sleep(Duration::from_secs(4));
        let on = |v: Value| {
            let mut v = v;
            v["window"] = json!(title);
            call("model", v)
        };
        keep(&format!("{name}-1"), &on(json!({"action": "screenshot"})));
        if name == "tiles" {
            println!("REAL tiles: {}", slides(&on));
        } else {
            plays(name, &on);
        }
        on(json!({"action": "window", "do": "close"}));
        drop(app);
        std::thread::sleep(Duration::from_secs(1));
    }
}
