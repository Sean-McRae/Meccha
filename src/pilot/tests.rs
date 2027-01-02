//! The layer against real pages: each test serves its own small documents
//! and reads what an agent would be told.

use super::aim::{Picked, Want};
use super::page::{Change, Line, View};
use crate::browser::control::testkit::{chrome, config, daemon};
use crate::browser::control::ProfileNaming;
use crate::tools::browser::{Client, Hub, Reply};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn line(index: u64, role: &str, name: &str) -> Line {
    Line { index: Some(index), text: format!("{role} \"{name}\""), role: role.into(), name: name.into(), ..Line::default() }
}

fn text(t: &str) -> Line {
    Line { text: t.into(), ..Line::default() }
}

fn view(lines: Vec<Line>) -> View {
    View { lines, ..View::default() }
}

#[test]
fn a_description_picks_the_control_it_names() {
    let v = view(vec![
        line(1, "link", "Save the date"),
        line(2, "button", "Save"),
        line(3, "textbox", "Email"),
        line(4, "button", "Email me"),
        text("Invoice 46 | open"),
        line(5, "button", "Delete"),
        text("Invoice 47 | open"),
        line(6, "button", "Delete"),
    ]);
    let one = |q: &str, w: Want| match v.pick(q, w) {
        Picked::One(i) => i,
        other => panic!("{q}: {other:?}"),
    };
    assert_eq!(one("Save", Want::Any), 2);
    assert_eq!(one("save button", Want::Any), 2);
    assert_eq!(one("button \"Save\"", Want::Any), 2);
    assert_eq!(one("the Email field", Want::Field), 3);
    assert_eq!(one("Email text field", Want::Any), 3);
    // Only a field is typed into, whatever else has the word.
    assert_eq!(one("Email", Want::Field), 3);
    // A word of its row tells one of many.
    assert_eq!(one("Delete Invoice 47", Want::Any), 6);
    // Two equal matches are never guessed between.
    assert!(matches!(v.pick("Delete", Want::Any), Picked::Many(ls) if ls.len() == 2));
    assert_eq!(v.pick("Archive", Want::Any), Picked::None);
    // A drawing by what it is.
    let v = view(vec![line(3, "canvas", "c"), line(4, "button", "New game")]);
    assert_eq!(v.pick("canvas", Want::Any), Picked::One(3));
}

#[test]
fn a_line_of_the_view_names_its_control() {
    use super::aim::as_index;
    for said in [json!(4), json!("4"), json!("[4]"), json!("[4] button \"Oak\""), json!("[4] date \"Day\" field in the panel")] {
        assert_eq!(as_index(&said), Some(4), "{said}");
    }
    for said in [json!("[4] new messages"), json!("[data-id] \"x\""), json!("Oak")] {
        assert_eq!(as_index(&said), None, "{said}");
    }
}

#[test]
fn a_change_is_what_is_new_changed_or_gone() {
    let a = view(vec![text("Cart"), line(1, "button", "Pay"), line(2, "link", "Help"), text("Total 4")]);
    let mut b = view(vec![text("Cart"), line(1, "button", "Pay"), line(9, "link", "Help"), text("Paid")]);
    b.lines[1].text.push_str(" disabled");
    let c = Change::between(&a, &b);
    let shown: Vec<String> = c.lines.iter().map(Line::show).collect();
    // The renumbered link is shown (its number is news) and is not "gone".
    assert_eq!(shown, ["[1] button \"Pay\" disabled", "[9] link \"Help\"", "Paid"]);
    assert_eq!(c.gone, ["Total 4"]);
    assert!(Change::between(&b, &b).is_empty());
}

/// Serves `pages` by path; `/slow` answers after 500 ms, `/broken` with 507.
pub(super) async fn serve(pages: &[(&str, &str)]) -> String {
    let pages: Arc<HashMap<String, String>> = Arc::new(pages.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let pages = pages.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]).to_string();
                let path = head.split_whitespace().nth(1).unwrap_or("/").split('?').next().unwrap_or("/").to_string();
                let (status, extra, body) = match path.as_str() {
                    "/slow" => {
                        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                        ("200 OK", "", "\"late\"".to_string())
                    }
                    "/broken" => ("507 Insufficient Storage", "", "{\"error\":\"disk full\"}".to_string()),
                    "/file" => ("200 OK", "Content-Disposition: attachment; filename=report.csv\r\n", "a,b\n".to_string()),
                    p => match pages.get(p) {
                        // A page that has a name of its own keeps it.
                        Some(b) if b.contains("<title>") => ("200 OK", "Content-Type: text/html; charset=utf-8\r\n", format!("<!doctype html>{b}")),
                        Some(b) => ("200 OK", "Content-Type: text/html; charset=utf-8\r\n", format!("<!doctype html><title>{p}</title>{b}")),
                        None => ("404 Not Found", "", String::new()),
                    },
                };
                let head = format!("HTTP/1.1 {status}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = sock.write_all(head.as_bytes()).await;
                let _ = sock.write_all(body.as_bytes()).await;
                let _ = sock.shutdown().await;
            });
        }
    });
    format!("http://127.0.0.1:{port}")
}

pub(super) struct Agent {
    pub(super) hub: Arc<Hub>,
    pub(super) me: Client,
    pub(super) base: String,
    _data: tempfile::TempDir,
}

impl Agent {
    pub(super) async fn on(pages: &[(&str, &str)]) -> Option<Agent> {
        Self::with(pages, &[]).await
    }

    /// Its pages are those of another host.
    pub(super) async fn away(pages: &[(&str, &str)]) -> Option<Agent> {
        let mut a = Self::with(pages, &["--host-resolver-rules=MAP shop.example 127.0.0.1"]).await?;
        a.base = a.base.replace("127.0.0.1", "shop.example");
        Some(a)
    }

    async fn with(pages: &[(&str, &str)], args: &[&str]) -> Option<Agent> {
        let chrome = chrome()?;
        let data = tempfile::tempdir().unwrap();
        let mut config = config(&chrome, data.path());
        config.extra_args.extend(args.iter().map(|a| a.to_string()));
        let hub = Hub::with_daemon(daemon(config, ProfileNaming::Process));
        Some(Agent { hub, me: Client::for_session("pilot"), base: serve(pages).await, _data: data })
    }

    pub(super) async fn call(&self, action: &str, params: Value) -> Reply {
        self.hub.call(&self.me, &json!({"action": action, "params": params})).await
    }

    pub(super) async fn go(&self, path: &str) -> String {
        let r = self.call("navigate", json!({"url": format!("{}{path}", self.base)})).await;
        assert!(!r.is_error, "{}", r.output);
        r.output
    }

    /// The reply of a call that must succeed.
    pub(super) async fn ok(&self, action: &str, params: Value) -> String {
        let r = self.call(action, params).await;
        assert!(!r.is_error, "{action}: {}", r.output);
        r.output
    }

    /// The reply of a call that must fail.
    pub(super) async fn no(&self, action: &str, params: Value) -> String {
        let r = self.call(action, params).await;
        assert!(r.is_error, "{action} should have failed: {}", r.output);
        r.output
    }

    pub(super) async fn js(&self, code: &str) -> String {
        self.ok("js", json!({"code": code})).await
    }

    pub(super) async fn stop(&self) {
        let _ = self.call("stop", json!({})).await;
    }
}

/// May open these files and press everything.
fn may_open(files: crate::browser::net::files::MayOpen) -> crate::tools::browser::Rights {
    crate::tools::browser::Rights { files, acts: Arc::new(|_| true) }
}

fn index_of(out: &str, what: &str) -> u64 {
    let l = out.lines().find(|l| l.contains(what)).unwrap_or_else(|| panic!("no {what} in {out}"));
    l.split('[').nth(1).and_then(|r| r.split(']').next()).and_then(|n| n.parse().ok()).unwrap_or_else(|| panic!("no index in {l}"))
}

// Going to a page shows it: fields with their labels and values, disabled
// controls, one-character text, tables as rows.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_page_reads_as_controls_and_text() {
    let Some(a) = Agent::on(&[(
        "/",
        "<h1>Account</h1><label for=n>Full name</label><input id=n value=Ines><label><input type=checkbox checked> Newsletter</label>\
         <select aria-label=Country><option>Chile<option selected>Peru</select><button disabled>Save</button>\
         <table><tr><td>Invoice 4</td><td>7</td><td><button>Pay</button></td></tr></table><p>5</p>",
    )])
    .await
    else {
        return;
    };
    let out = a.go("/").await;
    for want in [
        "# Account",
        "textbox \"Full name\" = \"Ines\"",
        "checkbox \"Newsletter\" checked",
        "select \"Country\" = \"Peru\" options Chile | Peru",
        "button \"Save\" disabled",
        "Invoice 4 | 7",
        "button \"Pay\"",
        "\n5",
    ] {
        assert!(out.contains(want), "{want:?} missing: {out}");
    }
    assert!(!out.contains("takes the keyboard"), "{out}");
    // The label is in the field's line and not said twice.
    assert_eq!(out.matches("Full name").count(), 1, "{out}");
    // The original form of the contract is still there to ask for.
    let raw = a.ok("state", json!({"raw": 1})).await;
    assert!(raw.contains("synthetic_index_base"), "{raw}");
    a.stop().await;
}

// Each page a call looked at is handed on whole, with what it was answered
// with: an answer that names or quotes it needs no other fetch.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_stood_on_a_page_is_handed_on_with_its_address_and_status() {
    let Some(a) = Agent::on(&[("/order", "<h1>Order 1042</h1><p>See <a href=/terms>the terms</a> for more.</p><input type=password value=geheim>")]).await else { return };
    let page = |path: &str, r: &Reply| r.looked.iter().rev().find(|p| p.url == format!("{}{path}", a.base)).cloned().unwrap_or_else(|| panic!("{path}: {:?}", r.looked));
    let r = a.call("navigate", json!({"url": format!("{}/order", a.base)})).await;
    let seen = page("/order", &r);
    assert_eq!(seen.status, Some(200));
    assert!(crate::research::citations::quote_in_text("See the terms for more.", &seen.text), "{}", seen.text);
    assert!(!seen.text.contains("geheim"), "{}", seen.text);
    let r = a.call("read", json!({})).await;
    assert!(page("/order", &r).text.contains("Order 1042"));
    let r = a.call("navigate", json!({"url": format!("{}/broken", a.base)})).await;
    assert_eq!(page("/broken", &r).status, Some(507));
    a.stop().await;
}

// What stands in a grid reads as one, empty places included, whichever way
// the page places it; a key press answers with the grid as it now is, and
// several keys go in one call.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_grid_reads_as_rows_and_keys_answer_with_it() {
    let Some(a) = Agent::on(&[(
        "/",
        "<style>#g{position:relative;width:200px;height:200px}#g div{position:absolute;width:60px;height:60px}</style>\
         <h1>Floor plan</h1><p>Desks</p><div id=g></div><p id=k></p><script>let x=0,n=0;const g=document.getElementById('g');const draw=()=>{g.innerHTML='';\
         for(let i=0;i<9;i++)g.innerHTML+=`<div style=\"left:${i%3*66}px;top:${(i/3|0)*66}px\"></div>`;\
         g.innerHTML+=`<div style=\"transform:translate(${x*66}px,66px)\"><b>Ada</b></div><div style=\"left:0;top:132px\">7</div>`};\
         addEventListener('keydown',e=>{if(e.key=='ArrowRight'&&x<2)x++;if(e.key=='ArrowLeft'&&x>0)x--;n++;document.getElementById('k').textContent='keys '+n;draw()});draw()</script>",
    )])
    .await
    else {
        return;
    };
    let page = a.go("/").await;
    assert!(page.contains("(the page takes the keyboard: send_keys)"), "{page}");
    assert!(page.contains("# Floor plan\nDesks\ngrid of 3 rows, 3 columns (· is empty):\n· | · | ·\nAda | · | ·\n7 | · | ·"), "{page}");
    let out = a.ok("send_keys", json!({"keys": "ArrowRight"})).await;
    assert!(out.contains("· | · | ·\n· | Ada | ·\n7 | · | ·") && !out.contains("gone: ·"), "{out}");
    // JavaScript may be written as a function's body too.
    for action in ["js", "evaluate"] {
        let out = a.ok(action, json!({"js": "const n = 40;\nreturn n + 2;"})).await;
        assert!(out.contains("42"), "{action}: {out}");
    }
    assert!(a.no("js", json!({"code": "return )"})).await.contains("SyntaxError"));
    let out = a.ok("send_keys", json!({"keys": "ArrowRight ArrowLeft ArrowLeft"})).await;
    assert!(out.contains("Ada | · | ·") && out.contains("keys 4"), "{out}");
    a.stop().await;
}

// The reply to an action says what it did, also when that takes a request,
// fails, or is nothing at all.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_action_answers_with_what_it_did() {
    let Some(a) = Agent::on(&[(
        "/",
        "<button onclick=\"fetch('/slow').then(r=>r.json()).then(t=>{o.textContent='Came '+t})\">Load</button>\
         <button onclick=\"fetch('/broken').then(r=>r.text()).then(r=>{o.textContent='Something went wrong'})\">Backup</button>\
         <button onclick=\"nope.go()\">Report</button><button>Refresh</button>\
         <button onclick=\"if(confirm('Delete all?'))o.textContent='Deleted'\">Delete</button>\
         <a href=/file>Export</a><a href=/two>Next</a><p id=o></p><script>var o=document.getElementById('o')</script>",
    ), ("/two", "<h1>Second page</h1>")])
    .await
    else {
        return;
    };
    a.go("/").await;
    let out = a.ok("click", json!({"target": "Load"})).await;
    assert!(out.contains("--- changes ---") && out.contains("Came late"), "{out}");
    let out = a.ok("click", json!({"target": "Backup"})).await;
    assert!(out.contains("GET /broken answered 507") && out.contains("disk full") && out.contains("Something went wrong"), "{out}");
    let out = a.ok("click", json!({"target": "Report"})).await;
    assert!(out.contains("script error: ReferenceError: nope is not defined"), "{out}");
    let out = a.ok("click", json!({"target": "Refresh"})).await;
    assert!(out.contains("no visible change"), "{out}");
    // What the page asks is the agent's to answer, and nothing else is done
    // on the page before.
    let asked = std::time::Instant::now();
    let out = a.ok("click", json!({"target": "Delete"})).await;
    assert!(out.contains("confirm dialog \"Delete all?\" is open") && out.contains("resolve_dialog") && !out.contains("\nDeleted"), "{out}");
    assert!(asked.elapsed() < std::time::Duration::from_secs(3), "told at once: {:?}", asked.elapsed());
    let out = a.no("send_keys", json!({"keys": "Tab"})).await;
    assert!(out.contains("Nothing done; answer it first"), "{out}");
    let out = a.ok("resolve_dialog", json!({"accept": false})).await;
    assert!(!out.contains("\nDeleted"), "{out}");
    a.ok("click", json!({"target": "Delete"})).await;
    let out = a.ok("resolve_dialog", json!({"accept": true})).await;
    assert!(out.contains("\nDeleted"), "{out}");
    let out = a.ok("click", json!({"target": "Export"})).await;
    assert!(out.contains("downloaded ") && out.contains("report.csv"), "{out}");
    let out = a.ok("click", json!({"target": "Next"})).await;
    assert!(out.contains("--- page: /two") && out.contains("# Second page"), "{out}");
    a.stop().await;
}

