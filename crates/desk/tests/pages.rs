//! A long article and a full page of a shop in a browser: what is in view is
//! told whole, of what is below it how much there is and how to get it.

mod common;

use common::*;
use serde_json::json;
use std::time::{Duration, Instant};

const PAGE: &str = "Desk page";

/// Which of them are seen whole, by the page itself.
fn truth(s: &mut Session) -> (u32, u32) {
    let title = window(s.0.desk(), PAGE).title;
    let mut n = title[PAGE.len()..].split(' ').filter_map(|w| w.parse().ok());
    (n.next().unwrap_or(0), n.next().unwrap_or(0))
}

/// What a line of the answer says of one of them.
fn lacks(text: &str, kind: &str, n: u32) -> Vec<String> {
    let want: Vec<String> = if kind == "shop" { vec![format!("Product {n} of a shop, with a name of some length"), format!("Price of {n}: {n}.99"), format!("Rated by {} people as {n}", n * 7)] } else { vec![format!("P{n} begins. "), format!("P{n} ends.")] };
    let whole = |w: &String| text.lines().any(|l| l.contains(w.as_str()) && !l.contains('…') && (kind == "shop" || l.contains(&format!("P{n} begins. ")) && l.contains(&format!("P{n} ends."))));
    want.into_iter().filter(|w| !whole(w)).collect()
}

#[test]
fn what_is_in_view_of_a_page_is_told_whole() {
    if !asked() {
        return;
    }
    let mut wrong = Vec::new();
    for kind in ["article", "shop"] {
        let mut s = hands();
        let Some((program, mut args)) = browser("page.html") else { return };
        args[0].push_str(&format!("#{kind}"));
        args.iter_mut().filter(|a| a.starts_with("--window-size")).for_each(|a| *a = "--window-size=1000,680".into());
        // Only what Meccha opens names its controls there.
        let app = if cfg!(target_os = "linux") {
            s.0.desk().open(&program, &args).unwrap();
            None
        } else {
            run(&program, &args)
        };
        window(s.0.desk(), PAGE);
        let end = Instant::now() + Duration::from_secs(40);
        let mut text = String::new();
        while Instant::now() < end {
            text = s.call(json!({"action": "state", "window": PAGE})).text;
            for _ in 0..12 {
                let nap = s.0.tick();
                std::thread::sleep(nap.unwrap_or_default().min(Duration::from_millis(80)));
            }
            if truth(&mut s).1 > 0 && text.contains(if kind == "shop" { "Product 1 " } else { "P1 begins" }) && !text.contains("being read") {
                break;
            }
        }
        for at in ["top", "further down"] {
            let (from, to) = truth(&mut s);
            let missing: Vec<String> = (from..=to).flat_map(|n| lacks(&text, kind, n)).collect();
            println!("PAGE {kind}, {}, {at}: {} characters in {} lines; {from} to {to} are in view, of these {} texts are not told whole: {:?}", std::env::consts::OS, text.chars().count(), text.lines().count(), missing.len(), missing.iter().take(3).collect::<Vec<_>>());
            println!("PAGE   it ends: {}", text.lines().rev().take(3).collect::<Vec<_>>().join(" / "));
            if !missing.is_empty() || to == 0 {
                wrong.push(format!("{kind}, {at}: {} texts in view are not told whole", missing.len()));
            }
            if !text.contains("texts are out of view: find looks through them, scroll shows them") {
                wrong.push(format!("{kind}, {at}: it does not say how much is out of view"));
            }
            if at == "top" {
                s.call(json!({"action": "scroll", "direction": "down", "amount": 10, "window": PAGE}));
                std::thread::sleep(Duration::from_millis(800));
                text = s.call(json!({"action": "state", "window": PAGE})).text;
                if truth(&mut s).0 == from {
                    println!("PAGE   it was not scrolled");
                }
            }
        }
        // One far below, all of it.
        let (q, want) = if kind == "shop" { ("Rated by 1330 people", "Rated by 1330 people as 190") } else { ("P195 begins", "P195 ends.") };
        let told = s.call(json!({"action": "find", "query": q, "window": PAGE})).text;
        println!("PAGE {kind}: find {q}: {} characters", told.chars().count());
        if !told.contains(want) || told.contains('…') {
            wrong.push(format!("{kind}: find does not tell all of what is far below: {told}"));
        }
        if app.is_none() {
            let id = window(s.0.desk(), PAGE).id;
            let _ = s.0.desk().window(id, meccha_desk::WindowDo::Close);
        }
        drop(app);
        let end = Instant::now() + Duration::from_secs(10);
        while s.0.desk().windows().unwrap().iter().any(|w| w.title.starts_with(PAGE)) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
