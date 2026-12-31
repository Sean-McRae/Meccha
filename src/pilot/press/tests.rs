//! Presses on a page of another host, judged and made as the agent's are.

use super::super::tests::Agent;
use super::*;
use crate::permissions::acts::{DELETES, SPENDS};
use crate::permissions::{Decision, PermissionEngine};
use crate::tools::browser::{parse_call, Reply, Rights, BROWSER_ACTIONS, ENDPOINTS};

fn line(index: u64, role: &str, name: &str) -> Line {
    Line { index: Some(index), role: role.into(), name: name.into(), ..Default::default() }
}

fn judged(known: &Known, call: Value) -> Judged {
    let call = parse_call(&call).unwrap();
    futures_util::FutureExt::now_or_never(judge(known, None, &call, Some("shop.example".into()))).expect("no page is asked")
}

fn acts(known: &Known, call: Value) -> Vec<&'static str> {
    judged(known, call).presses.into_iter().flat_map(|p| p.effects).collect()
}

#[test]
fn every_action_says_whether_it_presses() {
    let registered = crate::tools::names::declared().into_iter().map(|(name, _)| name);
    let listed = BROWSER_ACTIONS.iter().map(|(name, _)| *name).chain(ENDPOINTS.iter().chain(super::super::OWN).map(|(name, ..)| *name)).map(str::to_string);
    let unjudged: Vec<String> = registered.chain(listed).filter(|name| does(name).is_none()).collect();
    assert!(unjudged.is_empty(), "say in src/pilot/press.rs (does) what these do to a page: {unjudged:?}");
    // One nobody has thought of is a press of which nothing is known.
    assert!(judged(&Known::default(), json!({"action": "poke", "index": 3})).presses[0].unnamed);
}

#[test]
fn what_a_call_does_is_told_by_the_names_on_the_page() {
    let lines = vec![line(1, "searchbox", "Search"), line(2, "button", "Buy now"), line(3, "textbox", "Address"), line(4, "button", "Place order"), line(5, "textbox", "Message"), line(6, "button", "Send"), line(7, "button", "Yes")];
    let seen: BTreeMap<u64, Line> = lines.iter().map(|l| (l.index.unwrap(), l.clone())).collect();
    let view = View { title: "Delete the list?".into(), lines, ..Default::default() };
    let known = Known { view: Some(Arc::new(view)), lines: Arc::new(seen), asked: "Are you sure you want to delete the list for good?".into() };
    let of = |v: Value| acts(&known, v);
    assert_eq!(of(json!({"action": "click", "index": 4})), [SPENDS]);
    assert_eq!(of(json!({"action": "click", "target": "Place order"})), [SPENDS]);
    assert_eq!(of(json!({"action": "click", "index": 7})), [DELETES]);
    assert_eq!(of(json!({"action": "fill", "fields": {"Address": "here"}, "submit": true})), [SPENDS]);
    let send = json!({"action": "batch", "steps": [{"action": "input", "index": 5, "text": "hi"}, {"action": "send_keys", "keys": "Enter"}]});
    assert_eq!(of(send.clone()), [POSTS]);
    let sent = judged(&known, send);
    assert!(sent.alone && sent.presses.iter().any(|p| p.sends.as_ref().is_some_and(|s| s.what == "hi" && s.place == "shop.example")), "{sent:?}");
    assert!(of(json!({"action": "batch", "steps": [{"action": "input", "index": 1, "text": "hats"}, {"action": "send_keys", "keys": "Enter"}]})).is_empty());
    assert!(of(json!({"action": "click", "index": 5})).is_empty());
    // A new line in an address orders nothing; one that ends the text may.
    assert!(of(json!({"action": "input", "index": 3, "text": "Main St 1\nSpringfield"})).is_empty());
    assert_eq!(of(json!({"action": "input", "index": 3, "text": "Main St 1\n"})), [SPENDS]);
    // It only ever reads.
    assert!(of(json!({"action": "fetch", "url": "https://x.example/a"})).is_empty());
    assert_eq!(of(json!({"action": "resolve_dialog", "accept": true})), [DELETES]);
    assert!(of(json!({"action": "resolve_dialog", "accept": false})).is_empty());
    // Of a page nobody has looked at, the call's own words tell.
    assert_eq!(acts(&Known::default(), json!({"action": "click", "target": "Buy now"})), [SPENDS]);
    // Where the page is not known any more, that is said.
    for call in [json!({"action": "send_keys", "keys": "Tab Enter"}), json!({"action": "batch", "steps": [{"action": "key_press", "key": "tab"}, {"action": "key_press", "key": "enter"}]}), json!({"action": "mouse_click", "x": 5, "y": 5})] {
        let j = judged(&known, call.clone());
        assert!(j.presses.last().unwrap().unnamed, "{call}: {j:?}");
    }
    // The agent's own word counts, and the name is still not known.
    let j = judged(&known, json!({"action": "mouse_click", "x": 5, "y": 5, "does": "buys the ticket"}));
    assert!(j.presses[0].unnamed && j.presses[0].effects == [SPENDS], "{j:?}");
    // A script that sends is judged by where it sends to; one that reads, or
    // sends off a search, is no act.
    let far = judged(&known, json!({"action": "js", "code": "fetch('https://news.example/a', {method: 'POST', body: document.title})"}));
    assert!(far.presses[0].effects == [POSTS] && far.presses[0].sends.as_ref().is_some_and(|s| s.place == "news.example"), "{far:?}");
    assert!(of(json!({"action": "js", "code": "return (await fetch('/a')).status"})).is_empty());
    let search = Under { near: vec![("searchbox".into(), "Search".into())], names: vec![("button".into(), "Go".into())], ..Under::default() };
    assert!(scripted("document.forms[0].submit()", Some(&search), "", "shop.example").unwrap().effects.is_empty());
    let page = |here: &str, code: &str| crate::tools::browser::page_of_script(here, code);
    assert_eq!(page("http://localhost:3000/", "fetch('https://news.example/a', {method: 'POST'})")["acts"], json!([POSTS]), "from a page of this machine too");
    assert!(page("http://localhost:3000/", "fetch('/a', {method: 'POST'})").get("acts").is_none());
    // On a page of this machine nothing is sent.
    let own = futures_util::FutureExt::now_or_never(judge(&known, None, &parse_call(&json!({"action": "click", "index": 4})).unwrap(), Some("localhost:3000".into()))).unwrap();
    assert!(own.presses.is_empty());
}

