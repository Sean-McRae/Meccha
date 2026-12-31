//! Pages that go on by themselves, worked with in a real browser.

use super::tests::Agent;
use serde_json::{json, Value};
use std::time::Duration;

/// One color for everything, as many such games have. `n` counts what was
/// jumped over, `best` over all rounds; a hit ends the round, space begins one.
/// `clock` is the game's own time: where the page draws less than 20 pictures a
/// second it goes slower, as in many games. `did` tells what happened when.
/// `slow`: so many milliseconds more for every picture.
const RUNNER: &str = "<h1>Press Space to start</h1><canvas id=c width=600 height=150></canvas><script>\
let on=0,y=0,v=0,x=[],n=0,best=0,rounds=0,keys=0,last=0,clock=0,drew=0,slow=0,did=[];const g=c.getContext('2d');\
const note=w=>did.push(clock.toFixed(2)+' s '+w+', picture '+drew+' at '+(performance.now()/1000).toFixed(2));\
onkeydown=e=>{if(e.code!='Space')return;e.preventDefault();if(e.repeat)return;keys++;const next=x.find(a=>a+18>40);note('key'+(on?', the next in '+(((next??999)-70)/330).toFixed(2)+(y?', in the air':''):' begins')+' ('+Math.round(performance.now()-e.timeStamp)+' ms on its way)');\
if(!on){on=1;rounds++;n=0;x=[620];y=v=0}else if(!y)v=560};\
(function f(t){const d=Math.min(.05,(t-last)/1000||0);if(on&&t-last>100)note('no picture for '+Math.round(t-last)+' ms');last=t;drew++;if(on){clock+=d;v-=2000*d;y=Math.max(0,y+v*d);if(!y)v=0;x=x.map(a=>a-330*d);if(x[0]<-20){x.shift();n++;note('one passed');best=Math.max(best,n)}\
if(!x.length||x[x.length-1]<250)x.push(620);if(x.some(a=>a<70&&a+18>40)&&y<34){on=0;note('hit')}}\
g.fillStyle='#fff';g.fillRect(0,0,600,150);g.fillStyle='#535353';g.fillRect(0,130,600,2);g.fillRect(40,86-y,30,34);g.fillRect(on&&t%200<100?42:58,120-y,8,8);x.forEach(a=>g.fillRect(a,94,18,34));\
slow?setTimeout(()=>requestAnimationFrame(f),slow):requestAnimationFrame(f)})(0)</script>";

async fn number(a: &Agent, what: &str) -> f64 {
    value(a, what).await.parse().unwrap()
}

/// Let the game go on for so many seconds of its own time, or to the end of
/// the round; the agent looks at its order now and then. What happened.
async fn goes_on(a: &Agent, seconds: f64) -> String {
    let until = number(a, "clock").await + seconds;
    let from = std::time::Instant::now();
    let mut told = String::new();
    while number(a, "on").await == 1.0 && number(a, "clock").await < until && from.elapsed() < Duration::from_secs(45) {
        told = a.call("play", json!({"look": 1})).await.output;
    }
    println!("{}\nthe page: {}", told.lines().filter(|l| ["Seen", "Done", "Speed", "A picture was read", "The last acts", "Rounds"].iter().any(|w| l.starts_with(w))).collect::<Vec<_>>().join("\n"), value(a, "did.join(' | ')").await);
    told
}

