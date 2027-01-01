//! Two agents who play in one page at the same time, in a real browser.

use super::tests::Agent;
use crate::tools::browser::Client;
use serde_json::{json, Value};
use std::time::{Duration, Instant};

/// A game nobody wins alone: a door opens when both stand on their plates at
/// the same time, red with A and D, blue with the arrows. `both` counts how
/// long keys of both were down at once, `faked` what no real key did. They walk
/// so slowly that hands that are a tenth of a second late still stop on a plate.
const DOORS: &str = "<h1>Six doors</h1><canvas id=c width=600 height=200></canvas><script>\
const g=c.getContext('2d'),down=new Set(),red=[500,80,330,540,60,300],blue=[90,520,300,60,480,200];let r=300,b=300,n=0,on=0,both=0,faked=0,last=0,s=0;\
onkeydown=e=>{if(!e.isTrusted)faked++;if(e.code.startsWith('Arrow'))e.preventDefault();down.add(e.code)};onkeyup=e=>{if(!e.isTrusted)faked++;down.delete(e.code)};\
const go=(x,less,more,d)=>(x+600+((down.has(more)?80:0)-(down.has(less)?80:0))*d)%600;\
(function f(t){const d=Math.min(.05,(t-last)/1000||0);last=t;s+=d;r=go(r,'KeyA','KeyD',d);b=go(b,'ArrowLeft','ArrowRight',d);\
if((down.has('KeyA')||down.has('KeyD'))&&(down.has('ArrowLeft')||down.has('ArrowRight')))both+=d;\
if(n<6){on=Math.abs(r-red[n])<14&&Math.abs(b-blue[n])<14?on+d:0;if(on>.3){n++;on=0}}\
g.fillStyle='#fff';g.fillRect(0,0,600,200);g.fillStyle='#777';g.fillRect(s*60%560,96,40,6);const i=Math.min(n,5);\
g.fillStyle='#ff9900';g.fillRect(red[i]-10,72,20,8);g.fillStyle='#00aaaa';g.fillRect(blue[i]-10,172,20,8);\
g.fillStyle='#cc0000';g.fillRect(r-10,40,20,24);g.fillStyle='#0000cc';g.fillRect(b-10,140,20,24);requestAnimationFrame(f)})(0)</script>";

async fn value(a: &Agent, what: &str) -> String {
    let r = a.call("evaluate", json!({"code": format!("'<<' + ({what}) + '>>'")})).await;
    r.output.split_once("<<").and_then(|(_, r)| r.split_once(">>")).unwrap_or_else(|| panic!("{what}: {}", r.output)).0.to_string()
}

async fn number(a: &Agent, what: &str) -> f64 {
    value(a, what).await.parse().unwrap()
}

/// Until these keys are down. `when` is for the one who reads a failure, with
/// what the order of `a` says itself.
async fn down(a: &Agent, want: &str, when: &str) {
    let from = Instant::now();
    loop {
        let now = value(a, "[...down].sort().join(' ')").await;
        if now == want {
            return;
        }
        if from.elapsed() > Duration::from_secs(20) {
            panic!("{when}, down: {now}, not {want}\n{}", a.call("play", json!({})).await.output);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// The page, with a helper of the agent's in the same tab.
async fn two(session: &str) -> Option<(Agent, Client)> {
    let mut a = Agent::on(&[("/", DOORS)]).await?;
    a.me = Client::for_session(session);
    let r = a.call("navigate", json!({"url": format!("{}/", a.base)})).await;
    assert!(!r.is_error, "{}", r.output);
    // By the name of the agent whose tab it is.
    let helper = Client::for_session(&format!("{session}-sub-1-abcdef"));
    let there = json!({"action": "switch", "params": {"tab_id": "main"}});
    let r = a.hub.call(&helper, &there).await;
    assert!(!r.is_error, "{}", r.output);
    let r = a.hub.call(&helper, &json!({"action": "state"})).await;
    assert!(r.output.contains("Six doors"), "{}", r.output);
    let tabs = a.call("tabs", json!({})).await.output;
    assert_eq!(tabs.matches("tab_id").count(), 1, "no tab was opened for it: {tabs}");
    Some((a, helper))
}

async fn play(a: &Agent, who: &Client, order: Value) -> String {
    let r = a.hub.call(who, &json!({"action": "play", "params": order})).await;
    assert!(!r.is_error, "{}", r.output);
    r.output
}

fn walks(me: &str, plate: &str, less: &str, more: &str) -> Value {
    json!({"order": "stand on the plate of my color", "see": {"me": me, "plate": plate}, "keys": [less, more], "seconds": 120, "look": 0.2,
        "code": format!("follow(me, plate, '{less}', '{more}', 6)")})
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_agents_open_all_the_doors_of_one_page() {
    let Some((a, helper)) = two("doors").await else { return };
    play(&a, &a.me, walks("#cc0000", "#ff9900", "a", "d")).await;
    play(&a, &helper, walks("#0000cc", "#00aaaa", "left", "right")).await;
    let from = Instant::now();
    while number(&a, "n").await < 6.0 && from.elapsed() < Duration::from_secs(90) {
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let (doors, both, faked) = (number(&a, "n").await, number(&a, "both").await, number(&a, "faked").await);
    let told = [play(&a, &a.me, json!({})).await, play(&a, &helper, json!({})).await];
    println!("{doors} doors in {:.1} s, keys of both down for {both:.2} s\n{}\n---\n{}", from.elapsed().as_secs_f64(), told[0], told[1]);
    assert!(doors == 6.0 && faked == 0.0 && both > 0.2, "{doors} doors, {faked} faked, {both:.2} s of both");
    a.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn who_is_stopped_leaves_the_keys_of_the_other_down() {
    let Some((a, helper)) = two("stopped").await else { return };
    let holds = |see: &str, key: &str| json!({"order": "walk", "see": {"me": see}, "keys": [key], "seconds": 120, "look": 0.2, "code": format!("hold('{key}')")});
    play(&a, &a.me, holds("#cc0000", "a")).await;
    play(&a, &helper, holds("#0000cc", "right")).await;
    let had = number(&a, "both").await;
    let from = Instant::now();
    while number(&a, "both").await < had + 2.0 {
        assert!(from.elapsed() < Duration::from_secs(40), "not both at once: {}", value(&a, "[...down].join(' ')").await);
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    crate::pilot::order::let_go("stopped-sub-1-abcdef");
    down(&a, "KeyA", "the helper was stopped").await;
    // One that is done goes without its keys too.
    play(&a, &helper, holds("#0000cc", "right")).await;
    down(&a, "ArrowRight KeyA", "it plays again").await;
    a.hub.release(&helper.id).await;
    down(&a, "KeyA", "the helper is done").await;
    a.stop().await;
}