// What a press opens is where the work goes on, whether it was aimed by name
// or by place, and it is there soon.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_press_that_opens_a_tab_leads_there() {
    let Some(a) = Agent::on(&[(
        "/",
        "<style>*{margin:0}a,button{position:absolute;left:20px;width:200px;height:40px}</style><a href=/two target=_blank style='top:20px'>More</a>\
         <button style='top:80px' onclick=\"window.open('/two')\">Open</button><button style='top:140px' onclick=\"window.open('/ask')\">Ask</button>",
    ), ("/two", "<h1>Second page</h1>"), ("/ask", "<h1>Sign in</h1><button onclick='window.close()'>Done</button>")])
    .await
    else {
        return;
    };
    a.go("/").await;
    let first = a.hub.state().instance().unwrap().focused_target().unwrap();
    let back = json!({"tab_id": crate::browser::session::tab_id(&first)});
    let mut times = Vec::new();
    for (action, params) in [
        ("click", json!({"target": "More"})),
        ("click", json!({"target": "Open"})),
        ("mouse_click", json!({"x": 60, "y": 40})),
        ("mouse_click", json!({"x": 60, "y": 100})),
    ] {
        for _ in 0..3 {
            let t0 = std::time::Instant::now();
            let out = a.ok(action, params.clone()).await;
            times.push(t0.elapsed());
            assert!(out.contains("# Second page"), "{action} {params}: {out}");
            assert!(out.contains("new tab"), "{action} {params}: {out}");
            assert_ne!(a.hub.state().instance().unwrap().focused_target().unwrap(), first);
            a.ok("switch", back.clone()).await;
        }
    }
    times.sort();
    println!("from a press to the page in its new tab: typical {:?}, worst {:?}", times[times.len() / 2], times.last().unwrap());
    assert!(times[times.len() / 2] < std::time::Duration::from_millis(900), "{times:?}");
    // One that closes itself leads back.
    let out = a.ok("click", json!({"target": "Ask"})).await;
    assert!(out.contains("# Sign in"), "{out}");
    let out = a.ok("click", json!({"target": "Done"})).await;
    assert!(out.contains("Ask"), "{out}");
    assert_eq!(a.hub.state().instance().unwrap().focused_target().unwrap(), first);
    a.stop().await;
}

// The steps of a call end where the page does what the agent could not have
// seen when it wrote them; what it said in advance goes on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn steps_end_where_the_page_surprises() {
    let keys = "<h1>Other</h1><p id=k>none</p><script>onkeydown=(e)=>{document.getElementById('k').textContent='got '+e.key};onmousedown=()=>{document.getElementById('k').textContent='hit'}</script>";
    let Some(a) = Agent::on(&[
        ("/", "<a href=/other>Go</a> <button onclick=\"alert('Wrong number')\">Check</button> <button onclick=\"o.textContent=confirm('Sure?')?'Yes':'No'\">Ask</button><p id=o></p><script>var o=document.getElementById('o')</script>"),
        ("/other", keys),
        ("/form", "<input aria-label=Note><script>onbeforeunload=(e)=>{e.preventDefault();return 'x'}</script>"),
    ])
    .await
    else {
        return;
    };
    let steps = |steps: Value| json!({"steps": steps});
    // Another page came: a key and a point meant for the one before.
    for blind in [json!({"action": "key_press", "key": "a"}), json!({"action": "mouse_click", "x": 20, "y": 20})] {
        a.go("/").await;
        let out = a.no("batch", steps(json!([{"action": "click", "target": "Go"}, blind, {"action": "wait", "seconds": 0.1}]))).await;
        assert!(out.contains("step 2: ") && out.contains("meant for the one before") && out.contains("Other"), "{out}");
        assert!(a.js("document.getElementById('k').textContent").await.contains("none"));
    }
    // One that was ordered is no surprise.
    let there = format!("{}/other", a.base);
    let out = a.ok("batch", steps(json!([{"action": "navigate", "url": there}, {"action": "key_press", "key": "a"}]))).await;
    assert!(out.contains("got a"), "{out}");
    // An alert says something nobody reckoned with.
    a.go("/").await;
    let out = a.no("batch", steps(json!([{"action": "click", "target": "Check"}, {"action": "click", "target": "Go"}]))).await;
    assert!(out.contains("Wrong number") && !out.contains("Other"), "{out}");
    // A question: answered in the same call by who expected it, or ended there.
    let out = a.ok("batch", steps(json!([{"action": "click", "target": "Ask"}, {"action": "resolve_dialog", "accept": true}]))).await;
    assert!(out.contains("\nYes"), "{out}");
    let out = a.no("batch", steps(json!([{"action": "click", "target": "Ask"}, {"action": "click", "target": "Go"}]))).await;
    assert!(out.contains("step 2: a dialog came up") && out.contains("Sure?") && !out.contains("tab_lost"), "{out}");
    a.ok("resolve_dialog", json!({"accept": false})).await;
    a.ok("dialog_mode", json!({"mode": "accept"})).await;
    let out = a.ok("batch", steps(json!([{"action": "click", "target": "Ask"}, {"action": "click", "target": "Go"}]))).await;
    assert!(out.contains("Other"), "{out}");
    a.ok("dialog_mode", json!({"mode": "auto"})).await;
    // Leaving what was typed is a question as well.
    a.go("/form").await;
    a.ok("input", json!({"target": "Note", "text": "draft"})).await;
    let r = a.call("navigate", json!({"url": there})).await;
    assert!(r.output.contains("beforeunload dialog") && r.output.contains("is open"), "{}", r.output);
    let out = a.ok("resolve_dialog", json!({"accept": false})).await;
    assert!(!out.contains("Other"), "{out}");
    assert!(a.js("document.querySelector('input').value").await.contains("draft"));
    a.call("navigate", json!({"url": there})).await;
    a.ok("resolve_dialog", json!({"accept": true})).await;
    assert!(a.ok("state", json!({})).await.contains("Other"));
    a.stop().await;
}

// A page that says it is at work is looked at again when it is done: the
// answer to the press is what came of it. What only ends in dots is no work.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_press_answers_with_what_the_page_comes_to() {
    let page = "<p id=s>Your move</p><canvas id=c width=300 height=200 onclick=\"s.textContent='Thinking...';setTimeout(()=>{s.textContent='My move was 4'},900)\"></canvas>\
        <button id=b onclick=\"b.disabled=true;b.textContent='Saving…';setTimeout(()=>{b.disabled=false;b.textContent='Saved'},900)\">Save</button>\
        <button onclick=\"s.textContent='Working…'\">Hang</button><button onclick=\"m.innerHTML='<button>Save as…</button><button>Print…</button>'\">File</button><div id=m></div>";
    let Some(a) = Agent::on(&[("/", page)]).await else { return };
    let out = a.go("/").await;
    assert!(out.contains("a canvas, 300 wide and 200 high, its left top at x "), "{out}");
    let out = a.ok("click", json!({"target": "canvas"})).await;
    assert!(out.contains("My move was 4") && out.contains("Thinking..., then"), "{out}");
    let out = a.ok("click", json!({"target": "Save"})).await;
    assert!(out.contains("button \"Saved\"") && out.contains("Saving…"), "{out}");
    let from = std::time::Instant::now();
    let out = a.ok("click", json!({"target": "File"})).await;
    assert!(out.contains("Print…") && !out.contains("still there") && from.elapsed() < std::time::Duration::from_secs(3), "{out}");
    let out = a.ok("click", json!({"target": "Hang"})).await;
    assert!(out.contains("Working…") && out.contains("still there after 3 s"), "{out}");
    a.stop().await;
}

// Words that only say once more what an index is do not stand in its way; an
// index that is another control than the words name is not pressed for them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_index_and_its_description_go_together() {
    let page = "<label>Day <input id=a></label><label>Night <input id=b></label><button onclick=\"this.textContent='Done'\">Go</button>";
    let Some(a) = Agent::on(&[("/", page)]).await else { return };
    let out = a.go("/").await;
    let index = |name: &str| -> u64 {
        let line = out.lines().find(|l| l.contains(&format!("textbox \"{name}\""))).unwrap_or_else(|| panic!("{out}"));
        line.trim().trim_start_matches('[').split(']').next().unwrap().parse().unwrap()
    };
    a.ok("input", json!({"target": "Day date field in the panel", "index": index("Day"), "text": "x"})).await;
    let held = a.js("a.value + '|' + b.value").await;
    assert!(held.contains("x|") && !held.contains("x|y"), "{held}");
    a.ok("input", json!({"target": "Night", "index": index("Day"), "text": "y"})).await;
    assert!(a.js("a.value + '|' + b.value").await.contains("x|y"));
    a.stop().await;
}

// The picture a drawing needs comes with the answer, where it is asked for.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_action_brings_its_picture_when_asked() {
    let page = "<canvas id=c width=300 height=200 onclick=\"c.getContext('2d').fillRect(0,0,99,99)\"></canvas>";
    let Some(a) = Agent::on(&[("/", page)]).await else { return };
    a.go("/").await;
    let r = a.call("mouse_click", json!({"x": 50, "y": 50})).await;
    assert!(!r.is_error && r.image_path.is_none() && r.output.contains("shot"), "{}", r.output);
    let r = a.call("mouse_click", json!({"x": 50, "y": 50, "shot": true})).await;
    assert!(!r.is_error && r.image_path.as_ref().is_some_and(|p| p.is_file()), "{}", r.output);
    let r = a.call("mouse_click", json!({"x": 50, "y": 50, "shot": "10,10,40,30"})).await;
    assert!(r.image_path.is_some() && r.output.contains("viewport x = 10"), "{}", r.output);
    let steps = json!([{"action": "mouse_click", "x": 50, "y": 50, "shot": true}, {"action": "wait", "params": {"seconds": 0.1, "shot": true}}]);
    let r = a.call("batch", json!({"steps": steps})).await;
    assert!(!r.is_error && r.image_path.is_some(), "{}", r.output);
    a.stop().await;
}

// A cookie banner is in the view of the page it covers, wherever it is made,
// and one click answers it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cookie_banner_costs_one_step() {
    let banner = |inside: &str| format!("<h1>News</h1><button onclick=\"this.textContent='Hit'\">Play</button>{inside}");
    let shadow = banner(
        "<div id=c style='position:fixed;inset:0;background:#fff'></div><script>var c=document.getElementById('c');\
         c.attachShadow({mode:'open'}).innerHTML='We use cookies <button>Accept all</button><button id=no>Reject all</button>';c.shadowRoot.getElementById('no').onclick=()=>c.remove()</script>",
    );
    let frame = banner(
        "<iframe id=c src=/consent style='position:fixed;inset:0;width:100%;height:100%;background:#fff'></iframe><script>onmessage=()=>document.getElementById('c').remove()</script>",
    );
    let Some(a) = Agent::on(&[("/shadow", shadow.as_str()), ("/frame", frame.as_str()), ("/consent", "We use cookies <button>Accept all</button><button onclick=\"parent.postMessage('no','*')\">Reject all</button>")]).await else { return };
    for page in ["/shadow", "/frame"] {
        let out = a.go(page).await;
        assert!(out.contains("Reject all"), "{page}: {out}");
        a.ok("batch", json!({"steps": [{"action": "click", "target": "Reject all"}, {"action": "click", "target": "Play"}]})).await;
        assert!(a.js("document.querySelector('button').textContent").await.contains("Hit"), "{page}");
    }
    a.stop().await;
}

// A click lands on the control or is refused with the reason; it is never
// passed through a cover, and never claimed when it did not happen.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_click_lands_or_says_why_not() {
    let Some(a) = Agent::on(&[
        (
            "/covered",
            "<button id=b onclick=\"this.textContent='Hit'\">Play</button>\
             <div id=c role=dialog style=\"position:fixed;inset:0;background:#fff\">Cookies? <button onclick=\"c.remove()\">Reject all</button></div>\
             <script>var c=document.getElementById('c')</script>",
        ),
        ("/off", "<button disabled onclick=\"document.title='x'\">Download</button>"),
        (
            "/later",
            "<div style=\"height:3000px\"></div><button id=b disabled onclick=\"this.textContent='Paid'\">Pay</button>\
             <style>@keyframes m{from{transform:translateX(300px)}}#b{animation:m .6s linear}</style><script>setTimeout(()=>b.disabled=false,500)</script>",
        ),
    ])
    .await
    else {
        return;
    };
    a.go("/covered").await;
    // A failure that quotes the page names the page as its source.
    let r = a.call("click", json!({"target": "Play"})).await;
    assert!(r.is_error && r.provenance.iter().any(|p| p.sources.iter().any(|s| s.starts_with(&a.base))), "{:?}", r.provenance);
    let out = r.output;
    assert!(out.contains("covered by dialog") && out.contains("Reject all") && out.contains("not clicked"), "{out}");
    assert!(a.js("document.getElementById('b').textContent").await.contains("Play"));
    // By script, when that is asked for.
    a.ok("click", json!({"target": "Play", "force": true})).await;
    assert!(a.js("document.getElementById('b').textContent").await.contains("Hit"));

    a.go("/off").await;
    let out = a.no("click", json!({"target": "Download"})).await;
    assert!(out.contains("is disabled; not clicked"), "{out}");

    // Off screen, moving and not yet enabled: waited for.
    a.go("/later").await;
    let out = a.ok("click", json!({"target": "Pay"})).await;
    assert!(out.contains("button \"Paid\""), "{out}");
    a.stop().await;
}

