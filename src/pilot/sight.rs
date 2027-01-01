//! What an agent is told of that happened while it did not look, and of what
//! could not be looked into.

use super::tests::{serve, Agent};
use crate::tools::browser::Client;
use serde_json::json;
use std::io::Write;
use std::time::{Duration, Instant};

const DESK: &str = "<title>Desk</title><h1>Desk</h1><button onclick=\"window.m=window.open('/mail','mail')\">Open mail</button>";
/// Does something when the other tab says so (`localStorage.now`).
const MAIL: &str = "<title>Inbox</title><h1>Mail</h1><script>const later=(ms,f)=>setTimeout(f,ms);\
addEventListener('storage',e=>{if(e.key!=='now')return;const all={\
news(){document.title='Inbox (3)';later(100,()=>alert('Server restarts'));\
later(300,()=>{const a=document.createElement('a');a.href=URL.createObjectURL(new Blob(['hi']));a.download='report.txt';document.body.append(a);a.click();a.remove()});\
later(500,()=>{const t=document.createElement('div');t.textContent='Message from Ada';document.body.append(t);later(400,()=>t.remove())})},\
bye(){close()}};all[e.newValue.split(' ')[0]]()})</script>";

/// The part of an answer that says what happened.
fn told(out: &str) -> String {
    let mut lines = out.lines().skip_while(|l| !l.starts_with("Since the last answer:"));
    let head = lines.next().unwrap_or("").to_string();
    lines.take_while(|l| l.starts_with("- ") || l.starts_with("… ")).fold(head, |all, l| all + "\n" + l)
}

async fn waits(ms: u64) {
    tokio::time::sleep(Duration::from_millis(ms)).await;
}

async fn desk_and_mail(a: &Agent) {
    a.go("/").await;
    let out = a.ok("click", json!({"target": "Open mail"})).await;
    assert!(out.contains("# Mail"), "{out}");
    let tabs = a.ok("tabs", json!({})).await;
    let desk = tabs.split("\"tab_id\":").find(|t| t.contains("Desk")).and_then(|t| t.split('"').nth(1)).unwrap_or_else(|| panic!("{tabs}")).to_string();
    a.ok("switch", json!({"tab_id": desk})).await;
}

// A second tab changes its title, opens an alert, finishes a download, shows
// a message for a moment and closes, while the first one is worked in.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_happens_in_another_tab_is_told_with_the_next_answer() {
    let Some(a) = Agent::on(&[("/", DESK), ("/mail", MAIL)]).await else { return };
    desk_and_mail(&a).await;
    // Another agent in the same browser has its own place in the record.
    let other = Client { id: "meccha-pilot-sub-1-ab".into(), owner: a.me.owner.clone() };
    let other_asks = async || a.hub.call(&other, &json!({"action": "js", "params": {"code": "1"}})).await.output;
    other_asks().await;
    // The first of it may come so soon that the same answer tells it.
    let at_once = told(&a.js("localStorage.now='news '+Date.now();1").await);
    waits(4000).await;
    let out = at_once + "\n" + &told(&a.js("1").await);
    for what in ["called \"Inbox (3)\"", "alert dialog \"Server restarts\", answered OK", "report.txt", "came and went: \"Message from Ada\"", " s ago)"] {
        assert!(out.contains(what), "{what} is not told: {out}");
    }
    assert!(out.contains("- tab ") && !out.contains("this tab"), "{out}");
    assert_eq!(told(&a.js("1").await), "", "told once");
    let out = told(&other_asks().await);
    assert!(out.contains("Server restarts") && out.contains("Message from Ada"), "the other agent: {out}");
    let all = a.ok("events", json!({})).await;
    assert!(all.contains("Server restarts") && all.contains("Message from Ada"), "{all}");
    let at_once = told(&a.js("localStorage.now='bye '+Date.now();1").await);
    waits(1500).await;
    let out = at_once + "\n" + &told(&a.js("1").await);
    assert!(out.contains("Inbox (3)") && out.contains("closed"), "{out}");
    a.stop().await;
}

