//! The person writes while something goes on: it ends where it is, the
//! answer says how far it came, and the agent decides how it goes on.

use super::tests::Agent;
use crate::browser::input::hands::Hands;
use crate::tools::browser::Client;
use serde_json::{json, Value};
use std::io::Write;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Asks the page past the tool, whose turn it is not.
async fn asks(a: &Agent, js: &str) -> Value {
    let inst = a.hub.state().instance().unwrap();
    let page = inst.page(&inst.focused_target().unwrap()).await.unwrap();
    page.evaluate(js).await.unwrap_or_default()
}

fn clock() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs_f64() * 1000.0
}

/// Calls, and the person writes once `when` holds in the page: the answer,
/// when they wrote, and how long it took from there, in ms.
async fn held(a: &Agent, action: &str, params: Value, when: &str) -> (String, f64, f64) {
    let words = a.hub.state().ext::<Hands>().asks(&a.me.id);
    let call = json!({"action": action, "params": params});
    let (reply, (at, wrote)) = tokio::join!(
        async {
            let r = a.hub.call(&a.me, &call).await;
            (r, Instant::now())
        },
        async {
            let until = Instant::now() + Duration::from_secs(20);
            while Instant::now() < until && asks(a, when).await != true {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            words.hold();
            (Instant::now(), clock())
        }
    );
    let (reply, ended) = reply;
    assert!(!reply.is_error, "it is no error: {}", reply.output);
    (reply.output, wrote, ended.saturating_duration_since(at).as_secs_f64() * 1000.0)
}

fn note(what: &str, mut all: Vec<f64>) {
    all.sort_by(f64::total_cmp);
    let _ = writeln!(std::io::stderr(), "held: {what}: typical {:.0} ms, worst {:.0} ms", all[all.len() / 2], all[all.len() - 1]);
}

/// A card that follows the mouse, on a page that takes its time for it.
const CARD: &str = "<style>*{user-select:none}</style><h1>Board</h1><button id=c style='position:absolute;left:20px;top:100px;width:120px;height:60px'>Card</button><button style='position:absolute;left:20px;top:400px'>Other</button>\
<script>let on=null;window.moves=0;window.ups=0;window.clicks=0;window.last=0;c.onmousedown=e=>{on=[e.clientX-c.offsetLeft,e.clientY-c.offsetTop]};\
addEventListener('mousemove',e=>{if(!on)return;moves++;last=performance.timeOrigin+performance.now();c.style.left=e.clientX-on[0]+'px';c.style.top=e.clientY-on[1]+'px';const t=performance.now();while(performance.now()-t<15);});\
addEventListener('mouseup',()=>{if(on)ups++;on=null});addEventListener('click',()=>clicks++)</script>";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_drag_stands_still_until_the_agent_says_how_it_goes_on() {
    let Some(a) = Agent::on(&[("/", CARD)]).await else { return };
    a.go("/").await;
    let state = async || asks(&a, "[moves, ups, clicks, c.offsetLeft]").await;
    let there = json!({"x1": 80, "y1": 130, "x2": 680, "y2": 130});
    let mut stood = Vec::new();

    let (out, wrote, _) = held(&a, "drag", there.clone(), "moves > 8").await;
    for what in ["Held: the person wrote.", "\"Card\"", "from (80,130) to (680,130)", "stands still at (", "\"do\":\"go on\"", "\"do\":\"put back\"", "\"do\":\"drop\"", "After 30 s"] {
        assert!(out.replace('\\', "").contains(what), "{what} is not said: {out}");
    }
    let was = state().await;
    stood.push(asks(&a, "last").await.as_f64().unwrap() - wrote);
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(state().await, was, "it stands");
    assert_eq!(was[1], 0, "with the button down");
    assert!(was[3].as_i64().is_some_and(|x| x > 20 && x < 600), "on its way: {was}");
    let out = a.no("click", json!({"target": "Other"})).await;
    assert!(out.contains("stands still at") && out.contains("Nothing else was done"), "{out}");
    a.ok("state", json!({})).await;
    let out = a.ok("drag", json!({"do": "go on"})).await;
    assert!(out.contains("dragged (80,130)->(680,130)"), "{out}");
    let now = state().await;
    assert!(now[1] == 1 && now[3] == 620, "{now}");
    let out = a.no("drag", json!({"do": "go on"})).await;
    assert!(out.contains("no drag is held"), "{out}");

    // Put back, it lies where it lay, and nothing was clicked.
    a.go("/").await;
    let (_, wrote, _) = held(&a, "drag", there.clone(), "moves > 8").await;
    stood.push(asks(&a, "last").await.as_f64().unwrap() - wrote);
    let out = a.ok("drag", json!({"do": "put back"})).await;
    assert!(out.contains("Put back: it went back to (80,130)") && out.contains("the page looks as it did before"), "{out}");
    let now = state().await;
    assert!(now[1] == 1 && now[2] == 0 && now[3] == 20, "{now}");

    // Dropped, it lies where it stood.
    a.go("/").await;
    let (_, wrote, _) = held(&a, "drag", there.clone(), "moves > 8").await;
    stood.push(asks(&a, "last").await.as_f64().unwrap() - wrote);
    let was = state().await;
    a.ok("drag", json!({"do": "drop"})).await;
    let now = state().await;
    assert!(now[1] == 1 && now[3] == was[3], "{was} {now}");

    // Stopped, it goes back by itself, and the next answer says so.
    a.go("/").await;
    held(&a, "drag", there, "moves > 8").await;
    a.hub.rests(&a.me, true).await;
    let out = a.js("1").await;
    assert!(out.contains("put back by itself when the person stopped you"), "{out}");
    let now = state().await;
    assert!(now[1] == 1 && now[2] == 0 && now[3] == 20, "{now}");
    assert!(stood.iter().all(|ms| *ms < 500.0), "{stood:?}");
    note("from the words until a drag stands", stood);
    a.stop().await;
}

// Another agent in the same page neither moves the mouse meanwhile nor keeps
// the drag from going back; a colleague's word ends what merely waits.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_drag_that_stands_is_its_own_agents() {
    let Some(a) = Agent::on(&[("/", CARD)]).await else { return };
    a.go("/").await;
    let other = Client::for_session("pilot-sub-1-abcdef");
    for call in [json!({"action": "switch", "params": {"tab_id": "main"}}), json!({"action": "state"})] {
        let r = a.hub.call(&other, &call).await;
        assert!(!r.is_error, "{}", r.output);
    }
    held(&a, "drag", json!({"x1": 80, "y1": 130, "x2": 680, "y2": 130}), "moves > 8").await;
    let state = async || asks(&a, "[moves, ups, clicks, c.offsetLeft]").await;
    let was = state().await;
    let r = a.hub.call(&other, &json!({"action": "mouse_click", "params": {"x": 60, "y": 410}})).await;
    assert!(r.is_error && r.output.contains("holds the mouse button down in this page"), "{}", r.output);
    assert_eq!(state().await, was, "it stands");
    // The other had the last call, and still it is this one's that goes back.
    a.hub.state().ext::<Hands>().put_back(a.hub.state(), &a.me.id, "at the end").await;
    let now = state().await;
    assert!(now[1] == 1 && now[2] == 0 && now[3] == 20, "{now}");
    let r = a.hub.call(&other, &json!({"action": "mouse_click", "params": {"x": 60, "y": 410}})).await;
    assert!(!r.is_error && state().await[2] == 1, "{}", r.output);

    let words = a.hub.state().ext::<Hands>().asks(&a.me.id);
    words.call();
    let from = Instant::now();
    let out = a.ok("wait", json!({"seconds": 20})).await;
    assert!(out.contains("an agent you work with wrote to you or is done") && from.elapsed() < Duration::from_secs(10), "{out}");
    let out = a.ok("batch", json!({"steps": [{"action": "wait", "seconds": 0.5}, {"action": "key_press", "key": "a"}]})).await;
    assert!(!out.contains("not begun"), "{out}");
    drop(words);
    a.stop().await;
}

