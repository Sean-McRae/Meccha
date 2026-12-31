//! Three real games on the web that anyone may play without an account, on a
//! trial that decides nothing. Each page is opened once in a run, and only on
//! a branch made for it (`.github/workflows/desk.yml`): they are other
//! people's servers.

mod common;

use common::*;
use meccha_desk::hands::Reply;
use serde_json::{json, Value};
use std::time::Duration;

/// Chrome's own runner, a bird between pipes, and 2048.
const GAMES: [(&str, &str, &str); 3] = [
    ("runner", "https://wayou.github.io/t-rex-runner/", "t-rex runner"),
    ("bird", "https://ellisonleao.github.io/clumsy-bird/", "Clumsy Bird"),
    ("tiles", "https://gabrielecirulli.github.io/2048/", "2048"),
];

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
        for (n, keys) in ["space", "space", "up"].into_iter().enumerate() {
            on(json!({"action": "key", "keys": keys}));
            std::thread::sleep(Duration::from_millis(700));
            keep(&format!("{name}-{}", n + 2), &on(json!({"action": "screenshot"})));
        }
        on(json!({"action": "window", "do": "close"}));
        drop(app);
        std::thread::sleep(Duration::from_secs(1));
    }
}