// An index outlives scrolling and a re-render; what is gone is said to be.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_index_follows_its_element() {
    let Some(a) = Agent::on(&[(
        "/",
        "<div id=l></div><p id=o></p><script>const l=document.getElementById('l'),o=document.getElementById('o');\
         window.draw=(names)=>{l.innerHTML='';for(const n of names){const b=document.createElement('button');b.textContent=n;b.onclick=()=>{o.textContent='did '+n};l.append(b)}};\
         draw(['Approve','Decline'])</script><div style=\"height:9000px\"></div><button onclick=\"o.textContent='low'\">Bottom</button>",
    )])
    .await
    else {
        return;
    };
    let page = a.go("/").await;
    let approve = index_of(&page, "Approve");
    a.js("window.draw(['Decline','Approve'])").await;
    let out = a.ok("click", json!({"index": approve})).await;
    assert!(out.contains("rendered anew") && out.contains("did Approve"), "{out}");
    let decline = index_of(&a.ok("state", json!({})).await, "Decline");
    a.js("window.draw(['Approve'])").await;
    let out = a.no("click", json!({"index": decline})).await;
    assert!(out.contains("no longer on the page"), "{out}");
    // Found far below, by description and by the index `find` gives.
    let found = a.ok("find", json!({"query": "Bottom"})).await;
    let out = a.ok("click", json!({"index": index_of(&found, "Bottom")})).await;
    assert!(out.contains("pages above"), "{out}");
    assert!(a.js("document.getElementById('o').textContent").await.contains("low"));
    let out = a.no("click", json!({"target": "Launch"})).await;
    assert!(out.contains("nothing on the page matches") && out.contains("Bottom"), "{out}");
    a.stop().await;
}

// One call fills every kind of field, and stops at the first it cannot.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_form_is_filled_in_one_call() {
    let Some(a) = Agent::on(&[(
        "/",
        "<form id=f onsubmit=\"event.preventDefault();o.textContent=[n.value,c.value,d.value,[...document.querySelectorAll('[name=p]')].findIndex(x=>x.checked),t.checked,h.textContent].join('/')\">\
         <label>Name <input id=n></label><label>Country <select id=c><option>Chile<option>Peru</select></label>\
         <label>Start <input type=date id=d></label><fieldset><legend>Plan</legend><label><input type=radio name=p> Solo</label><label><input type=radio name=p> Team</label></fieldset>\
         <label><input type=checkbox id=t> I agree</label>\
         <div><span id=hl>Owner</span><div id=h role=combobox tabindex=0 aria-labelledby=hl aria-expanded=false onclick=\"m.hidden=!m.hidden\">Nobody</div>\
         <ul id=m role=listbox hidden><li role=option onclick=\"h.textContent='Ada';m.hidden=true\">Ada</li><li role=option onclick=\"h.textContent='Grace';m.hidden=true\">Grace</li></ul></div>\
         <button>Create</button></form><p id=o></p>",
    )])
    .await
    else {
        return;
    };
    a.go("/").await;
    let fields = json!({"Name": "Ines", "Country": "Peru", "Start": "2027-04-17", "Plan": "Team", "I agree": true, "Owner": "Grace"});
    let out = a.ok("fill", json!({"fields": fields, "submit": "Create"})).await;
    assert!(out.contains("Ines/Peru/2027-04-17/1/true/Grace"), "{out}");
    let out = a.no("fill", json!({"fields": {"Name": "Sam", "Fax": "1", "Country": "Chile"}})).await;
    assert!(out.contains("Fax: nothing on the page matches") && out.contains("set: Name") && out.contains("not reached: Country"), "{out}");
    a.stop().await;
}

// Steps in one call: each may be anything the tool does; the first failure
// ends it and the rest is not run.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_batch_stops_at_the_first_failure() {
    let Some(a) = Agent::on(&[(
        "/",
        "<input aria-label=Name><button onclick=\"n++;this.nextSibling.textContent='pressed '+n\">Add</button><p>-</p><script>var n=0</script>",
    )])
    .await
    else {
        return;
    };
    a.go("/").await;
    let steps = json!([
        {"action": "input", "params": {"target": "Name", "text": "Ada"}},
        {"action": "click", "params": {"target": "Add"}},
        {"action": "click", "params": {"target": "Add"}}
    ]);
    let out = a.ok("batch", json!({"steps": steps})).await;
    assert!(out.contains("pressed 2") && out.contains("= \"Ada\""), "{out}");
    let steps = json!([{"action": "click", "params": {"target": "Remove"}}, {"action": "click", "params": {"target": "Add"}}]);
    let out = a.no("batch", json!({"steps": steps})).await;
    assert!(out.contains("step 1:") && out.contains("\"not_run\":1"), "{out}");
    assert!(a.js("n").await.contains('2'));
    a.stop().await;
}

// `wait` waits for what it is asked to; `find_text` and `find` do not claim
// text that only a script holds; `read` gives the text of the page.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn waiting_finding_and_reading_tell_the_truth() {
    let Some(a) = Agent::on(&[(
        "/",
        "<p id=s>Loading</p><script>setTimeout(()=>{s.textContent='Payment received'},900);const hidden='secret phrase'</script>\
         <article><h2>Levels</h2><p>The river rose to 7.42 metres.</p></article>",
    )])
    .await
    else {
        return;
    };
    a.go("/").await;
    let out = a.ok("wait", json!({"for": "Payment received"})).await;
    assert!(out.contains("appeared after"), "{out}");
    // A call that is not right is answered in one line.
    let out = a.no("send_keys", json!({"shortcut": "Enter"})).await;
    assert!(out.contains("keys: Field required") && out.contains("send_keys takes: keys") && out.len() < 200, "{out}");
    let out = a.no("wait", json!({"for": "Refund", "seconds": 0.3})).await;
    assert!(out.contains("did not appear within 0.3 s"), "{out}");
    let out = a.no("find_text", json!({"text": "secret phrase"})).await;
    assert!(out.contains("is not on the page"), "{out}");
    a.no("find", json!({"query": "secret phrase"})).await;
    let out = a.ok("read", json!({})).await;
    assert!(out.contains("## Levels") && out.contains("7.42 metres") && !out.contains("secret phrase"), "{out}");
    a.stop().await;
}

// A page that listens for the drag events gets the data it set itself.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_native_drag_carries_the_pages_own_data() {
    let Some(a) = Agent::on(&[(
        "/",
        "<div id=c draggable=true ondragstart=\"event.dataTransfer.setData('text/plain','card-7')\" style=\"width:90px;height:40px\">Card</div>\
         <div aria-label=Done ondragover=\"event.preventDefault()\" ondrop=\"event.preventDefault();o.textContent='got '+event.dataTransfer.getData('text/plain')\" style=\"margin-top:80px;width:200px;height:120px\">Done</div><p id=o></p>",
    )])
    .await
    else {
        return;
    };
    a.go("/").await;
    let out = a.ok("drag_native", json!({"target": "#c", "to": "Done"})).await;
    assert!(out.contains("got card-7"), "{out}");
    a.stop().await;
}

// `scroll` moves what can move, and does not claim to have moved what
// cannot. A page that shrank under a scrolled view is shown as it is.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scrolling_says_what_moved() {
    let Some(a) = Agent::on(&[
        (
            "/inner",
            "<style>body{margin:0;overflow:hidden}</style><div id=list aria-label=Orders style=\"height:300px;overflow:auto\"><div style=\"height:2000px\">Orders</div><button>Load more</button></div>",
        ),
        ("/short", "<p>Nothing below</p>"),
        ("/shrink", "<main><div style=\"height:9000px\">Long</div><button onclick=\"this.parentElement.innerHTML='<h1>Editing</h1>'\">Edit</button></main>"),
    ])
    .await
    else {
        return;
    };
    a.go("/inner").await;
    let out = a.ok("scroll", json!({"down": true, "pages": 2})).await;
    assert!(out.contains("Scrolled down the area \\\"Orders\\\""), "{out}");
    let top: f64 = {
        let r = a.js("String(document.getElementById('list').scrollTop)").await;
        r.chars().filter(char::is_ascii_digit).collect::<String>().parse().unwrap()
    };
    assert!(top >= 500.0, "{top}");
    a.go("/short").await;
    let out = a.ok("scroll", json!({"down": true})).await;
    assert!(out.contains("Nothing scrolled"), "{out}");
    a.go("/shrink").await;
    let out = a.ok("click", json!({"target": "Edit"})).await;
    assert!(out.contains("# Editing"), "{out}");
    a.stop().await;
}

// Inside frames and shadow roots, and a file input nobody can see: the same
// words reach them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn frames_shadow_roots_and_hidden_file_inputs_are_reached() {
    let Some(a) = Agent::on(&[
        (
            "/",
            "<iframe src=/inner width=500 height=120></iframe><div id=h></div><label>Receipt <input type=file style=\"opacity:0;width:1px\" onchange=\"o.textContent='got '+this.files[0].name\"></label><p id=o></p>\
             <script>const s=document.getElementById('h').attachShadow({mode:'open'});s.innerHTML='<button>Approve</button><i></i>';s.querySelector('button').onclick=()=>{s.querySelector('i').textContent='approved'}</script>",
        ),
        ("/inner", "<input aria-label=Note><button onclick=\"p.textContent='sent '+document.querySelector('input').value\">Send</button><p id=p></p>"),
    ])
    .await
    else {
        return;
    };
    a.go("/").await;
    a.ok("input", json!({"target": "Note", "text": "Lost badge"})).await;
    let out = a.ok("click", json!({"target": "Send"})).await;
    assert!(out.contains("sent Lost badge"), "{out}");
    let out = a.ok("click", json!({"target": "Approve"})).await;
    assert!(out.contains("approved"), "{out}");
    let file = a._data.path().join("bill.txt");
    std::fs::write(&file, "x").unwrap();
    let out = a.ok("upload_file", json!({"target": "Receipt", "path": file})).await;
    assert!(out.contains("got bill.txt"), "{out}");
    a.stop().await;
}

// An upload button that opens the system's dialog: the agent is told, and
// gives the file to the field behind it, in the page, never put into it, or
// in a frame. The person's own clicks open the dialog as ever.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_dialog_is_answered_with_a_file() {
    let pick = "const i=document.createElement('input');i.type='file';i.onchange=()=>o.textContent='got '+i.files[0].name;i.click()";
    let button = format!("<button onclick=\"{pick}\">Attach</button><p id=o>-</p>");
    let hidden = "<input id=f type=file style=\"display:none\" onchange=\"o.textContent='kept '+this.files[0].name\"><button onclick=\"f.click()\">Choose</button><p id=o>-</p>";
    let framed = "<iframe src=/loose width=400 height=150></iframe>";
    let many = "<label>Receipts <input type=file multiple onchange=\"o.textContent='got '+[...this.files].map(f=>f.name).join(', ')\"></label><p id=o>-</p>";
    let Some(a) = Agent::on(&[("/many", many), ("/loose", &button), ("/hidden", hidden), ("/framed", framed), ("/none", "<p>Nothing here</p>")]).await else {
        return;
    };
    let file = a._data.path().join("bill.txt");
    std::fs::write(&file, "x").unwrap();
    a.go("/loose").await;
    let out = a.ok("click", json!({"target": "Attach"})).await;
    assert!(out.contains("the page asks for a file: upload_file{path}"), "{out}");
    let out = a.ok("upload_file", json!({"path": file})).await;
    assert!(out.contains("got bill.txt"), "{out}");
    // Both in one call.
    a.go("/hidden").await;
    let steps = json!([{"action": "click", "params": {"target": "Choose"}}, {"action": "upload_file", "params": {"path": file}}]);
    let out = a.ok("batch", json!({"steps": steps})).await;
    assert!(out.contains("kept bill.txt"), "{out}");
    a.go("/framed").await;
    a.ok("click", json!({"target": "Attach"})).await;
    let out = a.ok("upload_file", json!({"path": file})).await;
    assert!(out.contains("got bill.txt"), "{out}");
    // Several at once, where the field takes several, and by name in a form.
    let more = a._data.path().join("bill two.txt");
    std::fs::write(&more, "y").unwrap();
    a.go("/many").await;
    let out = a.ok("upload_file", json!({"target": "Receipts", "path": [&file, &more]})).await;
    assert!(out.contains("got bill.txt, bill two.txt"), "{out}");
    let out = a.ok("fill", json!({"fields": {"Receipts": [&more, &file]}})).await;
    assert!(out.contains("got bill two.txt, bill.txt"), "{out}");
    a.go("/hidden").await;
    a.ok("click", json!({"target": "Choose"})).await;
    let out = a.no("upload_file", json!({"path": [&file, &more]})).await;
    assert!(out.contains("takes one file and 2 were given"), "{out}");
    a.go("/framed").await;
    // What was asked for on a page that is left is not asked for any more.
    a.ok("click", json!({"target": "Attach"})).await;
    a.go("/none").await;
    let out = a.no("upload_file", json!({"path": file})).await;
    assert!(out.contains("has not asked for a file"), "{out}");
    a.stop().await;
}

// Each tab has a console once it is asked for, with what it logged before.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_console_of_a_second_tab_is_there_when_asked_for() {
    let Some(a) = Agent::on(&[("/", "<p>One</p>"), ("/two", "<p>Two</p><script>console.log('from the second tab')</script>")]).await else {
        return;
    };
    a.go("/").await;
    a.ok("navigate", json!({"url": format!("{}/two", a.base), "new_tab": true})).await;
    let out = a.ok("console", json!({})).await;
    assert!(out.contains("from the second tab"), "{out}");
    a.stop().await;
}

// A control is listed once, by one number; a zoomed picture says how its
// pixels map to the coordinates a click takes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_number_to_a_control_and_one_scale_to_a_picture() {
    let Some(a) = Agent::on(&[(
        "/",
        "<style>body{margin:0}span{cursor:pointer;display:inline-block;width:40px;height:40px}</style><span title=Crop onclick=\"o.textContent='crop'\">x</span><span title=Flip onclick=\"o.textContent='flip'\">y</span><p id=o></p>",
    )])
    .await
    else {
        return;
    };
    let page = a.go("/").await;
    assert_eq!((page.matches("\"Crop\"").count(), page.matches("\"Flip\"").count()), (1, 1), "{page}");
    let out = a.ok("click", json!({"target": "Flip"})).await;
    assert!(out.contains("\nflip"), "{out}");
    let out = a.ok("shot", json!({"clip": "10,20,40,30", "scale": 4})).await;
    assert!(out.contains("viewport x = 10 + px/4, y = 20 + py/4"), "{out}");
    let out = a.ok("shot", json!({})).await;
    assert!(!out.contains("\"coordinates\""), "{out}");
    a.stop().await;
}

const LOGIN: &str = "<label>User<input id=u></label><label>Password<input id=p type=password></label>\
    <label>Shown<input id=s autocomplete=current-password></label><label>Password hint<input id=h></label>\
    <button onclick=\"document.getElementById('p').type='text'\">Show password</button>";