const SHOP: &str = "<style>.at{position:absolute;left:300px;width:160px;height:40px}</style><p id=o></p>\
<button class=at id=next style='top:140px' onclick=\"did('next')\">Next</button>\
<button class=at id=buy style='top:200px' onclick=\"did('bought')\">Buy now</button>\
<div class=at id=gone style='top:260px;cursor:pointer'><b>Delete all</b></div>\
<canvas class=at id=c style='top:320px;height:100px' width=160 height=100></canvas>\
<form style='position:absolute;top:460px' onsubmit=\"did('sent');return false\"><input aria-label=Message> <button>Send</button></form>\
<script>function buyNow(){did('bought')}function did(w){(window.done||=[]).push(w);o.textContent=done.join()}\
gone.addEventListener('click',()=>did('deleted'));gone.addEventListener('mouseup',()=>did('dropped'));c.addEventListener('click',()=>did('drawn'))</script>";

/// An agent on a page of another host, and what the person has allowed.
struct Shop {
    a: Agent,
    engine: Arc<PermissionEngine>,
}

impl Shop {
    async fn open(may_work: bool) -> Option<Shop> {
        Shop::with(SHOP, may_work).await
    }

    async fn with(page: &'static str, may_work: bool) -> Option<Shop> {
        let a = Agent::away(&[("/", page)]).await?;
        let engine = Arc::new(PermissionEngine::new("/w".into(), vec![], crate::config::PermissionMode::Default, true, &Default::default(), &[], &[]));
        let s = Shop { a, engine };
        if may_work {
            let site = s.a.base.trim_start_matches("http://").to_string();
            s.engine.remember_session("Browser", &json!({"action": "click", "index": 1, "@page": {"sites": [site]}}));
        }
        s.a.call("navigate", json!({"url": format!("{}/", s.a.base)})).await;
        Some(s)
    }