// What the browser drags itself is broken off, and nothing is dropped.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_drag_of_the_browsers_is_broken_off() {
    let page = "<style>*{user-select:none}</style><div id=s draggable=true style='position:absolute;left:20px;top:100px;width:120px;height:60px;background:#9cf'>Card</div><div id=t style='position:absolute;left:640px;top:80px;width:160px;height:160px;background:#eee'>Bin</div>\
<script>window.all=[];for(const k of ['dragstart','dragend','drop'])addEventListener(k,e=>all.push(k+(k==='dragend'?' '+e.dataTransfer.dropEffect:'')));window.overs=0;addEventListener('dragover',e=>{e.preventDefault();overs++;const t=performance.now();while(performance.now()-t<15);})</script>";
    let Some(a) = Agent::on(&[("/", page)]).await else { return };
    for action in ["mouse_drag", "drag_native"] {
        a.go("/").await;
        let (out, ..) = held(&a, action, json!({"x1": 80, "y1": 130, "x2": 720, "y2": 160, "steps": 60}), "overs > 5").await;
        assert!(out.contains("stands still at"), "{action}: {out}");
        let out = a.ok("drag", json!({"do": "put back"})).await;
        assert!(out.contains("nothing was dropped"), "{action}: {out}");
        assert_eq!(asks(&a, "all").await, json!(["dragstart", "dragend none"]), "{action}");
        a.go("/").await;
        held(&a, action, json!({"x1": 80, "y1": 130, "x2": 720, "y2": 160, "steps": 60}), "overs > 5").await;
        a.ok("drag", json!({"do": "go on"})).await;
        let all = asks(&a, "all").await;
        assert!(all[1] == "drop" && all.as_array().is_some_and(|l| l.len() == 3), "{action}: {all}");
    }
    a.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_list_of_steps_ends_between_two_and_says_how_far_it_came() {
    let page = "<h1>List</h1><button onclick='window.one=Date.now()'>One</button><button onclick='window.two=1'>Two</button><script>window.keys=[];addEventListener('keydown',e=>e.repeat||keys.push('+'+e.key));addEventListener('keyup',e=>keys.push('-'+e.key))</script>";
    let Some(a) = Agent::on(&[("/", page)]).await else { return };
    a.go("/").await;
    let mut took = Vec::new();
    let steps = json!([{"action": "click", "target": "One"}, {"action": "wait", "seconds": 20}, {"action": "click", "target": "Two"}, {"action": "state"}]);
    let (out, _, ms) = held(&a, "batch", json!({"steps": steps}), "Date.now() - window.one > 4000").await;
    assert!(out.contains("Held: the person wrote. Step 1 done, step 2 ended on its way (") && out.contains("3 to 4 not begun."), "{out}");
    assert_eq!(asks(&a, "window.two").await, Value::Null);
    took.push(ms);
    // The same where the steps run without a look in between; a key that is
    // held down is let go.
    let steps = json!([{"action": "key_press", "key": "a"}, {"action": "key_hold", "key": "w", "seconds": 20}, {"action": "key_press", "key": "b"}]);
    let (out, _, ms) = held(&a, "batch", json!({"steps": steps}), "keys.includes('+w')").await;
    assert!(out.contains("Step 1 done, step 2 ended on its way (The key w was let go after ") && out.contains("3 not begun."), "{out}");
    assert_eq!(asks(&a, "keys.join('')").await, "+a-a+w-w");
    took.push(ms);
    for _ in 0..8 {
        a.js("window.t=Date.now()").await;
        took.push(held(&a, "wait", json!({"seconds": 20}), "Date.now() - t > 400").await.2);
    }
    assert!(took.iter().all(|ms| *ms < 4000.0), "{took:?}");
    note("from the words to the answer", took);
    // Held down from one call to the next.
    a.js("keys.length=0;1").await;
    a.ok("key_down", json!({"key": "d"})).await;
    a.hub.rests(&a.me, false).await;
    assert_eq!(asks(&a, "keys.join('')").await, "+d-d");
    let out = a.js("1").await;
    assert!(out.contains("The key d was held down and was let go."), "{out}");
    a.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_long_text_ends_in_the_middle_and_says_how_much_is_there() {
    let page = "<h1>Letter</h1><label>Name <input id=n></label><label>Text <textarea id=t></textarea></label><label>City <input id=y></label><button onclick='window.sent=1'>Send</button>\
<script>t.oninput=()=>{const e=performance.now();while(performance.now()-e<5);}</script>";
    let Some(a) = Agent::on(&[("/", page)]).await else { return };
    a.go("/").await;
    let long = "All work and no play. ".repeat(100);
    let typed = async |out: &str| {
        let n = asks(&a, "t.value.length").await.as_u64().unwrap();
        assert!(n > 20 && n < 2200 && out.contains(&format!("{n} of 2200 characters typed")), "{n}: {out}");
    };
    let (out, ..) = held(&a, "input", json!({"target": "Text", "text": long}), "t.value.length > 20").await;
    assert!(out.contains("Held: the person wrote."), "{out}");
    typed(&out).await;
    a.go("/").await;
    let (out, ..) = held(&a, "fill", json!({"fields": {"Name": "Ada", "Text": long, "City": "Rome"}, "submit": "Send"}), "t.value.length > 20").await;
    typed(&out).await;
    for what in ["set: Name", "not reached: City", "not submitted"] {
        assert!(out.contains(what), "{what} is not said: {out}");
    }
    assert_eq!(asks(&a, "[n.value, y.value, window.sent === undefined]").await, json!(["Ada", "", true]));
    a.stop().await;
}

// A page played on its own clock stands as soon.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_is_played_ends_too() {
    let page = "<h1>Game</h1><canvas id=c width=300 height=150></canvas><script>window.n=0;const x=c.getContext('2d');const f=()=>{n++;x.fillStyle='hsl('+n+' 80% 50%)';x.fillRect(0,0,300,150);const t=performance.now();for(let i=0;i<4e6;i++)Math.sqrt(i);requestAnimationFrame(f)};f()</script>";
    let Some(a) = Agent::on(&[("/", page)]).await else { return };
    for clock in ["own", "real"] {
        a.go("/").await;
        a.js("window.from=n").await;
        let steps = json!([{"action": "wait", "seconds": 100}, {"action": "key_press", "key": "a"}]);
        let (out, _, ms) = held(&a, "play", json!({"steps": steps, "clock": clock, "film": true}), "n > from + 20").await;
        assert!(out.contains("Step 1 ended on its way (") && out.contains("2 not begun."), "{clock}: {out}");
        assert!(ms < 8000.0, "{clock}: {ms}");
        note(&format!("from the words to the answer with its pictures, {clock} clock"), vec![ms]);
    }
    a.stop().await;
}