// What goes into a field the page marks as secret is dots in the reply, the
// history and the call as people see it; what goes elsewhere is not.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_typed_password_is_never_repeated() {
    let Some(a) = Agent::on(&[("/", LOGIN)]).await else { return };
    let out = a.go("/").await;
    let field = index_of(&out, "\"Password\"");
    let shown = |action: &str, params: Value| {
        let call = json!({"action": action, "params": params});
        async { a.hub.shown(&a.me, call).await.to_string() }
    };
    for (action, params) in [
        ("input", json!({"index": field, "text": "hunter2"})),
        ("input", json!({"target": "Password", "text": "hunter2"})),
        ("input", json!({"target": "Shown", "text": "hunter2"})),
        ("fill", json!({"fields": {"User": "ann", "Password": "hunter2"}})),
        ("batch", json!({"steps": [{"action": "click", "params": {"target": "Password"}}, {"action": "send_keys", "params": {"keys": "hunter2"}}]})),
    ] {
        let seen = shown(action, params.clone()).await;
        assert!(!seen.contains("hunter2") && seen.contains("••••••••"), "{action} {params}: {seen}");
        let out = a.ok(action, params).await;
        assert!(!out.contains("hunter2"), "{action}: {out}");
    }
    // The keyboard is in the password field now.
    let keys = json!({"keys": "hunter2"});
    assert!(!shown("send_keys", keys.clone()).await.contains("hunter2"));
    assert!(!a.ok("send_keys", keys).await.contains("hunter2"));
    let out = a.ok("click", json!({"target": "Show password"})).await + &a.ok("state", json!({})).await + &a.ok("history", json!({"n": 50})).await;
    assert!(!out.contains("hunter2"), "{out}");
    // The words around a field decide nothing.
    let hint = json!({"target": "Password hint", "text": "my first dog"});
    assert!(shown("input", hint.clone()).await.contains("my first dog"));
    assert!(a.ok("input", hint).await.contains("my first dog"));
    assert!(a.js("return document.getElementById('p').value").await.contains("hunter2"), "it was typed all the same");
    a.stop().await;
}

// The name of what a call hits is the page's, whatever the call says.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_is_shown_with_the_pages_own_names() {
    let Some(a) = Agent::on(&[("/", "<button>Confirm booking</button><button>Back</button><table><tr><td>Invoice 46<td><button>Delete</button><tr><td>Invoice 47<td><button>Delete</button></table>")]).await else { return };
    let i = index_of(&a.go("/").await, "Confirm booking");
    let call = a.hub.shown(&a.me, json!({"action": "click", "index": i})).await;
    assert_eq!(crate::render::browser::action_phrase(&call), "Click \"Confirm booking\"");
    // What a caller writes there itself is dropped.
    let forged = json!({"action": "click", "target": "Confirm", "@page": {"names": {"Confirm": "Back"}}});
    let call = a.hub.shown(&a.me, a.hub.placed(&a.me, &forged)).await;
    assert_eq!(crate::render::browser::action_phrase(&call), "Click \"Confirm booking\"");
    // Which of several it is stays readable.
    let call = a.hub.shown(&a.me, json!({"action": "click", "target": "Delete Invoice 47"})).await;
    assert_eq!(crate::render::browser::action_phrase(&call), "Click \"Delete\" (\"Delete Invoice 47\")");
    a.stop().await;
}

// The browser opens while the call that needs it is still being written.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_browser_that_is_wanted_soon_is_there_for_the_first_call() {
    let Some(a) = Agent::on(&[("/", "<h1>Here</h1>")]).await else { return };
    a.hub.begin(&a.me).expect("it has no window").await.unwrap();
    let pid = a.hub.state().instance().expect("it is open").pid();
    assert!(a.go("/").await.contains("# Here"));
    assert_eq!(a.hub.state().instance().map(|i| i.pid()), Some(pid));
    assert!(a.hub.begin(&a.me).is_none(), "it is open already");
    a.stop().await;
}

// A browser that went away is replaced by the next call, which says so, and
// what was meant for the old page is not done to the empty one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_closed_browser_is_opened_anew() {
    let Some(a) = Agent::on(&[("/", "<button>Buy</button>")]).await else { return };
    a.go("/").await;
    let close = || async {
        let inst = a.hub.state().instance().unwrap();
        let _ = inst.cdp().send("Browser.close", Value::Null, None).await;
        for _ in 0..100 {
            if !inst.is_alive() {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        panic!("the browser did not close");
    };
    close().await;
    let out = a.no("click", json!({"target": "Buy"})).await;
    assert!(out.contains("nothing done") && out.contains("the window was closed · opened a new one; its pages and logins are gone"), "{out}");
    let out = a.go("/").await;
    assert!(out.contains("button \"Buy\"") && !out.contains("opened a new one"), "told once: {out}");
    close().await;
    let out = a.go("/").await;
    assert!(out.contains("opened a new one") && out.contains("button \"Buy\""), "{out}");
    // The next session of the same conversation still has it.
    a.hub.carry_over(&a.me.id, "meccha-next");
    let next = Client::for_session("next");
    let r = a.hub.call(&next, &json!({"action": "state"})).await;
    assert!(!r.is_error && r.output.contains("button \"Buy\""), "{}", r.output);
    let r = a.hub.call(&next, &json!({"action": "stop"})).await;
    assert!(!r.is_error, "{}", r.output);
}

// Files of the folder open, with what belongs to them; nothing else does,
// however the page asks for it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_the_folders_own_files_open() {
    let Some(a) = Agent::on(&[("/", "<h1>Web</h1>")]).await else { return };
    let dir = tempfile::tempdir().unwrap();
    let root = meccha_sys::path::canonicalize(&dir.path()).unwrap();
    let (work, private) = (root.join("work"), root.join("private"));
    std::fs::create_dir_all(&work).unwrap();
    std::fs::create_dir_all(&private).unwrap();
    std::fs::write(private.join("key.html"), "<h1>TOPSECRET</h1>").unwrap();
    std::fs::write(work.join("app.js"), "document.getElementById('o').textContent = 'script ran'").unwrap();
    std::fs::write(work.join("two.html"), "<h1>Second file</h1>").unwrap();
    // (Windows lets only some people make links.)
    let linked = meccha_sys::fs::symlink(&private.join("key.html"), &work.join("link.html"));
    assert!(linked.is_ok() || cfg!(windows));
    let key = private.join("key.html").display().to_string();
    let page = format!(
        "<h1>My page</h1><p id=o></p><script src=app.js></script><a href=two.html>Two</a><a href='file://{key}'>Outside</a>\
         <a href='file://{key}' target=_blank>Popup</a><a href=link.html>Symlink</a><iframe src='file://{key}' width=300 height=200></iframe>"
    );
    std::fs::write(work.join("index.html"), page).unwrap();
    let files: crate::browser::net::files::MayOpen = {
        let work = work.clone();
        Arc::new(move |p| p.starts_with(&work))
    };
    let call = |action: &str, params: Value| {
        let call = json!({"action": action, "params": params});
        let files = files.clone();
        let a = &a;
        async move { a.hub.call_with(&a.me, &call, Some(may_open(files))).await }
    };
    let index = json!({"url": format!("file://{}/index.html", work.display())});
    let r = call("navigate", index.clone()).await;
    assert!(!r.is_error && r.output.contains("# My page") && r.output.contains("script ran") && !r.output.contains("TOPSECRET"), "{}", r.output);
    let r = call("click", json!({"target": "Two"})).await;
    assert!(!r.is_error && r.output.contains("# Second file"), "{}", r.output);
    let r = call("navigate", json!({"url": format!("file://{key}")})).await;
    assert!(r.is_error && r.output.contains("only files in the working folder") && !r.output.contains("TOPSECRET"), "{}", r.output);
    for way in ["Outside", "Symlink", "Popup"] {
        call("navigate", index.clone()).await;
        let clicked = call("click", json!({"target": way})).await.output;
        let mut seen = clicked + &call("state", json!({})).await.output;
        for t in a.hub.state().instance().unwrap().targets().iter().filter(|t| t.is_page()) {
            let id = &t.target_id[t.target_id.len() - 4..];
            seen += &call("switch", json!({"tab_id": id})).await.output;
            seen += &call("state", json!({})).await.output;
        }
        assert!(!seen.contains("TOPSECRET"), "{way}: {seen}");
    }
    call("navigate", index).await;
    let r = call("js", json!({"code": format!("location.href = 'file://{key}'; return 1")})).await;
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert!(!(r.output + &call("state", json!({})).await.output).contains("TOPSECRET"));
    a.stop().await;
}

// What Chrome itself refuses to load is told with Chrome's own reason, once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_the_browser_refused_comes_with_its_reason() {
    let Some(a) = Agent::on(&[("/", "<h1>Web</h1>")]).await else { return };
    let dir = tempfile::tempdir().unwrap();
    let work = meccha_sys::path::canonicalize(dir.path()).unwrap();
    std::fs::write(work.join("one.js"), "").unwrap();
    std::fs::write(work.join("two.js"), "").unwrap();
    std::fs::write(work.join("index.html"), "<h1>Game</h1><script type=module src=one.js></script><script type=module src=two.js></script><script src=gone.js></script>").unwrap();
    let files: crate::browser::net::files::MayOpen = {
        let work = work.clone();
        Arc::new(move |p| p.starts_with(&work))
    };
    let call = json!({"action": "navigate", "params": {"url": format!("file://{}{}/index.html", if cfg!(windows) { "/" } else { "" }, meccha_sys::path::shown(&work))}});
    let out = a.hub.call_with(&a.me, &call, Some(may_open(files))).await.output;
    assert!(out.contains("one.js failed: net::ERR_FAILED (Access to script from origin 'null' has been blocked by CORS policy: "), "{out}");
    assert!(out.contains("two.js failed: net::ERR_FAILED\n") && out.matches("CORS policy").count() == 1, "the same reason once: {out}");
    assert!(out.contains("gone.js failed: net::ERR_FILE_NOT_FOUND\n"), "{out}");
    a.stop().await;
}

// Input over time is answered with what the page showed meanwhile, by the
// time it happened, and what it did wrong.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn playing_shows_what_happens_over_time() {
    // As far in a second on a screen of 60 pictures a second as on one of 144.
    let game = "<canvas id=c width=600 height=300></canvas><script>let x=40,k=0,p;onkeydown=e=>{if(e.code=='ArrowRight')k=1;if(e.code=='KeyQ')k=2;if(e.key=='x')throw new Error('no such level')};onkeyup=()=>k=0;const g=c.getContext('2d');(function f(t){x+=k*.24*(t-(p??t)||0);p=t;g.fillStyle='#fff';g.fillRect(0,0,600,300);g.fillStyle='#c00';g.fillRect(x,100,40,40);requestAnimationFrame(f)})()</script>";
    let Some(a) = Agent::on(&[("/", game), ("/still", "<p>Nothing here</p>")]).await else { return };
    a.go("/").await;
    let r = a.call("play", json!({"steps": [{"action": "wait", "seconds": 0.3}, {"action": "key_hold", "key": "ArrowRight", "seconds": 0.8}, {"action": "key_press", "key": "x"}]})).await;
    assert!(!r.is_error, "{}", r.output);
    assert!(r.output.contains("ArrowRight") && r.output.contains("The page drew") && r.output.contains("no such level"), "{}", r.output);
    let sheet = image::open(r.image_path.expect("a film")).unwrap().to_rgb8();
    // The red square is somewhere else in the last picture than in the first.
    let reds: std::collections::BTreeSet<u32> = sheet.enumerate_pixels().filter(|(_, _, p)| p[0] > 150 && p[1] < 60 && p[2] < 60).map(|(x, _, _)| x / 8).collect();
    assert!(reds.len() > 12, "{reds:?} {}", r.output);
    // What the control did is said, also for a key held by itself, and which
    // keys the page knows were left out.
    assert!(r.output.contains("What each did") && r.output.contains("changed, with no one direction"), "{}", r.output);
    let held = a.ok("key_hold", json!({"key": "a", "seconds": 0.4})).await;
    assert!(held.contains("nothing changed") && held.contains("not pressed in this run"), "{held}");
    // What is asked of the page on the way is answered too, by its time.
    let ask = json!({"action": "evaluate", "code": "[x > 40, 'moved'.length].join('-')"});
    let asked = a.ok("play", json!({"steps": [{"action": "key_down", "key": "ArrowRight"}, {"action": "wait", "seconds": 0.4}, ask, {"action": "shot"}, {"action": "key_up", "key": "ArrowRight"}]})).await;
    assert!(asked.contains("true-5") && asked.contains("screenshot-"), "{asked}");
    let failed = a.no("play", json!({"steps": [{"action": "key_press", "key": "a"}, {"action": "key_press", "key": "nokey"}, {"action": "wait", "seconds": 5}]})).await;
    assert!(failed.contains("step 2"), "{failed}");
    a.no("play", json!({"steps": [{"nothing": 1}]})).await;
    a.go("/still").await;
    let still = a.ok("play", json!({"steps": [], "seconds": 0.5})).await;
    assert!(still.contains("Nothing on the page moved"), "{still}");
    a.stop().await;
}