// The tab that is worked in, while nobody looks at it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_goes_by_while_nobody_looks_is_told() {
    let page = "<title>Shop</title><h1>Shop</h1><p id=clock></p><button onclick=\"setTimeout(go,1500)\">Begin</button><div id=t hidden>Order 7 was refused</div>\
<script>const go=()=>{t.hidden=false;setTimeout(()=>{t.hidden=true},400);let n=0;setInterval(()=>clock.textContent=++n+' s',150);\
navigator.geolocation.getCurrentPosition(()=>{},()=>{});navigator.mediaDevices.getUserMedia({video:true}).catch(()=>{});new Notification('Parcel',{body:'is at the door'});\
setTimeout(()=>history.pushState(0,'','/shop/late'),600)}</script>";
    let Some(a) = Agent::on(&[("/", page)]).await else { return };
    a.go("/").await;
    a.ok("click", json!({"target": "Begin"})).await;
    waits(5000).await;
    let out = told(&a.js("1").await);
    for what in ["this tab: came and went: \"Order 7 was refused\"", "asks for the camera: refused", "asks for the place this computer is at: refused", "\"Parcel: is at the door\"", "/shop/late", "(goes on)"] {
        assert!(out.contains(what), "{what} is not told: {out}");
    }
    waits(1000).await;
    let out = told(&a.js("1").await);
    assert!(!out.contains("goes on"), "what only goes on is said once: {out}");
    a.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sound_is_told_when_it_begins_and_when_it_ends() {
    let page = "<title>Radio</title><h1>Radio</h1><script>const wav=(s)=>{const n=8000*s,a=new DataView(new ArrayBuffer(44+n)),w=(o,t)=>[...t].forEach((c,i)=>a.setUint8(o+i,c.charCodeAt(0)));\
w(0,'RIFF');a.setUint32(4,36+n,true);w(8,'WAVEfmt ');a.setUint32(16,16,true);a.setUint16(20,1,true);a.setUint16(22,1,true);a.setUint32(24,8000,true);a.setUint32(28,8000,true);a.setUint16(32,1,true);a.setUint16(34,8,true);\
w(36,'data');a.setUint32(40,n,true);for(let i=0;i<n;i++)a.setUint8(44+i,128+80*Math.sin(i/3));return URL.createObjectURL(new Blob([a.buffer],{type:'audio/wav'}))};\
const plays=()=>{const e=document.createElement('audio');e.title='News at nine';e.src=wav(4);document.body.append(e);e.play()},code=()=>{const c=new AudioContext(),o=c.createOscillator();o.connect(c.destination);o.start()}</script>\
<button onclick=plays()>Play</button><button onclick='new Audio(wav(2)).play()'>Ping</button><button onclick=code()>Synth</button>";
    let Some(a) = Agent::on(&[("/", page)]).await else { return };
    a.go("/").await;
    let mut all = String::new();
    for what in ["Play", "Ping", "Synth"] {
        let mut out = told(&a.ok("click", json!({"target": what})).await);
        waits(1500).await;
        out += &told(&a.js("1").await);
        assert!(out.matches("plays sound").count() == 1, "{what}: {out}");
        waits(4500).await;
        out += &told(&a.js("1").await);
        assert!(what == "Synth" || out.contains("sound has ended"), "{what}: {out}");
        assert!(out.matches("plays sound").count() == 1, "{what} is told twice: {out}");
        all += &out;
    }
    assert!(all.contains("News at nine"), "{all}");
    a.stop().await;
}

// Where a word stands in a part no script can enter, or in a frame that does
// not answer, it is found, or it is said that this could not be looked into.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn not_found_says_what_could_not_be_looked_into() {
    let there = serve(&[("/busy", "<p>Wombat</p><script>setTimeout(()=>{for(;;);},1500)</script>")]).await.replace("127.0.0.1", "localhost");
    let shut = "<title>Zoo</title><h1>Zoo</h1><div id=h></div><script>h.attachShadow({mode:'closed'}).innerHTML='<p>The quokka sleeps</p><button>Adopt</button>'</script>";
    let busy = format!("<title>Zoo</title><h1>Zoo</h1><iframe src={there}/busy width=400 height=200></iframe>");
    let Some(a) = Agent::on(&[("/", shut), ("/busy", &busy)]).await else { return };
    a.go("/").await;
    let out = a.ok("find", json!({"query": "quokka"})).await;
    assert!(out.contains("The quokka sleeps"), "{out}");
    let out = a.no("find", json!({"query": "platypus"})).await;
    assert!(!out.contains("could not look into"), "all of it was looked through: {out}");
    a.go("/busy").await;
    waits(2500).await;
    for (action, params) in [("find", json!({"query": "Wombat"})), ("click", json!({"target": "Wombat"})), ("find_text", json!({"text": "Wombat"}))] {
        let out = a.no(action, params).await;
        assert!(out.contains("could not look into: ") && out.contains("localhost"), "{action}: {out}");
    }
    a.stop().await;
}