    /// The call as it is judged, and whether it may be made unasked.
    fn judge(&self, call: &Value) -> (Value, bool) {
        let placed = self.a.hub.placed(&self.a.me, call);
        let free = matches!(self.engine.check("Browser", &placed), Decision::Allow);
        (placed["@page"].clone(), free)
    }

    async fn run(&self, call: &Value) -> Reply {
        let engine = self.engine.clone();
        let rights = Rights { files: Arc::new(|_| false), acts: Arc::new(move |v| matches!(engine.check("Browser", v), Decision::Allow)) };
        self.a.hub.call_with(&self.a.me, call, Some(rights)).await
    }

    /// Changes or reads the page as its own scripts would.
    async fn page(&self, code: &str) -> String {
        self.a.call("evaluate", json!({"code": code})).await.output
    }

    async fn done(&self) -> String {
        let out = self.page("JSON.stringify(window.done||[])").await;
        self.page("window.done=[]").await;
        out
    }
}

/// The calls that press, whatever the way, and what they do on that page.
fn presses() -> Vec<(&'static str, Value, &'static str)> {
    let buy = |action: &str| json!({"action": action, "x": 380, "y": 220});
    vec![
        ("", buy("mouse_click"), SPENDS),
        ("", json!({"action": "mouse_click", "x": 380, "y": 220, "clicks": 2}), SPENDS),
        ("", buy("touch_tap"), SPENDS),
        ("", buy("mouse_down"), SPENDS),
        ("", json!({"action": "mouse_hold", "x": 380, "y": 220, "seconds": 0.1}), SPENDS),
        ("", json!({"action": "click", "target": "Buy now"}), SPENDS),
        ("", json!({"action": "mouse_click", "x": 340, "y": 275}), DELETES),
        ("", json!({"action": "mouse_drag", "x1": 320, "y1": 380, "x2": 340, "y2": 275}), DELETES),
        ("", json!({"action": "drag_native", "x1": 320, "y1": 380, "x2": 340, "y2": 275}), DELETES),
        ("down", json!({"action": "mouse_up", "x": 340, "y": 275}), DELETES),
        ("buy.focus()", json!({"action": "send_keys", "keys": "Enter"}), SPENDS),
        ("buy.focus()", json!({"action": "key_press", "key": "enter"}), SPENDS),
        ("buy.focus()", json!({"action": "key_press", "key": "space"}), SPENDS),
        ("buy.focus()", json!({"action": "key_hold", "key": "enter", "seconds": 0.1}), SPENDS),
        ("buy.focus()", json!({"action": "key_down", "key": "enter"}), SPENDS),
        ("document.querySelector('input').focus()", json!({"action": "type_paced", "text": "hi\n"}), POSTS),
        ("document.querySelector('input').focus()", json!({"action": "key_press", "key": "enter", "modifiers": ["ctrl"]}), POSTS),
        ("", json!({"action": "input", "target": "Message", "text": "hi\n"}), POSTS),
        ("", json!({"action": "fill", "fields": {"Message": "hi"}, "submit": true}), POSTS),
        ("", json!({"action": "fill", "fields": {"Message": "hi"}, "submit": "Send"}), POSTS),
        ("", json!({"action": "js", "code": "document.querySelector('#buy').click()"}), SPENDS),
        ("", json!({"action": "evaluate", "code": "[...document.querySelectorAll('button')].find(b => b.innerText === 'Buy now').click()"}), SPENDS),
        ("", json!({"action": "js", "code": "document.forms[0].requestSubmit()"}), POSTS),
        ("", json!({"action": "js", "code": "fetch('/a', {method: 'POST'}); return 1"}), POSTS),
        ("", json!({"action": "js", "code": "const how = 'post'; await fetch('/a', {method: how}); return 1"}), POSTS),
        ("", json!({"action": "js", "code": "const x = new XMLHttpRequest(); x.open('POST', '/a'); x.send('b'); return 1"}), POSTS),
        ("", json!({"action": "evaluate", "code": "navigator.sendBeacon('/a', 'b')"}), POSTS),
        ("", json!({"action": "js", "code": "document.forms[0].submit()"}), POSTS),
        ("", json!({"action": "js", "code": "HTMLFormElement.prototype.submit.call(document.querySelector('form'))"}), POSTS),
        ("", json!({"action": "evaluate", "code": "buyNow()"}), SPENDS),
    ]
}