// A page that takes a quarter of a second to draw is played on its own clock:
// what lasts a second lasts a second for it, by its frames, its timers and its
// `Date`, however long that takes here; one that is quick, in real time.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_slow_page_is_played_on_its_own_clock() {
    let game = |busy: u32| format!("<style>body{{margin:0}}#m{{width:20px;height:20px;background:#0a0;animation:m 4s linear infinite}}@keyframes m{{to{{transform:translateX(400px)}}}}</style>\
        <canvas id=c width=600 height=300></canvas><div id=m></div><script>const s={{x:0,n:0,ticks:0,late:0,on:false,t0:0,day:0,longest:0}},g=c.getContext('2d');let last=performance.now();\
        onkeydown=e=>{{if(e.code=='ArrowRight'&&!s.on){{s.on=true;s.t0=performance.now();s.day=Date.now();setTimeout(()=>s.late=performance.now()-s.t0,500);s.i=setInterval(()=>s.ticks++,100)}}}};onkeyup=()=>{{s.on=false;clearInterval(s.i);s.day=Date.now()-s.day}};\
        requestAnimationFrame(function f(t){{const dt=Math.min(performance.now()-last,50);s.longest=Math.max(s.longest,t-last);last=performance.now();s.n++;if(s.on)s.x+=dt*.1;\
        g.fillStyle='#111';g.fillRect(0,0,600,300);g.fillStyle='#d33';g.fillRect(s.x,100,40,40);const e=Date.now()+{busy};while(Date.now()<e&&{busy});requestAnimationFrame(f)}})</script>");
    // Busy by the count of what it does, not by a clock.
    let heavy = game(0).replace("const e=Date.now()+0;while(Date.now()<e&&0);", "for(let i=0,z=0;i<6e7;i++)z+=i%7;for(let i=0,z=0;i<6e7;i++)z+=i%5;for(let i=0,z=0;i<6e7;i++)z+=i%3;");
    // A video goes by a clock nobody can hold.
    let film = heavy.replace("<script>", "<video id=v muted></video><script>").replace("</script>", ";v.srcObject=c.captureStream();v.play()</script>");
    // Busy, but nothing on it goes on by itself.
    let form = "<input id=i><script>setInterval(()=>{const e=Date.now()+200;while(Date.now()<e);},0)</script>";
    let Some(a) = Agent::on(&[("/heavy", &heavy), ("/quick", &game(0)), ("/film", &film), ("/form", form)]).await else { return };
    let play = json!({"clock": "own", "steps": [{"action": "wait", "seconds": 0.5}, {"action": "key_hold", "key": "ArrowRight", "seconds": 1}, {"action": "evaluate", "code": "JSON.stringify([s.x,s.ticks,s.late,s.day])"}, {"action": "shot"},
        {"action": "evaluate", "code": "new Promise(r => { const n = s.n, i = setInterval(() => { if (s.n > n + 20) { clearInterval(i); r(); } }, 50); }).then(() => 'waited')"},
        {"action": "evaluate", "code": "m.style.animation = 'none'; m.offsetWidth; m.style.animation = 'm 4s linear infinite'; 1"}, {"action": "wait", "seconds": 1}, {"action": "evaluate", "code": "m.style.animationPlayState = 'paused'; 1"},
        {"action": "wait", "seconds": 0.5}, {"action": "evaluate", "code": "'far ' + Math.round(m.getBoundingClientRect().x)"}, {"action": "evaluate", "code": "m.style.animationPlayState = 'running'; 1"}], "seconds": 0.5});
    a.go("/heavy").await;
    let r = a.call("play", play).await;
    assert!(!r.is_error && r.output.contains("on the page's own clock") && r.output.contains("screenshot-") && r.output.contains("\"waited\""), "{}", r.output);
    let list = |out: &str| -> Vec<f64> {
        let at = out.find("[\\\"").or_else(|| out.find("\"[")).unwrap_or_else(|| panic!("{out}"));
        out[at..].trim_start_matches(['"', '[']).split(']').next().unwrap().split(',').map(|n| n.trim().parse().unwrap_or_else(|_| panic!("{out}"))).collect()
    };
    let v = list(&r.output);
    assert!((v[0] - 100.0).abs() < 8.0 && (9.0..=11.0).contains(&v[1]) && (v[2] - 500.0).abs() < 40.0 && (v[3] - 1000.0).abs() < 80.0, "{v:?} {}", r.output);
    // An animation of its style: from its start, and not while it is halted.
    let far: f64 = r.output.split("far ").filter_map(|t| t.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()).next().unwrap_or(-1.0);
    assert!((far - 100.0).abs() < 8.0, "{far} {}", r.output);
    // The same in a batch, and in a wait while a key is still down.
    let x = async || -> f64 { list(&a.js("JSON.stringify([s.x])").await)[0] };
    let was = x().await;
    let r = a.ok("batch", json!({"steps": [{"action": "key_down", "key": "ArrowRight"}, {"action": "wait", "seconds": 1.5}, {"action": "key_up", "key": "ArrowRight"}]})).await;
    let on = x().await - was;
    // To the step: a key takes no time of the page's, however busy the machine.
    assert!(r.contains("went by its own clock: 1.5 s") && (on - 150.0).abs() < 6.0, "{on} {r}");
    let r = a.ok("batch", json!({"steps": [{"action": "key_down", "key": "ArrowRight"}, {"action": "key_up", "key": "ArrowRight"}, {"action": "wait", "seconds": 0.1}]})).await;
    assert!(!r.contains("own clock"), "nothing is held while time passes: {r}");
    a.ok("key_down", json!({"key": "ArrowRight"})).await;
    let was = x().await;
    let r = a.ok("wait", json!({"seconds": 1, "timeout": 9})).await;
    let on = x().await - was;
    a.ok("key_up", json!({"key": "ArrowRight"})).await;
    // Around it the page draws some frames of its own, the key still down.
    assert!(r.contains("own clock: 1.0 s") && (90.0..220.0).contains(&on), "{on} {r}");
    // Afterwards it goes on by itself, its clock without a leap, its style too.
    let read = async || -> Vec<f64> { list(&a.js("JSON.stringify([s.n,s.longest,setTimeout.toString().includes('native')?1:0,document.getAnimations()[0].playState=='running'?1:0])").await) };
    let before = read().await;
    a.ok("wait", json!({"seconds": 2})).await;
    let after = read().await;
    assert!(after[0] > before[0] && after[1] < 3000.0 && after[2] == 1.0 && after[3] == 1.0, "{before:?} {after:?}");
    a.go("/quick").await;
    let r = a.ok("play", json!({"steps": [{"action": "wait", "seconds": 0.3}]})).await;
    assert!(r.contains("The page drew") && !r.contains("own clock"), "{r}");
    let r = a.ok("batch", json!({"steps": [{"action": "key_down", "key": "ArrowRight"}, {"action": "wait", "seconds": 1}, {"action": "key_up", "key": "ArrowRight"}]})).await;
    assert!(!r.contains("own clock"), "{r}");
    a.go("/form").await;
    for (action, params) in [("batch", json!({"steps": [{"action": "key_down", "key": "Shift"}, {"action": "wait", "seconds": 0.5}, {"action": "key_up", "key": "Shift"}]})), ("key_hold", json!({"key": "Shift", "seconds": 0.5}))] {
        let r = a.ok(action, params).await;
        assert!(!r.contains("own clock"), "{r}");
    }
    a.go("/film").await;
    a.ok("wait", json!({"seconds": 1})).await;
    let r = a.ok("play", json!({"steps": [{"action": "wait", "seconds": 0.5}]})).await;
    assert!(r.contains("could not be played on its own clock, because a video or sound on it keeps its own time: this is real time") && r.contains("The page drew"), "{r}");
    a.stop().await;
}

// A page so slow that it does not answer for a while is the one that needs its
// own clock most: it is waited for, and no other reason is made up.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_that_answers_late_is_still_played_on_its_own_clock() {
    let page = "<canvas id=c width=300 height=200></canvas><script>let x=0,on=false,last=performance.now();const g=c.getContext('2d');onkeydown=()=>on=true;onkeyup=()=>on=false;\
        requestAnimationFrame(function f(){const dt=Math.min(performance.now()-last,50);last=performance.now();if(on)x+=dt*.1;g.fillStyle='#111';g.fillRect(0,0,300,200);g.fillStyle='#d33';g.fillRect(x,50,20,20);requestAnimationFrame(f)})</script>";
    let Some(a) = Agent::on(&[("/", page)]).await else { return };
    a.go("/").await;
    a.ok("wait", json!({"seconds": 0.2})).await;
    a.js("setTimeout(()=>{const e=Date.now()+30000;while(Date.now()<e);},400);1").await;
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;
    let r = a.ok("play", json!({"clock": "own", "steps": [{"action": "key_hold", "key": "ArrowRight", "seconds": 1}, {"action": "evaluate", "code": "'at ' + Math.round(x)"}]})).await;
    assert!(r.contains("on the page's own clock") && !r.contains("a video or sound"), "{r}");
    let at = |r: &str| -> f64 { r.split("\"at ").nth(1).and_then(|p| p.split('"').next()?.parse().ok()).unwrap_or(-1.0) };
    assert!((90.0..125.0).contains(&at(&r)), "{} {r}", at(&r));
    // The figure is small: it moved all the same, and where is said.
    assert!(r.contains("- key_hold ArrowRight: only something small changed, ") && !r.contains("nothing changed"), "{r}");
    // Given up on, it is played in real time: what was asked of it before may
    // not make it stand still then.
    *a.hub.state().ext::<meccha_browser::capture::rest::Long>().0.lock().unwrap() = std::time::Duration::from_secs(1);
    a.go("/").await;
    a.js("setTimeout(()=>{const e=Date.now()+22000;while(Date.now()<e);},400);1").await;
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;
    let r = a.ok("play", json!({"clock": "own", "steps": [{"action": "wait", "seconds": 4}, {"action": "key_hold", "key": "ArrowRight", "seconds": 1}, {"action": "evaluate", "code": "'at ' + Math.round(x)"}]})).await;
    assert!(r.contains("because it did not answer for 1 s: this is real time"), "{r}");
    assert!((60.0..180.0).contains(&at(&r)), "it stood still: {} {r}", at(&r));
    a.stop().await;
}

// A length by the names other tools give it is that length, and a step that
// cannot be done says why, whatever it is asked in.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_length_by_another_name_counts_and_a_step_says_why_it_failed() {
    let page = "<div id=o></div><script>let t=0;onkeydown=e=>{if(!e.repeat)t=performance.now()};onkeyup=e=>o.textContent=e.key+' '+Math.round(performance.now()-t)</script>";
    let Some(a) = Agent::on(&[("/", page)]).await else { return };
    a.go("/").await;
    for params in [json!({"key": "a", "duration": 0.4}), json!({"keys": "a", "ms": 400}), json!({"keys": ["a"], "duration_ms": 400})] {
        let r = a.ok("key_hold", params.clone()).await;
        let held: f64 = a.js("o.textContent.split(' ')[1]").await.split(|c: char| !c.is_ascii_digit()).find_map(|n| n.parse().ok()).unwrap_or(-1.0);
        assert!((380.0..950.0).contains(&held), "{params}: held {held} ms\n{r}");
    }
    for (params, s) in [(json!({"ms": 200}), "0.2"), (json!({"milliseconds": "200"}), "0.2"), (json!({"duration": 0.2}), "0.2"), (json!({"duration": 1200}), "1.2"), (json!({"secs": 0.2}), "0.2")] {
        let r = a.ok("wait", params.clone()).await;
        assert!(r.contains(&format!("Waited {s} s")), "{params}: {r}");
        assert_eq!(r.contains(&format!("was read as {s} s; seconds: {s} says it plainly")), params.get("duration").is_some(), "{params}: {r}");
    }
    // With nothing but a time limit, that is how long; a length goes before it.
    let r = a.hub.call(&a.me, &json!({"action": "wait", "timeout": 1})).await.output;
    assert!(r.contains("Waited 1 s") && r.contains("timeout 1 was read as 1 s"), "{r}");
    let r = a.hub.call(&a.me, &json!({"action": "wait", "seconds": 0.2, "timeout": 9})).await.output;
    assert!(r.contains("Waited 0.2 s") && !r.contains("was read as"), "{r}");
    let r = a.hub.call(&a.me, &json!({"action": "wait", "for": "Never", "timeout": 1})).await.output;
    assert!(r.contains("did not appear within 1 s"), "{r}");
    // Why a step failed is told by all that take steps, and one that did
    // nothing is not shown as if it had.
    let r = a.no("key_hold", json!({"seconds": 0.2})).await;
    assert!(r.contains("key: Field required") && !r.contains("step 1") && !r.contains("Filmed"), "{r}");
    let bad = [json!({"action": "key_hold", "seconds": 0.2}), json!({"action": "key_down"}), json!({"action": "mouse_click", "x": 5}), json!({"action": "evaluate", "code": "nowhere.x"}), json!({"action": "click", "target": "Nothing like it"}), json!({"action": "no_such_thing"}), json!({"action": "wait", "for": "Never", "seconds": 0.1}), json!({"action": "touch_tap"})];
    for clock in ["real", "own"] {
        for step in &bad {
            let r = a.no("play", json!({"clock": clock, "steps": [step, {"action": "wait", "seconds": 0.1}]})).await;
            let why = r.split("\"error\":\"step 1: ").nth(1).and_then(|w| w.split("\",\"").next()).unwrap_or("");
            assert!(why.len() > 12 && !why.contains("no reason") && r.contains("\"not_run\":1") && r.contains("Filmed") == (step["action"] == "wait"), "{clock} {step}: {r}");
        }
        let r = a.no("play", json!({"clock": clock, "steps": [{"action": "key_down", "key": "b"}, {"action": "wait", "seconds": 0.2}, {"action": "key_hold", "seconds": 0.2}, {"action": "key_up", "key": "b"}], "seconds": 0})).await;
        assert!(r.contains("step 3: ") && r.contains("key: Field required") && r.contains("was let go") && r.contains("(failed)") && !r.contains("- key_hold"), "{r}");
        let from = std::time::Instant::now();
        while !a.js("o.textContent").await.contains("b ") {
            assert!(from.elapsed().as_secs() < 10, "b is still down");
        }
        a.js("o.textContent=''").await;
    }
    for step in &bad {
        let r = a.no("batch", json!({"steps": [{"action": "wait", "seconds": 0.05}, step, {"action": "wait", "seconds": 0.1}]})).await;
        let why = r.split("\"error\":\"step 2: ").nth(1).and_then(|w| w.split("\",\"").next()).unwrap_or("");
        assert!(why.len() > 12 && !why.contains("no reason") && r.contains("\"not_run\":1"), "{step}: {r}");
    }
    a.stop().await;
}

// A page that reads its own picture back is drawn in every step, and that can
// take long: how far it is can be seen, and who stops it gets what there is.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_long_play_says_how_far_it_is_and_hands_back_what_it_has_when_stopped() {
    use crate::{agent::AgentEvent, tools::so_far};
    let page = "<style>body{margin:0}</style><canvas id=c width=600 height=300></canvas><script>const s={on:0,ups:0,n:0},g=c.getContext('webgl'),p=new Uint8Array(4);onkeydown=()=>s.on=1;onkeyup=()=>{s.on=0;s.ups++};\
        requestAnimationFrame(function f(){s.n++;for(let i=0,z=0;i<6e7;i++)z+=i%7;for(let i=0,z=0;i<6e7;i++)z+=i%5;for(let i=0,z=0;i<6e7;i++)z+=i%3;g.clearColor(s.n%60/60,.4,.2,1);g.clear(g.COLOR_BUFFER_BIT);g.readPixels(0,0,1,1,g.RGBA,g.UNSIGNED_BYTE,p);requestAnimationFrame(f)})</script>";
    let Some(a) = Agent::on(&[("/", page)]).await else { return };
    a.go("/").await;
    let work = tempfile::tempdir().unwrap();
    let mut ctx = crate::agent::tests::mock_agent(work.path(), "http://127.0.0.1:9", 100_000).tool_context();
    let held = [("play", json!({"clock": "own", "steps": [{"action": "evaluate", "code": "'began'"}, {"action": "wait", "seconds": 0.5}, {"action": "key_hold", "key": "ArrowRight", "seconds": 30}, {"action": "evaluate", "code": "'never'"}]})),
        ("batch", json!({"steps": [{"action": "key_down", "key": "ArrowRight"}, {"action": "wait", "seconds": 60}, {"action": "key_up", "key": "ArrowRight"}]})),
        ("play", json!({"clock": "real", "steps": [{"action": "evaluate", "code": "'began'"}, {"action": "key_hold", "key": "ArrowRight", "seconds": 25}, {"action": "evaluate", "code": "'never'"}]}))];
    for (nth, (action, params)) in held.into_iter().enumerate() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        ctx.event_tx = Some(tx);
        let input = json!({"action": action, "params": params});
        let mut lines: Vec<String> = Vec::new();
        {
            let call = so_far::watched(&ctx, a.hub.call(&a.me, &input));
            let far = async {
                while let Some(e) = rx.recv().await {
                    let AgentEvent::ToolProgress { tail, .. } = e else { continue };
                    lines.extend(tail);
                    if lines.last().and_then(|l| l.strip_prefix("played ")?.split(' ').next()?.parse::<f64>().ok()).is_some_and(|at| at > 1.5) {
                        break;
                    }
                }
            };
            tokio::select! { r = call => panic!("{action} was not stopped: {}", r.output), _ = far => {} }
        }
        assert!(lines.len() > 1 && lines.last().unwrap().contains(" s of about "), "{lines:?}");
        let cut = ctx.state.so_far.take().expect("nothing was handed back");
        assert!(cut.text.contains(if nth == 2 { "were played in real time" } else { "were played on the page's own clock" }) && cut.text.contains("Stopped in: ") && !cut.text.contains("never"), "{}", cut.text);
        assert_eq!((cut.picture.as_ref().is_some_and(|p| image::open(p).is_ok()), cut.text.contains("began")), (nth != 1, nth != 1), "{}", cut.text);
        assert!(ctx.state.so_far.take().is_none());
        // The page is free again at once, and nothing stays pressed.
        let from = std::time::Instant::now();
        loop {
            let now = a.js("JSON.stringify([s.on,s.ups])").await;
            if now.contains(&format!("[0,{}]", nth + 1)) {
                break;
            }
            assert!(from.elapsed().as_secs() < 15, "{action}: {now}");
        }
    }
    // One that runs to its end leaves nothing behind.
    so_far::watched(&ctx, a.hub.call(&a.me, &json!({"action": "play", "params": {"clock": "own", "steps": [{"action": "wait", "seconds": 0.2}], "seconds": 0}}))).await;
    assert!(ctx.state.so_far.take().is_none());
    a.stop().await;
}