/// The same, while nobody asks anything of the order.
async fn waits(a: &Agent, seconds: f64) {
    let (until, from) = (number(a, "clock").await + seconds, std::time::Instant::now());
    while number(a, "on").await == 1.0 && number(a, "clock").await < until && from.elapsed() < Duration::from_secs(25) {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// The one call in an answer that is ready to be sent.
fn ready(out: &str) -> Value {
    let line = out.lines().rev().find(|l| l.contains("{\"action\":\"play\"")).unwrap_or_else(|| panic!("no call in: {out}"));
    let from = line.find("{\"action\":\"play\"").unwrap();
    serde_json::Deserializer::from_str(&line[from..]).into_iter::<Value>().next().unwrap().unwrap()
}

/// What the page itself has there.
async fn value(a: &Agent, what: &str) -> String {
    let r = a.call("evaluate", json!({"code": format!("'<<' + ({what}) + '>>'")})).await;
    r.output.split_once("<<").and_then(|(_, r)| r.split_once(">>")).unwrap_or_else(|| panic!("{what}: {}", r.output)).0.to_string()
}

async fn send(a: &Agent, call: &Value) -> String {
    let from = std::time::Instant::now();
    let r = a.hub.call(&a.me, call).await;
    println!("--- {call} ({} ms){}\n{}", from.elapsed().as_millis(), if r.is_error { " FAILED" } else { "" }, r.output);
    assert!(!r.is_error, "{call}: {}", r.output);
    r.output
}

// From the first look to a round that lasts, each step the ready call of the
// answer before: open it, press the key it names, send the order as it stands.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_that_moves_says_how_to_begin() {
    let Some(a) = Agent::on(&[("/", RUNNER)]).await else { return };
    let first = send(&a, &json!({"action": "navigate", "url": format!("{}/", a.base)})).await;
    assert!(first.contains("nothing moves yet"), "{first}");
    let tried = send(&a, &ready(&first)).await;
    assert!(tried.contains("What moved:"), "{tried}");
    let mut order = ready(&tried);
    assert_eq!((&order["start"], &order["keys"]), (&json!("space"), &json!("space")));
    order["look"] = json!(0.5);
    assert!(order.get("again").is_none(), "to begin again by itself is the agent's word");
    let mut told = send(&a, &order).await;
    // A picture that comes very late on a busy machine may end a round: then
    // the next one is one word.
    for _ in 0..3 {
        told += &goes_on(&a, 4.5).await;
        if number(&a, "best").await >= 2.0 {
            break;
        }
        told = send(&a, &json!({"action": "play", "start": "space", "look": 0.5})).await;
    }
    assert!(number(&a, "best").await >= 2.0, "{told}");
    // Once for each that comes, and never at what does not.
    assert!(value(&a, "keys").await.parse::<u32>().is_ok_and(|n| n < 40), "{told}");
    // It can be looked at and made better while it runs, or it says why it is over.
    let r = a.call("play", json!({})).await;
    assert!(r.output.contains("Seen:") && r.image_path.is_some(), "{}", r.output);
    a.stop().await;
}

// An order the agent writes: it is followed while others look, ends when the
// agent does something else, and tells of its last moments.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_order_runs_while_the_agent_thinks_and_ends_with_it() {
    let Some(a) = Agent::on(&[("/", RUNNER), ("/other", "<p>Elsewhere</p>")]).await else { return };
    a.call("navigate", json!({"url": format!("{}/", a.base)})).await;
    let at = value(&a, "[Math.round(c.getBoundingClientRect().x), Math.round(c.getBoundingClientRect().y)].join()").await;
    let (x, y) = at.split_once(',').map(|(x, y)| (x.parse::<i32>().unwrap(), y.parse::<i32>().unwrap())).unwrap();
    let order = json!({"action": "play", "order": "jump over what comes", "start": "space", "see": {"rock*": "#535353"}, "region": [x + 74, y + 60, 526, 66], "keys": "space", "sudden": true, "seconds": 90,
        "code": format!("const me = {{x: {}, y: {}, w: 30, h: 40}}; const n = first(rock, me); if (due(n)) press('space')", x + 55, y + 107)});
    let told = send(&a, &order).await;
    assert!(told.contains("runs,") && told.contains("Speed:") && told.contains("after it was drawn, as the browser tells"), "{told}");
    // Nobody asks anything of it; the page is looked at meanwhile.
    waits(&a, 2.2).await;
    let before = value(&a, "n").await;
    let seen = a.call("state", json!({})).await;
    assert!(!seen.is_error && !seen.output.contains("has ended"), "{}", seen.output);
    for _ in 0..3 {
        waits(&a, 4.6).await;
        if number(&a, "best").await >= 3.0 {
            break;
        }
        send(&a, &json!({"action": "play", "start": "space", "look": 0.1})).await;
    }
    let did = value(&a, "did.join(' | ')").await;
    println!("jumped over {before} at first\nthe page: {did}");
    assert!(number(&a, "best").await >= 3.0, "{did}");
    // New lines take over while it goes on.
    let mut next = order.clone();
    next.as_object_mut().unwrap().remove("start");
    let took = send(&a, &next).await;
    assert!(took.contains("It took over from"), "{took}");
    // Something else is done: every key is let go and it is said.
    let gone = a.call("navigate", json!({"url": format!("{}/other", a.base)})).await;
    assert!(gone.output.contains("Your order") && gone.output.contains("you went on to something else"), "{}", gone.output);
    let last = a.call("play", json!({})).await;
    assert!(last.output.contains("The sheet shows its last moments"), "{}", last.output);
    a.stop().await;
}

// Many games go slower where the machine does. The ready order was made while
// the page drew quickly; what comes at less than half that speed comes still.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_game_that_slows_down_is_still_played() {
    let Some(a) = Agent::on(&[("/", RUNNER)]).await else { return };
    let first = send(&a, &json!({"action": "navigate", "url": format!("{}/", a.base)})).await;
    let mut order = ready(&send(&a, &ready(&first)).await);
    order["look"] = json!(0.5);
    value(&a, "slow = 110").await;
    let mut told = String::new();
    for _ in 0..3 {
        told = send(&a, &order).await + &goes_on(&a, 3.4).await;
        if number(&a, "best").await >= 1.0 {
            break;
        }
    }
    assert!(number(&a, "best").await >= 1.0, "{told}");
    a.stop().await;
}