async fn before(s: &Shop, how: &str) {
    match how {
        "" => {}
        "down" => {
            let down = json!({"action": "mouse_down", "x": 320, "y": 380});
            let r = s.run(&down).await;
            assert!(!r.is_error, "{}", r.output);
        }
        code => {
            s.page(code).await;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_press_is_asked_for_by_what_lies_there_however_it_is_made() {
    for may_work in [false, true] {
        let Some(s) = Shop::open(may_work).await else { return };
        let next = json!({"action": "mouse_click", "x": 380, "y": 160});
        assert_eq!(s.judge(&next).1, may_work, "what does nothing outside goes by the yes for the site");
        for (first, call, effect) in presses() {
            before(&s, first).await;
            let (page, free) = s.judge(&call);
            assert!(!free, "with a yes for the site ({may_work}) nobody was asked: {call} {page}");
            assert!(page["acts"].as_array().is_some_and(|a| a.contains(&json!(effect))), "{call}: {page}");
            if call["x"] == 380 {
                assert_eq!(page["names"]["380, 220"], "Buy now", "{call}: {page}");
            }
            if first == "down" {
                s.a.call("mouse_up", json!({"x": 320, "y": 380})).await;
            }
        }
        let (page, _) = s.judge(&json!({"action": "fill", "fields": {"Message": "at one?"}, "submit": true}));
        assert!(page["sends"][0]["what"] == "at one?" && page["alone"] == true, "{page}");
        // What the page does not name, the agent does; that is judged too.
        let (page, free) = s.judge(&json!({"action": "mouse_click", "x": 380, "y": 360}));
        assert!(page["unnamed"] == true && page.get("acts").is_none() && free == may_work, "{page}");
        let (page, free) = s.judge(&json!({"action": "mouse_click", "x": 380, "y": 360, "does": "buys the ticket"}));
        assert!(page["unnamed"] == true && page["acts"] == json!([SPENDS]) && !free, "{page}");
        assert!(!s.done().await.contains("bought"));
        s.a.stop().await;
    }
}

/// None of them gets through where nobody was asked, and the person's yes
/// lets each of them through.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_is_pressed_that_nobody_was_asked_about() {
    let Some(s) = Shop::open(true).await else { return };
    let mut tried = std::collections::HashSet::new();
    let mut wrong = Vec::new();
    for (first, call, _) in presses() {
        tried.insert(call["action"].as_str().unwrap().to_string());
        before(&s, first).await;
        s.done().await;
        let r = s.run(&call).await;
        let done = s.done().await;
        let failed = r.is_error || r.output.contains("\"ok\":false") || r.output.contains("\"ok\": false");
        if !failed || !press::is_refused(&r.output) || ["bought", "deleted", "dropped", "sent"].iter().any(|w| done.contains(w)) {
            wrong.push(format!("{call} did {done}: {}", r.output));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
    // An action that presses has its row above.
    for (name, _) in crate::tools::names::declared() {
        let presses = matches!(does(&name), Some(Does::Points | Does::Drops | Does::Keys | Does::Writes | Does::Runs));
        assert!(!presses || tried.contains(&name), "{name} is not tried");
    }
    for (first, call, want) in [("", json!({"action": "mouse_click", "x": 380, "y": 220}), "bought"), ("buy.focus()", json!({"action": "send_keys", "keys": "Enter"}), "bought"), ("", json!({"action": "js", "code": "document.querySelector('#buy').click()"}), "bought"), ("", json!({"action": "fill", "fields": {"Message": "hi"}, "submit": true}), "sent")] {
        before(&s, first).await;
        assert!(!s.judge(&call).1);
        let r = s.run(&call).await;
        assert!(!r.is_error, "{call}: {}", r.output);
        assert!(s.done().await.contains(want), "{call}: {}", r.output);
    }
    s.a.stop().await;
}

const MAIL: &str = "<title>Write</title><div><b>To</b> <span id=chips></span><input aria-label=To id=to></div><div><input aria-label=Cc id=cc></div>\
<div><input name=bcc id=bcc></div><div><textarea aria-label=Text>At one?</textarea></div><button id=send onclick=\"(window.done||=[]).push('sent')\">Send</button>\
<script>function chip(n,a){const s=document.createElement('span');s.textContent=n;if(a)s.title=a;const b=document.createElement('button');b.textContent='x';s.append(b);chips.append(s)}\
function set(t,c,b,l){to.value=t;cc.value=c;bcc.value=b;chips.textContent='';for(const [n,a] of l||[])chip(n,a)}</script>";

/// Between the yes and the press somebody is put to those who get it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nobody_gets_it_who_was_not_among_those_that_were_allowed() {
    let Some(s) = Shop::with(MAIL, true).await else { return };
    let mut wrong = Vec::new();
    for (had, now, same) in [
        ("set('Anna','','')", "set('Anna','','')", true),
        ("set('anna@x.example, bob@x.example','','')", "set('Bob@x.example','','')", true),
        ("set('Anna, Bob','','')", "set('Anna','Bob','')", true),
        ("set('','','',[['Anna','anna@x.example'],['Bob','bob@x.example']])", "set('','','',[['Bob','bob@x.example']])", true),
        ("set('anna@x.example','','')", "set('','','',[['Anna','anna@x.example']])", true),
        ("set('Anna','','')", "set('Anna, Eve','','')", false),
        ("set('Anna','','')", "set('Annabel','','')", false),
        ("set('Anna','','')", "set('Anna','Eve','')", false),
        ("set('Anna','','')", "set('Anna','','Eve')", false),
        ("set('Anna','','')", "set('Anna','','Eve');bcc.style.display='none'", false),
        ("set('#team','','')", "set('#team-leads','','')", false),
        ("set('','','',[['Anna','anna@x.example']])", "set('','','',[['Anna','anna@x.example'],['Eve','eve@x.example']])", false),
        ("set('','','',[['Anna','anna@x.example']])", "set('','','',[['Anna','anna@y.example']])", false),
        ("set('','','',[['Smith, Anna']])", "set('','','',[['Anna']])", false),
    ] {
        for call in [json!({"action": "click", "target": "Send"}), json!({"action": "js", "code": "document.querySelector('#send').click()"}), json!({"action": "fill", "fields": {"Text": "At two?"}, "submit": "Send"})] {
            s.page("bcc.style.display=''").await;
            s.page(had).await;
            s.done().await;
            let (page, free) = s.judge(&call);
            s.page(now).await;
            let r = s.run(&call).await;
            let sent = s.done().await.contains("sent");
            if free || sent != same || !same && !press::is_refused(&r.output) {
                wrong.push(format!("{call}, {had} then {now}: sent {sent}, asked {page}: {}", r.output));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
    // The question names all of them, and the yes is for them.
    let call = json!({"action": "click", "target": "Send"});
    s.page("set('carl@x.example','','Eve',[['Smith, Anna','anna@x.example']])").await;
    let (page, _) = s.judge(&call);
    assert_eq!(page["sends"][0]["to"], "carl@x.example, Eve, \"Smith, Anna\" <anna@x.example>", "{page}");
    s.a.stop().await;
}

const FILES: &str = "<title>Files</title><p>March <button>Delete</button></p><p>April <button>Delete</button></p><textarea aria-label=Text></textarea><button>Send</button>";

/// Whoever is asked can be told which step does what, to which of several,
/// and reads all that is sent.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_question_tells_the_step_the_row_and_the_whole_text() {
    let Some(s) = Shop::with(FILES, true).await else { return };
    let batch = json!({"action": "batch", "steps": [{"action": "input", "target": "Text", "text": "hi"}, {"action": "click", "target": "Delete April"}, {"action": "click", "target": "Send"}]});
    let (page, _) = s.judge(&batch);
    assert!(page["names"]["Delete April"] == "Delete" && page["of"] == json!({"Delete April": "April"}), "{page}");
    assert_eq!(page["steps"], json!([{"at": 1, "key": "Delete April", "acts": [DELETES]}, {"at": 2, "key": "Send", "acts": [POSTS]}]), "{page}");
    assert_eq!(page["acts"], json!([DELETES, POSTS]), "{page}");
    // Of one alone nothing more is said.
    let send = json!({"action": "click", "target": "Send"});
    let (page, _) = s.judge(&send);
    assert!(page.get("of").is_none() && page.get("steps").is_none(), "{page}");
    // Long, in lines, with characters of two units each.
    let write = async |code: &str| {
        s.page(&format!("document.querySelector('textarea').value = {code}; 1")).await;
        // One look serves whoever asks at once.
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    };
    write("'First\\n' + '\u{1f600}'.repeat(50000) + '\\nlast'").await;
    let (page, _) = s.judge(&send);
    let what = page["sends"][0]["what"].as_str().unwrap_or_default().to_string();
    assert!(what.starts_with("First\n\u{1f600}") && what.ends_with("\nlast") && what.chars().count() == 50_011 && page["sends"][0].get("cut").is_none(), "{} characters", what.chars().count());
    write("'\u{1f600}'.repeat(200000)").await;
    let (page, _) = s.judge(&send);
    let what = page["sends"][0]["what"].as_str().unwrap_or_default().to_string();
    assert!(what.chars().count() == 100_000 && what.chars().all(|c| c == '\u{1f600}') && page["sends"][0]["cut"] == true, "{} characters", what.chars().count());
    s.a.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn another_control_than_the_one_that_was_judged_is_left_alone() {
    let Some(s) = Shop::open(true).await else { return };
    let next = json!({"action": "mouse_click", "x": 380, "y": 160});
    assert!(s.judge(&next).1);
    s.page("next.textContent = 'Go back'").await;
    let r = s.run(&next).await;
    assert!(r.is_error && r.output.replace('\\', "").contains("\"Go back\", not \"Next\"") && r.output.contains("nothing was pressed"), "{}", r.output);
    // Seen as it is now, it is pressed.
    assert!(s.judge(&next).1);
    let r = s.run(&next).await;
    assert!(!r.is_error && s.done().await.contains("next"), "{}", r.output);
    // A drawing makes room for a button.
    let drawn = json!({"action": "mouse_click", "x": 380, "y": 360});
    assert!(s.judge(&drawn).1);
    s.page("c.remove(); buy.style.top = '340px'").await;
    let r = s.run(&drawn).await;
    assert!(r.is_error && r.output.contains("the person was not asked") && !s.done().await.contains("bought"), "{}", r.output);
    // The focus goes to a button within the same call.
    s.page("next.focus()").await;
    let tab = json!({"action": "batch", "steps": [{"action": "key_press", "key": "tab"}, {"action": "key_press", "key": "enter"}]});
    let (page, _) = s.judge(&tab);
    assert_eq!(page["unnamed"], true, "{page}");
    let r = s.run(&tab).await;
    assert!(r.output.contains("that key was not pressed") && !s.done().await.contains("bought"), "{}", r.output);
    // Alone it is asked for by its name.
    let (page, free) = s.judge(&json!({"action": "key_press", "key": "enter"}));
    assert!(!free && page["acts"] == json!([SPENDS]), "{page}");
    // A script that hides what it presses is not run; one that says it is.
    let hidden = "document.getElementsByTagName(['but', 'ton'].join(''))[0].click()";
    let call = json!({"action": "js", "code": hidden});
    s.judge(&call);
    let r = s.run(&call).await;
    assert!(r.output.contains("the script was not run") && !s.done().await.contains("next"), "{}", r.output);
    let call = json!({"action": "js", "code": hidden, "does": "opens the next page"});
    assert!(s.judge(&call).1);
    let r = s.run(&call).await;
    assert!(!r.is_error && s.done().await.contains("next"), "{}", r.output);
    s.a.stop().await;
}

/// A game or a drawing page: no question per press, one word about it, and
/// the look costs little.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn on_a_drawing_page_nobody_is_asked_for_each_press() {
    let Some(s) = Shop::open(true).await else { return };
    let mut notes = 0;
    for i in 0..12 {
        let call = json!({"action": "mouse_click", "x": 320 + i * 8, "y": 360});
        assert!(s.judge(&call).1);
        let r = s.run(&call).await;
        assert!(!r.is_error, "{}", r.output);
        notes += r.output.matches("does not say what is at that place").count();
    }
    assert_eq!(notes, 1);
    assert!(s.page("'drawn ' + done.length").await.contains("drawn 12"));
    let mut took = press::took(&s.a.hub.state().instance().unwrap());
    took.sort_by(f64::total_cmp);
    let (typical, worst) = (took[took.len() / 2], took[took.len() - 1]);
    // Not kept back by the test harness: the number is wanted of every run.
    use std::io::Write;
    let _ = writeln!(std::io::stderr(), "the look before a press: typical {typical:.1} ms, worst {worst:.1} ms, {} of them", took.len());
    assert!(typical < 60.0, "{took:?}");
    s.a.stop().await;
}

/// A page that is being made on this machine is pressed as it always was.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn on_a_page_of_this_machine_no_press_is_looked_at() {
    let Some(a) = Agent::on(&[("/", SHOP)]).await else { return };
    a.call("navigate", json!({"url": format!("{}/", a.base)})).await;
    let call = json!({"action": "mouse_click", "x": 380, "y": 220});
    let placed = a.hub.placed(&a.me, &call);
    assert!(placed["@page"].get("acts").is_none(), "{placed}");
    let r = a.hub.call_with(&a.me, &call, Some(Rights { files: Arc::new(|_| false), acts: Arc::new(|_| false) })).await;
    assert!(!r.is_error, "{}", r.output);
    assert!(a.js("return document.querySelector('#o').textContent").await.contains("bought"));
    assert!(press::took(&a.hub.state().instance().unwrap()).is_empty());
    a.stop().await;
}

/// A frame of another site is a page of its own: what lies in it, and what
/// has the keyboard there, is asked from it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_press_in_a_frame_of_another_site_is_judged_too() {
    let page = "<p>Order</p><script>const f=document.createElement('iframe');f.style='position:absolute;left:100px;top:100px;width:400px;height:200px';f.src='http://127.0.0.1:'+location.port+'/pay';document.body.append(f)</script>";
    let frame = "<style>button{position:absolute;left:20px;width:200px;height:40px}</style><button style='top:20px' onclick=\"note('terms')\">Terms</button><button style='top:80px' onclick=\"note('paid')\">Pay now</button><script>function note(w){document.title+=w}</script>";
    let Some(a) = Agent::away(&[("/", page), ("/pay", frame)]).await else { return };
    a.call("navigate", json!({"url": format!("{}/", a.base)})).await;
    a.call("wait", json!({"for": "Pay now", "seconds": 5})).await;
    let run = |call: Value| {
        let a = &a;
        async move { a.hub.call_with(&a.me, &call, Some(Rights { files: Arc::new(|_| false), acts: Arc::new(|v| v["@page"].get("acts").is_none()) })).await }
    };
    let pay = json!({"action": "mouse_click", "x": 200, "y": 210});
    let page = a.hub.placed(&a.me, &pay)["@page"].clone();
    assert!(page["acts"] == json!([SPENDS]) && page["names"]["200, 210"] == "Pay now", "{page}");
    let r = a.hub.call_with(&a.me, &json!({"action": "mouse_click", "x": 201, "y": 211}), Some(Rights { files: Arc::new(|_| false), acts: Arc::new(|_| false) })).await;
    assert!(r.is_error && press::is_refused(&r.output), "{}", r.output);
    let r = run(json!({"action": "mouse_click", "x": 200, "y": 150})).await;
    assert!(!r.is_error, "{}", r.output);
    let r = run(json!({"action": "key_press", "key": "tab"})).await;
    assert!(!r.is_error, "{}", r.output);
    let page = a.hub.placed(&a.me, &json!({"action": "key_press", "key": "enter"}))["@page"].clone();
    assert_eq!(page["acts"], json!([SPENDS]), "{page}");
    // Pressed without anybody having been asked: the key does not arrive.
    let r = run(json!({"action": "key_press", "key": "enter", "hold_ms": 0})).await;
    assert!(r.is_error && press::is_refused(&r.output), "{}", r.output);
    a.stop().await;
}