// What nobody looks at is not drawn on the way, and what is looked at is the
// same as when it is; a page whose card remembers its last frame is drawn whole.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_played_short_shows_what_it_shows_played_whole() {
    let page = |frame: &str| format!("<style>body{{margin:0}}</style><canvas id=c width=400 height=300></canvas><script>const g=c.getContext('webgl');\
        const P=(f)=>{{const p=g.createProgram();for(const [k,s] of [[g.VERTEX_SHADER,'attribute vec2 p;varying vec2 u;void main(){{u=p*.5+.5;gl_Position=vec4(p,0,1);}}'],[g.FRAGMENT_SHADER,'precision highp float;varying vec2 u;uniform sampler2D a;uniform float t;void main(){{'+f+'}}']]){{const x=g.createShader(k);g.shaderSource(x,s);g.compileShader(x);g.attachShader(p,x)}}g.bindAttribLocation(p,0,'p');g.linkProgram(p);return p}};\
        g.bindBuffer(g.ARRAY_BUFFER,g.createBuffer());g.bufferData(g.ARRAY_BUFFER,new Float32Array([-1,-1,3,-1,-1,3]),g.STATIC_DRAW);g.enableVertexAttribArray(0);g.vertexAttribPointer(0,2,g.FLOAT,false,0,0);\
        const B=[0,1].map(()=>{{const t=g.createTexture();g.bindTexture(g.TEXTURE_2D,t);g.texImage2D(g.TEXTURE_2D,0,g.RGBA,256,256,0,g.RGBA,g.UNSIGNED_BYTE,null);for(const k of [g.TEXTURE_MIN_FILTER,g.TEXTURE_MAG_FILTER])g.texParameteri(g.TEXTURE_2D,k,g.LINEAR);for(const k of [g.TEXTURE_WRAP_S,g.TEXTURE_WRAP_T])g.texParameteri(g.TEXTURE_2D,k,g.CLAMP_TO_EDGE);const f=g.createFramebuffer();g.bindFramebuffer(g.FRAMEBUFFER,f);g.framebufferTexture2D(g.FRAMEBUFFER,g.COLOR_ATTACHMENT0,g.TEXTURE_2D,t,0);return {{t,f}}}});\
        const draw=(p,into,from,t)=>{{g.useProgram(p);g.bindFramebuffer(g.FRAMEBUFFER,into&&into.f);g.viewport(0,0,into?256:400,into?256:300);g.bindTexture(g.TEXTURE_2D,from&&from.t);g.uniform1f(g.getUniformLocation(p,'t'),t);g.drawArrays(g.TRIANGLES,0,3)}};\
        const show=P('gl_FragColor=vec4(texture2D(a,u).rgb,1.);');let n=0;{frame};window.begin=()=>requestAnimationFrame(function f(){{n++;frame();requestAnimationFrame(f)}})</script>");
    let scene = page("const made=P('vec2 q=u-.5-.3*vec2(sin(t/20.),cos(t/31.));gl_FragColor=vec4(step(dot(q,q),.02),u,1.);');const frame=()=>{draw(made,B[0],null,n);draw(show,null,B[0],n)}");
    let pond = page("const flows=P('vec2 q=u-.5-.3*vec2(sin(t/9.),cos(t/7.));vec4 o=texture2D(a,u);gl_FragColor=vec4(max(o.r*.99,step(dot(q,q),.004)),o.g*.98+.01*u.x,0.,1.);');const frame=()=>{draw(flows,B[1-n%2],B[n%2],n);draw(show,null,B[1-n%2],n)}");
    // Drawn once, late, from what is drawn in every frame and left out on the way.
    let once = page("const made=P('gl_FragColor=vec4(step(abs(u.x-.5),.2+t/900.),u,1.);');const frame=()=>{draw(made,B[0],null,n);if(n==40)draw(show,B[1],B[0],n);draw(show,null,B[1],n)}");
    let Some(a) = Agent::on(&[("/scene", &scene), ("/pond", &pond), ("/once", &once)]).await else { return };
    for at in ["/scene", "/pond", "/once"] {
        let mut seen = Vec::new();
        for clock in ["whole", "own"] {
            a.go(at).await;
            let r = a.ok("play", json!({"clock": clock, "steps": [{"action": "evaluate", "code": "begin(); 1"}, {"action": "wait", "seconds": 2}, {"action": "evaluate", "code": "const o = document.createElement('canvas').getContext('2d'); o.drawImage(c, 0, 0); 'read back'"}, {"action": "wait", "seconds": 0.5}, {"action": "shot"}, {"action": "evaluate", "code": "'n=' + n"}]})).await;
            let path = r.split("\"path\":\"").filter_map(|p| p.split('"').next()).find(|p| p.contains("screenshot-")).unwrap_or_else(|| panic!("{r}"));
            let count = |after: &str| r.split(after).skip(1).find_map(|t| t.split(|c: char| !c.is_ascii_digit()).next()?.parse::<u32>().ok()).unwrap_or_else(|| panic!("{r}"));
            seen.push((image::open(path).unwrap().to_rgb8(), count("n="), count("thirtieth of a second, "), r));
        }
        let (whole, own) = (&seen[0], &seen[1]);
        assert_eq!(whole.0.dimensions(), own.0.dimensions());
        let apart = whole.0.pixels().zip(own.0.pixels()).filter(|(a, b)| (0..3).any(|c| a[c].abs_diff(b[c]) > 24)).count();
        let lit = whole.0.pixels().filter(|p| p[0] > 200 && p[2] < 250).count();
        let doubt = |r: &str| r.contains("may lack something");
        assert!(whole.1 == own.1 && lit > 100 && !doubt(&whole.3), "{at}: {} {} {lit}\n{}", whole.1, own.1, whole.3);
        assert!(if at == "/once" { doubt(&own.3) } else { apart < 40 && !doubt(&own.3) }, "{at}: {apart}\n{}", own.3);
        assert!(own.2 * 2 < whole.2 && whole.2 > 50, "{} {}", own.3, whole.3);
        assert_eq!(own.3.contains("each frame builds on the one before"), at == "/pond", "{}", own.3);
    }
    a.stop().await;
}

// A look shows the page as it stands, with what was run on it and the keys
// held. A moment asked for is taken from a copy, on which that is run too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_held_moment_leaves_the_page_in_play_alone() {
    let game = "<style>body{margin:0;background:#111}</style><canvas id=c width=600 height=300></canvas><script>\
        window.s={frames:0,down:{},ups:0,blurs:0,ink:'#c33'};const x=c.getContext('2d');localStorage.runs=1+(+localStorage.runs||0);\
        addEventListener('keydown',e=>s.down[e.key]=true);addEventListener('keyup',e=>{s.down[e.key]=false;s.ups++});addEventListener('blur',()=>s.blurs++);\
        (function f(){s.frames++;x.fillStyle='#111';x.fillRect(0,0,600,300);x.fillStyle=s.ink;x.fillRect(s.frames%500,100,60,60);requestAnimationFrame(f)})()</script>";
    let Some(a) = Agent::on(&[("/", game)]).await else { return };
    a.go("/").await;
    let ink = |out: &str| {
        let path = out.split("\"path\":\"").nth(1).and_then(|r| r.split('"').next()).unwrap_or_else(|| panic!("{out}"));
        let img = image::open(path).unwrap().into_rgb8();
        let has = |want: [u8; 3]| img.pixels().any(|p| (0..3).all(|c| p[c].abs_diff(want[c]) < 24));
        (has([0xcc, 0x33, 0x33]), has([0x33, 0xcc, 0x33]))
    };
    let out = a.ok("shot", json!({})).await;
    assert!(out.contains("as it stands now") && ink(&out) == (true, false), "{out}");
    let out = a.ok("screenshot", json!({})).await;
    assert!(out.contains("as it stands now") && ink(&out) == (true, false), "by its other name: {out}");
    // Between other steps, and under a name of its own, it says so too.
    let out = a.ok("batch", json!({"steps": [{"action": "wait", "seconds": 0.2}, {"action": "screenshot"}]})).await;
    assert!(out.contains("moves by itself"), "{out}");
    let out = a.ok("screenshot", json!({"file_name": "mine.png"})).await;
    assert!(out.contains("moves by itself"), "{out}");
    let out = a.ok("shot", json!({"at": 1})).await;
    assert!(out.contains("clock held") && !out.contains("run on the copy") && ink(&out) == (true, false), "{out}");
    a.ok("evaluate", json!({"code": "s.ink = '#3c3'"})).await;
    let out = a.ok("shot", json!({})).await;
    assert!(out.contains("as it stands now") && ink(&out) == (false, true), "{out}");
    let out = a.ok("shot", json!({"at": 1})).await;
    assert!(out.contains("run on the copy too") && ink(&out) == (false, true), "{out}");
    let own = a.js("JSON.stringify([s.ups, s.blurs, localStorage.runs, document.hidden])").await;
    assert!(own.contains("[0,0,\\\"1\\\",false]"), "{own}");
    assert_eq!(a.ok("tabs", json!({})).await.matches("tab_id").count(), 1);
    // In play: the page itself, its key still down, and on it goes.
    a.ok("key_down", json!({"key": "w"})).await;
    let out = a.ok("shot", json!({"at": 1})).await;
    assert!(!out.contains("clock held") && out.contains("not the moment asked for: the page was played with"), "{out}");
    let frames = async || a.js("s.frames").await.chars().filter(char::is_ascii_digit).collect::<String>().parse::<u64>().unwrap();
    let before = frames().await;
    a.ok("wait", json!({"seconds": 1})).await;
    assert!(frames().await > before + 3, "it runs on");
    let own = a.js("JSON.stringify([s.down.w, s.ups, s.blurs])").await;
    assert!(own.contains("[true,0,0]"), "{own}");
    a.ok("key_up", json!({"key": "w"})).await;
    a.stop().await;
}

// Nobody looks at the page while the model thinks: its drawing and its clock
// stand, nothing else does, and what it goes on from is where it was.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_rests_between_two_calls() {
    let game = "<canvas id=c></canvas><script>window.s={frames:0,longest:0,ticks:0,down:false,ups:0};let last=performance.now();\
        addEventListener('keydown',()=>s.down=true);addEventListener('keyup',()=>{s.down=false;s.ups++});setInterval(()=>s.ticks++,50);\
        requestAnimationFrame(function f(t){s.frames++;s.longest=Math.max(s.longest,performance.now()-last,t-last);last=performance.now();requestAnimationFrame(f)})</script>";
    let Some(a) = Agent::on(&[("/", game), ("/quiet", "<p>Quiet</p>")]).await else { return };
    a.go("/").await;
    let read = async || -> (f64, f64, f64, bool, f64, String) {
        let out = a.js("[s.frames,s.longest,s.ticks,s.down,s.ups]").await;
        let list = out.split("\"result\":").nth(1).and_then(|r| r.split(']').next()).unwrap_or_else(|| panic!("{out}"));
        let v: Vec<Value> = serde_json::from_str(&format!("{list}]")).unwrap();
        (v[0].as_f64().unwrap(), v[1].as_f64().unwrap(), v[2].as_f64().unwrap(), v[3] == true, v[4].as_f64().unwrap(), out)
    };
    a.ok("wait", json!({"seconds": 1})).await;
    let before = read().await;
    a.ok("key_down", json!({"key": "w"})).await;
    let mut said = Vec::new();
    for _ in 0..2 {
        tokio::time::sleep(std::time::Duration::from_millis(3000)).await;
        said.push(read().await.5);
    }
    let after = read().await;
    let ran = 6.0 * before.0;
    assert!(after.0 - before.0 < ran / 3.0, "{before:?} {after:?}");
    assert!(after.2 - before.2 > 60.0, "its timers went on: {before:?} {after:?}");
    assert!(after.1 < 2500.0, "its clock does not jump: {after:?}");
    assert!(after.3 && after.4 == 0.0, "the key is still down: {after:?}");
    let told = |s: &String| s.contains("stood still") && s.contains("`wait` lets it run");
    assert!(said.iter().filter(|s| told(s)).count() <= 1 && said.iter().chain([&before.5]).any(told), "said once: {said:?} {}", before.5);
    // It runs while it is waited for.
    a.ok("wait", json!({"seconds": 2})).await;
    assert!(read().await.0 - after.0 > before.0, "{before:?} {after:?}");
    // Someone watches: it goes on.
    let film = meccha_browser::stream::stream_state(a.hub.state());
    let watcher = film.cast.new_token();
    film.cast.add_client(watcher);
    let from = read().await.0;
    tokio::time::sleep(std::time::Duration::from_millis(2000)).await;
    assert!(read().await.0 - from > before.0 / 2.0);
    film.cast.discard_client(watcher);
    a.go("/quiet").await;
    assert!(!a.js("document.title").await.contains("stood still"));
    a.stop().await;
}