// A round that ends is told while the agent does nothing, and goes to its inbox.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_end_of_a_round_reaches_the_agent_at_once() {
    let Some(mut a) = Agent::on(&[("/", RUNNER)]).await else { return };
    // An inbox of its own: the other tests share one.
    let session = "round-over";
    a.me = crate::tools::browser::Client::for_session(session);
    a.call("navigate", json!({"url": format!("{}/", a.base)})).await;
    // It only looks on: the first thing that comes ends the round.
    let order = json!({"action": "play", "order": "look on", "start": "space", "see": {"rock*": "#535353"}, "keys": "space", "sudden": true, "code": "log", "look": 0.2});
    let told = send(&a, &order).await;
    assert!(told.contains(" runs,"), "{told}");
    let from = std::time::Instant::now();
    while !crate::tools::registry::urgent(session) && from.elapsed() < Duration::from_secs(12) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    println!("told {:.1} s after the order began", from.elapsed().as_secs_f64());
    let news = crate::tools::registry::take_notices(session).join("\n");
    assert!(news.contains("The order \"look on\" in the page tells: all that moved stands still"), "{news}");
    let r = a.call("play", json!({})).await;
    assert!(r.output.contains("The sheet shows the last moments of the round") && r.image_path.is_some(), "{}", r.output);
    a.stop().await;
}

// Whether a control may be pressed is a decision, and never the hands'.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_order_presses_no_control() {
    let page = "<canvas id=c width=400 height=100></canvas><p><button id=b onclick='sent=1'>Send it</button></p><script>window.sent=0;let x=0;const g=c.getContext('2d');onkeydown=()=>{};\
        (function f(){x=(x+3)%400;g.fillStyle='#fff';g.fillRect(0,0,400,100);g.fillStyle='#c00';g.fillRect(x,40,20,20);requestAnimationFrame(f)})()</script>";
    let Some(a) = Agent::on(&[("/", page)]).await else { return };
    a.call("navigate", json!({"url": format!("{}/", a.base)})).await;
    value(&a, "b.focus()").await;
    let keys = json!({"order": "press", "see": {"box": "#cc0000"}, "keys": "space", "code": "press('space')", "look": 0.5});
    let r = a.call("play", keys.clone()).await;
    assert!(r.is_error && r.output.contains("Send it"), "{}", r.output);
    let at = value(&a, "Math.round(b.getBoundingClientRect().x + 8) + ', ' + Math.round(b.getBoundingClientRect().y + 8)").await;
    let clicks = json!({"order": "click", "see": {"box": "#cc0000"}, "clicks": true, "code": format!("click({})", at), "look": 1});
    value(&a, "b.blur()").await;
    // The ring around it goes with the next picture, on a busy machine late:
    // the button changes under the click, and that is a reason of its own.
    let mut r = a.call("play", clicks.clone()).await;
    for _ in 0..20 {
        assert_eq!(value(&a, "sent").await, "0");
        if !r.output.contains("came up only now") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
        r = a.call("play", clicks.clone()).await;
    }
    assert!(r.output.contains("would have pressed") && r.output.contains("Send it"), "{}", r.output);
    // It takes the keyboard while an order runs.
    let r = a.call("play", json!({"order": "press", "see": {"box": "#cc0000"}, "keys": "space", "code": "if (t > 0.6) press('space')", "look": 0.1})).await;
    assert!(!r.is_error, "{}", r.output);
    value(&a, "b.focus()").await;
    tokio::time::sleep(Duration::from_millis(1_200)).await;
    let r = a.call("play", json!({})).await;
    assert!(r.output.contains("Send it"), "{}", r.output);
    assert_eq!(value(&a, "sent").await, "0");
    a.stop().await;
}

// No game: a chart that goes on, without keys and without a canvas.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_live_chart_says_that_it_goes_on() {
    let chart = "<h1>Load of the pumps</h1><p id=v>0</p><svg width=600 height=200 style='background:#fff'><rect id=b y=60 width=30 height=80 fill='#1060c0'></rect></svg>\
        <script>let x=0,last=0,gap=0;setInterval(()=>{const t=performance.now();if(last)gap=Math.max(gap,t-last);last=t;x=(x+5)%560;b.setAttribute('x',x);v.textContent=x},30)</script>";
    let Some(a) = Agent::on(&[("/", chart), ("/still", "<p>Nothing here</p>")]).await else { return };
    let mut r = String::new();
    for _ in 0..4 {
        r = send(&a, &json!({"action": "navigate", "url": format!("{}/", a.base)})).await;
        let gap = number(&a, "gap").await;
        println!("the longest the chart itself stood still: {gap:.0} ms");
        // A page that nobody lets draw for longer than this is at rest.
        if r.contains("It goes on by itself") || gap < 120.0 {
            break;
        }
    }
    assert!(r.contains("It goes on by itself") && r.contains("right"), "{r}");
    let film = send(&a, &ready(&r)).await;
    assert!(film.contains("pictures:"), "{film}");
    let r = send(&a, &json!({"action": "navigate", "url": format!("{}/still", a.base)})).await;
    assert!(!r.contains("by itself") && !r.contains("\"play\""), "{r}");
    a.stop().await;
}