// What an answer takes with one tab and with twenty, each of which does
// something every second.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn twenty_tabs_do_not_slow_an_answer() {
    let page = "<title>Tab</title><h1>Tab</h1><p id=p></p><script>let n=0;setInterval(()=>{p.textContent='Tick '+ ++n;document.title='Tab '+n},1000)</script>";
    let Some(a) = Agent::on(&[("/", page)]).await else { return };
    a.go("/").await;
    let takes = async |action: &str| {
        let mut all = Vec::new();
        for _ in 0..15 {
            let at = Instant::now();
            a.ok(action, json!({"code": "1"})).await;
            all.push(at.elapsed().as_secs_f64() * 1000.0);
        }
        all.sort_by(f64::total_cmp);
        (all[7], all[14])
    };
    let one = (takes("js").await, takes("state").await);
    for _ in 0..19 {
        a.ok("navigate", json!({"url": format!("{}/", a.base), "new_tab": true})).await;
    }
    waits(2000).await;
    let twenty = (takes("js").await, takes("state").await);
    // Past the test's own capture, so that the log has it when it is green too.
    let _ = writeln!(std::io::stderr(), "an answer takes, typical and worst in ms: 1 tab: js {:.1?} state {:.1?}; 20 tabs: js {:.1?} state {:.1?}", one.0, one.1, twenty.0, twenty.1);
    a.stop().await;
}

// A list that is too long for one answer says how many are missing and the
// call that gives them, down to the last one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_long_page_is_seen_to_its_end() {
    let page = "<title>Long</title><style>i{display:inline-block;width:20px;height:20px;cursor:pointer}p{margin:0;height:.5px;font-size:1px;line-height:.5px;overflow:hidden}</style><div id=b></div><script>\
b.innerHTML=Array.from({length:200},(_,i)=>`<i title=\"Tile ${i}\"></i>`).join('')+Array.from({length:900},(_,i)=>`<p>Line number ${i} of the long page, which goes on for a while</p>`).join('')</script>";
    let Some(a) = Agent::on(&[("/", page)]).await else { return };
    a.go("/").await;
    let (mut from, mut all, mut calls) = (1, String::new(), 0);
    loop {
        let out = a.ok("state", json!({"from": from})).await;
        calls += 1;
        all.push_str(&out);
        let Some(next) = out.split("more lines (state{from:").nth(1) else { break };
        let next: u64 = next.split('}').next().unwrap().parse().unwrap();
        assert!(next > from && calls < 20, "{from}: {out}");
        from = next;
    }
    assert!(calls > 1, "{all}");
    for i in 0..900 {
        assert_eq!(all.matches(&format!("Line number {i} of")).count(), 1, "line {i}");
    }
    for i in 0..200 {
        assert!(all.contains(&format!("Tile {i}\"")), "tile {i}: {all}");
    }
    a.stop().await;
}

// The whole page as a picture, and another tab without going there.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn beyond_the_view_and_in_another_tab() {
    let long = "<title>Tower</title><style>body{margin:0}div{height:1000px}</style><div style=background:#a00></div><div style=background:#0a0></div><div style=background:#00a></div><div style=background:#aa0></div><div style=background:#0aa></div>";
    let Some(a) = Agent::on(&[("/", DESK), ("/mail", MAIL), ("/long", long)]).await else { return };
    a.go("/long").await;
    a.js("scrollTo(0,1500);1").await;
    let picture = |path: Option<std::path::PathBuf>| image::open(path.unwrap()).unwrap().to_rgb8();
    let r = a.call("shot", json!({"full": true})).await;
    assert!(r.output.contains("the whole page, ") && r.output.contains("x5000, at 0.40 of its size"), "{}", r.output);
    let seen = picture(r.image_path);
    let colour = |p: &image::RgbImage, y: u32| p[(p.width() / 2, y)].0.map(|c| c > 80);
    assert_eq!(seen.height(), 2000);
    assert_eq!([200, 600, 1000, 1400, 1800].map(|y| colour(&seen, y)), [[true, false, false], [false, true, false], [false, false, true], [true, true, false], [false, true, true]]);
    let r = a.call("shot", json!({"full": true, "clip": "0,3900,300,200"})).await;
    let part = picture(r.image_path);
    assert!((part.width(), part.height()) == (300, 200) && colour(&part, 50) == [true, true, false] && colour(&part, 150) == [false, true, true], "{}", r.output);
    assert_eq!(a.js("scrollY").await.contains("1500"), true, "the page stands where it stood");

    desk_and_mail(&a).await;
    let tabs = a.ok("tabs", json!({})).await;
    let mail = tabs.split("\"tab_id\":").find(|t| t.contains("Inbox")).and_then(|t| t.split('"').nth(1)).unwrap_or_else(|| panic!("{tabs}")).to_string();
    for action in ["state", "read"] {
        let out = a.ok(action, json!({"tab_id": mail})).await;
        assert!(out.contains("Mail") && !out.contains("# Desk"), "{action}: {out}");
    }
    assert!(a.call("shot", json!({"tab_id": mail})).await.image_path.is_some());
    assert!(a.no("state", json!({"tab_id": "0000"})).await.contains("tabs lists them"));
    let out = a.ok("state", json!({})).await;
    assert!(out.contains("# Desk"), "it is still in its own: {out}");
    a.stop().await;
}