// A page that broke says so in the next result, whatever was asked, without
// anybody asking for its console.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_went_wrong_on_a_page_stands_in_the_result() {
    let broken = "<button onclick='window.gone.x()'>Go</button><script>console.warn('only a warning');console.error('Shader broke:','uTime')</script>";
    let gl = "<canvas id=c></canvas><script>const g=c.getContext('webgl');if(g){const s=g.createShader(g.FRAGMENT_SHADER);\
        g.shaderSource(s,'void main(){gl_FragColor=vec4(uTime);}');g.compileShader(s);console.error('Shader Error',g.getShaderInfoLog(s))}else console.error('uTime')</script>";
    let pages = [
        ("/", broken),
        ("/gl", gl),
        ("/late", "<p>Late</p><script>setInterval(()=>console.error('of the old page'),20)</script>"),
        ("/many", "<p>Many</p><script>for(let i=0;i<9;i++)console.error('fault '+i)</script>"),
        ("/quiet", "<p>Quiet</p>"),
    ];
    let Some(a) = Agent::on(&pages).await else { return };
    let out = a.go("/").await;
    assert!(out.contains("Shader broke: uTime") && !out.contains("only a warning"), "{out}");
    let out = a.js("1+1").await;
    assert!(!out.contains("Errors this page"), "said once: {out}");
    let out = a.js("for(let i=0;i<4;i++)document.querySelector('button').click();1").await;
    assert!(out.contains("TypeError") && out.contains("(4 times)"), "{out}");
    let out = a.js("document.querySelector('button').click();1").await;
    assert!(out.contains("(as before, 1 more)"), "{out}");
    // Loaded again it is told whole again.
    assert!(a.go("/").await.contains("Shader broke: uTime"));
    assert!(a.go("/gl").await.contains("uTime"));
    let out = a.go("/many").await;
    assert!(out.contains("fault 2") && !out.contains("fault 3") && out.contains("(6 more: `console` shows them)"), "{out}");
    a.go("/late").await;
    let out = a.go("/quiet").await;
    assert!(!out.contains("of the old page"), "{out}");
    let out = a.ok("navigate", json!({"url": format!("{}/many", a.base), "new_tab": true})).await;
    assert!(out.contains("fault 0"), "another tab: {out}");
    a.stop().await;
}

// A page that draws through WebGL and never asks whether that worked says
// nothing when it did not. The browser does, and the compiler has the line.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_the_browser_says_of_a_drawing_gone_wrong_is_told_once() {
    let page = |fragment: &str, more: &str| {
        format!(
            "<canvas id=c width=300 height=200></canvas><script>const g=c.getContext('webgl'),V='attribute vec2 a;varying vec3 v;void main(){{v=vec3(1.);gl_Position=vec4(a,0.,1.);}}',all=[];\
             const make=(...t)=>{{const p=g.createProgram();t.forEach((t,i)=>{{const s=g.createShader(i?g.FRAGMENT_SHADER:g.VERTEX_SHADER);g.shaderSource(s,t);g.compileShader(s);g.attachShader(p,s)}});g.linkProgram(p);return p}};\
             const F=`{fragment}`;if(g)all.push(make(V,F));{more}\
             (function f(){{if(g){{g.clear(g.COLOR_BUFFER_BIT);if(all[0]){{g.useProgram(all[0]);g.drawArrays(g.TRIANGLES,0,3)}}if(all[1]){{g.useProgram(all[1]);g.drawArrays(g.TRIANGLES,0,3)}}}}requestAnimationFrame(f)}})()</script>"
        )
    };
    let good = "precision mediump float;\nvoid main(){\n  gl_FragColor=vec4(1.);\n}";
    let bad = "precision mediump float;\nvoid main(){\n  float edge=smoothstep(0,0.14,0.1);\n  gl_FragColor=vec4(edge);\n}";
    let apart = "precision mediump float;varying vec4 v;void main(){gl_FragColor=v;}";
    let many = "for(let i=0;i<17;i++){const s=document.createElement('canvas');document.body.append(s);s.getContext('webgl')}";
    let (fine, broken, unlinked, lost) = (page(good, ""), page(bad, ""), page(apart, ""), page(good, many));
    let Some(a) = Agent::on(&[("/", &fine), ("/shader", &broken), ("/unlinked", &unlinked), ("/lost", &lost)]).await else { return };
    // Whatever it was told of `path` until it was looked at three times.
    let told = async |path: &str| {
        let mut out = a.go(path).await;
        for _ in 0..3 {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            out.push_str(&a.ok("shot", json!({})).await);
        }
        out
    };
    let out = told("/").await;
    assert!(!out.contains("WebGL") && !out.contains("Errors this page"), "a page that is fine: {out}");
    let out = told("/shader").await;
    let at = out.find("did not compile").unwrap_or_else(|| panic!("the compiler's words: {out}"));
    assert!(out[at..].contains("ERROR: 0:3: 'smoothstep'") && out[at..].contains("line 3: float edge=smoothstep(0,0.14,0.1);"), "{out}");
    assert_eq!(out.matches("did not compile").count(), 1, "nothing changed since: {out}");
    // Another one is news, also where it begins with the same words.
    let mut out = a.js("all.push(make(V, F.replace('edge)', 'gone)')))").await;
    for _ in 0..2 {
        out.push_str(&a.ok("shot", json!({})).await);
    }
    assert!(out.contains("'gone'") && out.matches("did not compile").count() == 1, "{out}");
    let out = told("/unlinked").await;
    assert!(out.matches("did not link").count() == 1 && out.contains("'v'"), "{out}");
    let out = told("/lost").await;
    assert_eq!(out.matches("Too many active WebGL contexts").count(), 1, "{out}");
    // Loaded anew it is another page.
    assert!(told("/shader").await.contains("did not compile"));
    a.stop().await;
}

// What runs while a page rests may wait for its clock: it goes on for it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn code_that_waits_for_the_clock_does_not_hang_a_page_at_rest() {
    let page = "<p>Slices</p><script>window.n=0;window.back=0;let last=0;const spin=(ms)=>{const e=performance.now()+ms;while(performance.now()<e);const t=performance.now();if(t<last)back++;last=t};\
        setInterval(()=>{spin(8);n++},100);requestAnimationFrame(function f(){spin(30);requestAnimationFrame(f)})</script>";
    let Some(a) = Agent::on(&[("/", page)]).await else { return };
    a.go("/").await;
    for _ in 0..3 {
        tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
        let t = std::time::Instant::now();
        assert!(a.ok("state", json!({})).await.contains("Slices"));
        assert!(t.elapsed().as_secs() < 8, "{:?}", t.elapsed());
    }
    let out = a.js("[n > 20, back]").await;
    assert!(out.contains("[true,0]") || out.contains("[true, 0]"), "timers went on and the clock never went back: {out}");
    a.stop().await;
}

// A page whose every frame takes long is not read between its frames: it
// draws one, stands still until it is read, and goes on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_that_draws_slowly_is_read_between_few_frames() {
    let slow = "<button>Dive 0</button><script>let n=0;requestAnimationFrame(function f(){const e=performance.now()+400;while(performance.now()<e);document.querySelector('button').textContent='Dive '+ ++n;requestAnimationFrame(f)})</script>";
    let Some(a) = Agent::on(&[("/", slow)]).await else { return };
    a.go("/").await;
    let read = async || -> i64 {
        let out = a.ok("state", json!({})).await;
        out.split("Dive ").nth(1).and_then(|t| t.split(|c: char| !c.is_ascii_digit()).next()).and_then(|n| n.parse().ok()).unwrap_or_else(|| panic!("{out}"))
    };
    let mut seen = vec![read().await];
    for _ in 0..3 {
        seen.push(read().await);
    }
    assert!(seen[3] - seen[0] <= 9, "frames at each reading: {seen:?}");
    a.ok("wait", json!({"seconds": 4})).await;
    assert!(read().await - seen[3] >= 5, "it goes on");
    a.stop().await;
}

