//! Pages that go on by themselves, worked with in a real browser.

use super::tests::Agent;
use serde_json::{json, Value};
use std::time::Duration;

/// One color for everything, as many such games have. `n` counts what was
/// jumped over, `best` over all rounds; a hit ends the round, space begins one.
const RUNNER: &str = "<h1>Press Space to start</h1><canvas id=c width=600 height=150></canvas><script>\
let on=0,y=0,v=0,x=[],n=0,best=0,rounds=0,keys=0,last=0,wait=0;const g=c.getContext('2d');\
onkeydown=e=>{if(e.code!='Space')return;e.preventDefault();if(e.repeat)return;keys++;if(!on){on=1;rounds++;n=0;x=[620];y=v=0}else if(!y)v=560};\
(function f(t){const d=Math.min(.05,(t-last)/1000||0);last=t;if(on){v-=2000*d;y=Math.max(0,y+v*d);if(!y)v=0;x=x.map(a=>a-330*d);if(x[0]<-20){x.shift();n++;best=Math.max(best,n)}\
if(!x.length||x[x.length-1]<250)x.push(620);if(x.some(a=>a<70&&a+18>40)&&y<34)on=0}\
g.fillStyle='#fff';g.fillRect(0,0,600,150);g.fillStyle='#535353';g.fillRect(0,130,600,2);g.fillRect(40,86-y,30,34);g.fillRect(on&&t%200<100?42:58,120-y,8,8);x.forEach(a=>g.fillRect(a,94,18,34));requestAnimationFrame(f)})(0)</script>";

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
    order["look"] = json!(6);
    assert!(order.get("again").is_none(), "to begin again by itself is the agent's word");
    let mut told = send(&a, &order).await;
    let mut best = 0;
    // On a machine with much else to do a round may be over soon: then the
    // answer comes at once and says so, and the next one is one word.
    for _ in 0..5 {
        best = value(&a, "best").await.parse::<u32>().unwrap();
        println!("jumped over {best} in the best round, the keys pressed: {}", value(&a, "keys").await);
        if best >= 2 {
            break;
        }
        told = send(&a, &json!({"action": "play", "start": "space", "look": 6})).await;
    }
    assert!(best >= 2, "best {best}: {told}");
    // Once for each that comes, and never at what does not.
    assert!(value(&a, "keys").await.parse::<u32>().is_ok_and(|n| n < 24), "{told}");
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
    let order = json!({"action": "play", "order": "jump over what comes", "start": "space", "see": {"rock*": "#535353"}, "region": [x + 74, y + 60, 526, 66], "keys": "space", "sudden": true,
        "code": format!("const me = {{x: {}, y: {}, w: 30, h: 40}}; const n = first(rock, me); if (n && n.in < 0.2) press('space')", x + 55, y + 107)});
    let told = send(&a, &order).await;
    assert!(told.contains("runs,") && told.contains("Speed:"), "{told}");
    // Nobody asks anything of it; the page is looked at meanwhile.
    tokio::time::sleep(Duration::from_secs(3)).await;
    let before = value(&a, "n").await;
    let seen = a.call("state", json!({})).await;
    assert!(!seen.is_error && !seen.output.contains("has ended"), "{}", seen.output);
    tokio::time::sleep(Duration::from_secs(3)).await;
    let (after, rounds) = (value(&a, "n").await, value(&a, "rounds").await);
    println!("jumped over {before} and then {after}, rounds {rounds}");
    assert!(value(&a, "best").await.parse::<u32>().unwrap() >= 3 && rounds.parse::<u32>().unwrap() <= 2, "{before} {after} {rounds}");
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
    let r = a.call("play", clicks).await;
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
        <script>let x=0;setInterval(()=>{x=(x+5)%560;b.setAttribute('x',x);v.textContent=x},30)</script>";
    let Some(a) = Agent::on(&[("/", chart), ("/still", "<p>Nothing here</p>")]).await else { return };
    let r = send(&a, &json!({"action": "navigate", "url": format!("{}/", a.base)})).await;
    assert!(r.contains("It goes on by itself") && r.contains("right"), "{r}");
    let film = send(&a, &ready(&r)).await;
    assert!(film.contains("pictures:"), "{film}");
    let r = send(&a, &json!({"action": "navigate", "url": format!("{}/still", a.base)})).await;
    assert!(!r.contains("by itself") && !r.contains("\"play\""), "{r}");
    a.stop().await;
}