// Steps that are timed wait as long as they are told, parts of a second too,
// and a wait for something waits for it, whichever way the steps are run.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_wait_among_steps_is_as_long_as_asked() {
    let page = "<body style='height:600px'><p id=p>Idle</p><script>let t0;window.held=[];window.clicked=0;\
        addEventListener('keydown',e=>{if(!e.repeat)t0=performance.now()});addEventListener('keyup',()=>held.push(Math.round(performance.now()-t0)));\
        addEventListener('click',()=>{clicked=performance.now();setTimeout(()=>p.textContent='Ready',700);setTimeout(()=>p.textContent='Idle',1400)})</script>";
    let Some(a) = Agent::on(&[("/", page)]).await else { return };
    a.go("/").await;
    let number = |out: String| {
        let first: Value = serde_json::from_str(out.lines().next().unwrap()).unwrap();
        first["result"].as_f64().unwrap_or_else(|| panic!("{out}"))
    };
    let mut wrong = Vec::new();
    for (how, extra) in [("batch", json!({})), ("batch", json!({"fast": true})), ("play", json!({}))] {
        for (seconds, least) in [(0.5, 480.0), (1.4, 1380.0)] {
            // Both ways to write a step.
            for flat in [false, true] {
                let step = |action: &str, params: Value| {
                    let mut step = if flat { params } else { json!({"params": params}) };
                    step["action"] = json!(action);
                    step
                };
                let mut call = json!({"steps": [step("key_down", json!({"key": "w"})), step("wait", json!({"seconds": seconds})), step("key_up", json!({"key": "w"}))]});
                call.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
                let r = a.call(how, call).await;
                let held = number(a.js("held.pop()||0").await);
                println!("{how} {extra} {seconds} flat {flat}: held {held} ms");
                if r.is_error || held < least || (how == "batch" && !r.output.contains(&format!("Waited for {seconds} seconds"))) {
                    wrong.push(format!("{how} {extra} wait {seconds} flat {flat}: held {held} ms: {}", r.output));
                }
            }
        }
    }
    for fast in [false, true] {
        let steps = json!([{"action": "mouse_click", "x": 300, "y": 300}, {"action": "wait", "for": "Ready", "seconds": 5}, {"action": "wait", "gone": "Ready", "seconds": 5}]);
        let r = a.call("batch", json!({"steps": steps, "fast": fast})).await;
        let since = number(a.js("performance.now()-clicked").await);
        println!("for and gone, fast {fast}: {since} ms: {}", r.output);
        if r.is_error || since < 1390.0 {
            wrong.push(format!("for and gone, fast {fast}: over after {since} ms: {}", r.output));
        }
        let r = a.call("batch", json!({"steps": [{"action": "wait", "for": "Never", "seconds": 0.3}], "fast": fast})).await;
        if !r.is_error || !r.output.contains("did not appear") {
            wrong.push(format!("for what never comes, fast {fast}: {}", r.output));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    a.stop().await;
}

// A file is named as everywhere else in Meccha: from the working folder, by
// its whole path, in a form, a batch or alone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_to_upload_is_named_from_the_working_folder() {
    let page = "<label>Receipt <input type=file onchange=\"this.files[0].text().then(t=>got.push(this.files[0].name+' '+t))\"></label><script>window.got=[]</script>";
    let Some(a) = Agent::on(&[("/", page)]).await else { return };
    let work = tempfile::tempdir().unwrap();
    std::fs::create_dir(work.path().join("papers")).unwrap();
    std::fs::write(work.path().join("papers/bill.txt"), "seven").unwrap();
    *a.hub.state().ext::<crate::browser::control::ControlState>().project_dir.lock().unwrap() = Some(work.path().to_path_buf());
    a.go("/").await;
    let whole = work.path().join("papers").join("bill.txt").display().to_string();
    let mut wrong = Vec::new();
    for path in ["papers/bill.txt", "./papers/../papers/bill.txt", whole.as_str()] {
        for (how, params) in [
            ("upload_file", json!({"target": "Receipt", "path": path})),
            ("fill", json!({"fields": {"Receipt": path}})),
            ("batch", json!({"steps": [{"action": "upload_file", "params": {"target": "Receipt", "path": path}}]})),
        ] {
            let r = a.call(how, params).await;
            let got = a.js("(async()=>{for(let i=0;i<40&&!got.length;i++)await new Promise(r=>setTimeout(r,25));document.querySelector('input').value='';return got.splice(0).join()})()").await;
            println!("{how} {path}: {got}");
            if r.is_error || !got.contains("bill.txt seven") {
                wrong.push(format!("{how} {path}: {got}: {}", r.output));
            }
        }
    }
    // What is not there is refused with what to do about it.
    for path in ["papers/none.txt", "/no/such/none.txt"] {
        let r = a.call("upload_file", json!({"target": "Receipt", "path": path})).await;
        println!("{path}: {}", r.output);
        if !r.is_error || !r.output.contains("none.txt") || r.output.contains("Agent(") {
            wrong.push(format!("{path}: {}", r.output));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    a.stop().await;
}

// What the description names can be called: every endpoint and action in it is
// answered by something that does it, not by "not implemented" and not as a
// name nobody knows.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn everything_the_description_names_is_there() {
    use crate::tools::browser::{BROWSER_ACTIONS, ENDPOINTS};
    let page = "<h1>Hello</h1><button onclick='1'>Go</button><input aria-label=Name><select aria-label=Land><option>Peru</select>";
    let Some(a) = Agent::on(&[("/", page)]).await else { return };
    a.go("/").await;
    let described = &crate::tools::builtin_tools().iter().find(|d| d.name == "Browser").unwrap().description;
    let named = |head: &str| -> Vec<String> {
        let line = described.lines().find_map(|l| l.strip_prefix(head)).unwrap_or_else(|| panic!("no {head}"));
        line.split_whitespace().map(str::to_string).collect()
    };
    let mut names = named("Endpoints: ");
    names.extend(named("Actions: "));
    assert!(names.len() > 50, "{names:?}");
    // The browser is closed and opened again last.
    names.sort_by_key(|n| match n.as_str() {
        "stop" => 1,
        "start" => 2,
        _ => 0,
    });
    // Something fitting for each parameter, so that the call gets past them.
    let value = |k: &str| match k {
        "url" => json!(a.base),
        "x" | "y" | "x1" | "y1" => json!(5),
        "x2" | "y2" | "w" | "h" => json!(20),
        "target" => json!("Go"),
        "seconds" | "timeout_seconds" => json!(0.1),
        "key" => json!("a"),
        "keys" => json!("Tab"),
        "code" => json!("1+1"),
        "fields" => json!({"Name": "Ada"}),
        "steps" => json!([{"action": "wait", "params": {"seconds": 0.1}}]),
        "action" => json!("wait"),
        "op" => json!("frame"),
        "down" | "accept" | "success" => json!(true),
        "text" | "query" | "pattern" => json!("Hello"),
        "file_name" | "path" => json!("a.txt"),
        "content" | "old_str" | "new_str" => json!("x"),
        "selector" => json!("button"),
        "mode" => json!("auto"),
        "tab_id" => json!("none"),
        _ => Value::Null,
    };
    let params = |name: &str| -> Value {
        let takes = crate::pilot::OWN.iter().chain(ENDPOINTS).find(|(n, _, _)| *n == name).map(|(_, p, _)| *p);
        let takes = takes.or_else(|| BROWSER_ACTIONS.iter().find(|(n, _)| *n == name).map(|(_, p)| *p)).unwrap_or("");
        // `search` would leave the machine: it must ask for what to look up.
        let takes: Vec<&str> = takes.split(|c: char| !c.is_alphanumeric() && c != '_').filter(|k| !k.is_empty() && name != "search").collect();
        let mut all: Map<String, Value> = takes.iter().map(|k| (k.to_string(), value(k))).filter(|(_, v)| !v.is_null()).collect();
        // An element, for what takes no point.
        if takes.contains(&"index") && !takes.contains(&"x") {
            all.insert("target".into(), json!(if name.contains("dropdown") { "Land" } else { "Go" }));
        }
        Value::Object(all)
    };
    let unknown = a.no("no_such_thing", json!({})).await;
    let mut wrong = Vec::new();
    for name in &names {
        let params = params(name);
        if params.get("target").is_some() {
            a.go("/").await;
        }
        let r = a.call(name, params.clone()).await;
        let said: String = r.output.chars().take(160).collect();
        println!("{name} {params}: {}", said.replace('\n', " / "));
        if r.output.to_lowercase().contains("not implemented") || r.output.contains("HTTP 501") || r.output == unknown.replace("no_such_thing", name) {
            wrong.push(format!("{name} {params}: {said}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    a.stop().await;
}

// A change is seen where it is, also when the average colour stays the same;
// what does not matter is not one: noise, smoothed edges, what blinks beside
// the region. And a page can be waited for until it is at rest.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_moves_is_seen_and_rest_can_be_waited_for() {
    // A square travels to and fro in the box, or once and then stops; left of
    // it a caret blinks, below it plain noise.
    let page = "<body style='margin:0;background:white'><canvas id=c width=800 height=500></canvas>\
        <p id=t style='position:absolute;left:20px;top:420px;width:300px;font:20px sans-serif'>Total: 11</p><script>\
        const g=c.getContext('2d');let t0=performance.now();window.mode='rest';window.go=m=>{mode=m;t0=performance.now()};\
        const draw=()=>{const s=(performance.now()-t0)/1000;g.fillStyle='white';g.fillRect(0,0,800,500);\
        const x=mode=='travels'?Math.abs((s*150)%400-200):mode=='once'?Math.min(s,1.5)*100:0;\
        g.fillStyle='#234';g.fillRect(200+x,100,60,60);\
        if(s%1<.5)g.fillRect(100,100,2,40);\
        for(let i=0;i<40;i++)for(let j=0;j<20;j++){const v=120+Math.random()*12|0;g.fillStyle=`rgb(${v},${v},${v})`;g.fillRect(200+i*5,250+j*5,5,5)}\
        requestAnimationFrame(draw)};draw()</script>";
    let Some(a) = Agent::on(&[("/", page)]).await else { return };
    a.go("/").await;
    // The box the square stays in, as this tool names a region: its middle.
    let box_ = json!({"x": 330, "y": 130, "w": 300, "h": 100});
    let with = |more: Value| {
        let mut p = box_.clone();
        p.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        p
    };
    let report = |r: &Reply| -> Value {
        let text = r.output.lines().next().unwrap_or("");
        let v: Value = serde_json::from_str(text).unwrap_or(Value::Null);
        // Alone the report is the action's text.
        v["extracted_content"].as_str().and_then(|s| serde_json::from_str(s).ok()).unwrap_or(v)
    };
    let mut wrong = Vec::new();
    // Nothing moves in the box, whatever the caret and the noise do.
    for (what, params) in [
        ("a caret beside the region", with(json!({"timeout_seconds": 1.5}))),
        ("plain noise", json!({"x": 300, "y": 300, "w": 180, "h": 80, "timeout_seconds": 1.5})),
    ] {
        let r = a.call("wait_for_visual_change", params).await;
        println!("{what}: {}", r.output);
        if r.is_error || report(&r)["changed"] != json!(false) {
            wrong.push(format!("{what}: {}", r.output));
        }
    }
    a.js("go('travels')").await;
    let r = a.call("wait_for_visual_change", with(json!({"timeout_seconds": 3}))).await;
    println!("travelling: {}", r.output);
    let v = report(&r);
    let at = |k: &str| v["where"][k].as_f64().unwrap_or(-1.0);
    // A part of the box, in the square's own height, and where it is.
    if v["changed"] != json!(true)
        || !v["percent"].as_f64().is_some_and(|p| p > 0.0 && p < 60.0)
        || (at("top") - 100.0).abs() > 2.0
        || (at("height") - 60.0).abs() > 3.0
        || at("left") < 180.0
        || at("left") + at("width") > 481.0
    {
        wrong.push(format!("a square travels: {}", r.output));
    }
    // An element is watched whole, not at its middle.
    // Five times, as the watching may begin late on a busy machine.
    a.js("let n=0;const k=setInterval(()=>{t.textContent='Total: 1'+(++n);if(n>5)clearInterval(k)},600);1").await;
    let r = a.call("wait_for_visual_change", json!({"target": "Total", "timeout_seconds": 4})).await;
    println!("an element: {}", r.output);
    if report(&r)["changed"] != json!(true) {
        wrong.push(format!("an element's text: {}", r.output));
    }
    // It never rests: said at the limit, with where it moved.
    let mut since = std::time::Instant::now();
    let mut r = a.call("wait", with(json!({"still": true, "seconds": 2}))).await;
    // A busy machine may give a single picture in the last half second, the
    // same as the one before: then it says that it does not know.
    for _ in 0..4 {
        if !r.output.contains("too few to be sure") {
            break;
        }
        since = std::time::Instant::now();
        r = a.call("wait", with(json!({"still": true, "seconds": 2}))).await;
    }
    println!("never at rest: {}", r.output);
    if !r.is_error || since.elapsed() < std::time::Duration::from_secs(2) || !r.output.contains("not at rest") {
        wrong.push(format!("never at rest: {}", r.output));
    }
    // It comes to rest after 1.5 s, alone and among steps.
    for batch in [false, true] {
        let still = with(json!({"still": true, "seconds": 30}));
        let r = if batch {
            a.call("batch", json!({"steps": [{"action": "js", "params": {"code": "go('once')"}}, {"action": "wait", "params": still}]})).await
        } else {
            a.js("go('once')").await;
            a.call("wait", still).await
        };
        let ran: Value = serde_json::from_str(a.js("Math.round(performance.now()-t0)").await.lines().next().unwrap()).unwrap();
        println!("comes to rest, batch {batch}: {ran}: {}", r.output);
        let ran = ran["result"].as_f64().unwrap();
        // Not before it rests; that the rest was seen, not the limit reached,
        // is what the answer says. How soon is up to the machine.
        if r.is_error || ran < 1900.0 || !r.output.contains("at rest for") {
            wrong.push(format!("comes to rest, batch {batch}, after {ran} ms: {}", r.output));
        }
    }
    // The whole page, with its noise and its caret beside: the caret counts.
    let r = a.call("wait", json!({"still": 1.2, "seconds": 3})).await;
    println!("the whole page: {}", r.output);
    if !r.is_error || r.output.contains("was at rest") {
        wrong.push(format!("the whole page blinks: {}", r.output));
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    a.stop().await;
}

// What a picture of a page shows is known with its places, in the pixels of
// the picture, also of a part that is shown larger.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_picture_of_a_page_knows_its_words_and_where_they_are() {
    let page = "<style>body{margin:0;background:#fff}#b{position:absolute;left:40px;top:60px;width:120px;height:30px;background:#c00;border:0;color:#c00}\
        #t{position:absolute;left:40px;top:120px}#h{display:none}</style><button id=b>Send order</button><div id=t>Order 1041</div><div id=h>hidden words</div><input type=password value=hunter22 style='position:absolute;top:200px'>";
    let Some(a) = Agent::on(&[("/shop", page)]).await else { return };
    // Its title is its path here.
    a.go("/shop").await;
    for (asked, scale, off) in [(json!({}), 1.0, (0.0, 0.0)), (json!({"clip": "20,50,200,100", "scale": 2}), 2.0, (20.0, 50.0))] {
        let r = a.call("shot", asked).await;
        let path = r.image_path.expect("a picture");
        let read = crate::browser::capture::words_in(a.hub.state(), &path).await.unwrap_or_else(|| panic!("nothing was read: {}", r.output));
        assert!(read.page.ends_with("/shop \"/shop\""), "{}", read.page);
        let place = |words: &str| read.words.iter().filter(|(w, _)| w == words).map(|(_, at)| *at).max_by(|a, b| a[2].total_cmp(&b[2]));
        let [x, y, w, h] = place("Send order").unwrap_or_else(|| panic!("{:?}", read.words));
        let wanted = [(40.0 - off.0) * scale, (60.0 - off.1) * scale, 120.0 * scale, 30.0 * scale];
        assert!([x, y, w, h].iter().zip(wanted).all(|(is, should)| (is - should).abs() < 2.0), "{:?} is not {wanted:?}", [x, y, w, h]);
        let picture = image::open(&path).unwrap().to_rgb8();
        let [red, green, _] = picture.get_pixel((x + w / 2.0) as u32, (y + 4.0) as u32).0;
        assert!(red > 150 && green < 60, "{red} {green}");
        assert!(place("Order 1041").is_some() && place("hidden words").is_none());
        assert!(!read.words.iter().any(|(w, _)| w.contains("hunter22")));
    }
    a.stop().await;
}

// The last of several quick changes is the one that stays: it is in the film,
// also where whoever makes it is slow to take the pictures.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_film_of_a_page_ends_up_with_what_the_page_shows() {
    let Some(a) = Agent::on(&[("/", "<body style='background:#000'>")]).await else { return };
    a.go("/").await;
    let inst = a.hub.state().instance().expect("a browser");
    let front = inst.clone();
    let opens = crate::tools::record::page::opens(inst.clone(), move || front.focused_target());
    let shown = std::sync::Arc::new(std::sync::Mutex::new(([255u8; 3], std::time::Instant::now())));
    let over = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (tells, ends) = (shown.clone(), over.clone());
    let film = std::thread::spawn(move || {
        let mut views = opens().unwrap();
        while !ends.load(std::sync::atomic::Ordering::Relaxed) {
            let (at, image) = match views.next() {
                meccha_watch::stream::Look::New(at, image) => (at, Some(image)),
                meccha_watch::stream::Look::Same(at) => (at, None),
                _ => continue,
            };
            let mut shown = tells.lock().unwrap();
            shown.1 = at;
            if let Some(image) = image {
                shown.0 = image.get_pixel(image.width() / 2, image.height() / 2).0;
            }
            drop(shown);
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
    });
    for last in [[200u8, 0, 0], [0, 200, 0], [0, 0, 200], [200, 200, 0], [0, 200, 200]] {
        let [r, g, b] = last;
        a.js(&format!("(() => {{ let n = 0; const f = () => {{ document.body.style.background = ++n < 7 ? `rgb(${{n * 20}},${{n * 20}},${{n * 20}})` : 'rgb({r},{g},{b})'; n < 7 && requestAnimationFrame(f); }}; requestAnimationFrame(f); return 1; }})()")).await;
        // All of it is done by then, and what is known of the page from then on is that.
        tokio::time::sleep(std::time::Duration::from_millis(700)).await;
        let done = std::time::Instant::now();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let (now, at) = *shown.lock().unwrap();
            if at >= done {
                assert!(now.iter().zip(last).all(|(a, b)| a.abs_diff(b) < 20), "the page shows {last:?}, the film {now:?}");
                break;
            }
            assert!(std::time::Instant::now() < until, "nothing is known of the page any more");
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }
    over.store(true, std::sync::atomic::Ordering::Relaxed);
    tokio::task::block_in_place(|| film.join()).unwrap();
    a.stop().await;
}

// A film of the page needs no window: it is what the browser draws, and it
// goes along when the agent goes to another tab.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_gives_its_pictures_for_a_film_and_so_does_the_next_tab() {
    let Some(a) = Agent::on(&[("/", "<body style='background:#c81e1e'>"), ("/two", "<body style='background:#1e1ec8'>")]).await else { return };
    a.go("/").await;
    let inst = a.hub.state().instance().expect("a browser");
    let front = inst.clone();
    let opens = crate::tools::record::page::opens(inst.clone(), move || front.focused_target());
    let (say, seen) = std::sync::mpsc::channel();
    let (went, other_address) = std::sync::mpsc::channel();
    let film = std::thread::spawn(move || {
        let mut views = opens().unwrap();
        let mut over = Vec::new();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(40);
        let mut last = [0; 3];
        while std::time::Instant::now() < until {
            match views.next() {
                meccha_watch::stream::Look::New(_, image) => {
                    let now = image.get_pixel(image.width() / 2, image.height() / 2).0;
                    let high = crate::tools::record::page::bar(image.width() as f32).round() as usize;
                    let address = image.as_raw()[..high * 3 * image.width() as usize].to_vec();
                    if address != over {
                        over = address;
                        let _ = went.send(now);
                    }
                    if now.iter().zip(last).any(|(a, b)| a.abs_diff(b) > 40) {
                        last = now;
                        if say.send((now, image.dimensions())).is_err() {
                            return;
                        }
                    }
                }
                meccha_watch::stream::Look::Gone(_) => return,
                _ => {}
            }
        }
    });
    let like = |c: [u8; 3], red: bool| if red { c[0] > 150 && c[2] < 90 } else { c[2] > 150 && c[0] < 90 };
    let next = |red: bool| {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            let (color, size) = seen.recv_timeout(until.saturating_duration_since(std::time::Instant::now())).expect("a picture in time");
            if like(color, red) {
                break size;
            }
        }
    };
    let size = tokio::task::block_in_place(|| next(true));
    assert!(size.0 >= 300 && size.1 >= 200, "{size:?}");
    // The page stays as it is, and only how it was reached is another.
    while other_address.try_recv().is_ok() {}
    a.js("history.pushState(0, '', '/?file=....//sealed/flag.txt'); 1").await;
    let now = tokio::task::block_in_place(|| other_address.recv_timeout(std::time::Duration::from_secs(10))).expect("the new address is in the picture");
    assert!(like(now, true), "{now:?}");
    a.ok("navigate", json!({"url": format!("{}/two", a.base), "new_tab": true})).await;
    tokio::task::block_in_place(|| next(false));
    drop(seen);
    a.stop().await;
    drop(film);
}
