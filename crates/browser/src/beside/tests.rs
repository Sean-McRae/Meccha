//! A person at work beside the browser: a window of another program holds the
//! focus and is typed into the whole time (`tests/fixtures/beside/person.py`).
//! These need a screen with a window manager, and take the focus for the
//! person's window, so they are asked for by name (the job `beside`).

use crate::control::testkit::{act, chrome, config, daemon, fixture_server};
use crate::control::{Daemon, ProfileNaming};
use crate::launch::LaunchConfig;
use crate::session::{BrowserInstance, Page};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

struct Person {
    child: Child,
    to: ChildStdin,
    from: Receiver<String>,
}

impl Person {
    fn sit_down() -> Person {
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/beside/person.py");
        let python = if cfg!(windows) { "python" } else { "python3" };
        let mut child = Command::new(python).arg(script).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().expect("python");
        let (to, out) = (child.stdin.take().unwrap(), BufReader::new(child.stdout.take().unwrap()));
        let (tell, from) = channel();
        std::thread::spawn(move || out.lines().map_while(Result::ok).try_for_each(|line| tell.send(line)));
        let mut person = Person { child, to, from };
        // The first window of a machine that has only just started takes long.
        assert_eq!(person.line_within(180)["ready"], true);
        person
    }

    fn line(&mut self) -> Value {
        self.line_within(40)
    }

    fn line_within(&mut self, seconds: u64) -> Value {
        let line = self.from.recv_timeout(Duration::from_secs(seconds)).expect("the person's window answers");
        serde_json::from_str(&line).unwrap_or(Value::Null)
    }

    /// A click into the window that is before them.
    fn visits(&mut self) {
        writeln!(self.to, "visit").unwrap();
        assert_eq!(self.line()["at"], "visit");
    }

    /// What was wrong for them since they were last asked; then they are in
    /// their own window again.
    fn met_with(&mut self, during: &str) -> Vec<String> {
        writeln!(self.to, "{during}").unwrap();
        let said = self.line();
        println!("{during}: {said}");
        assert!(said["keys"].as_u64().is_some_and(|n| n > 0), "nobody typed during {during}: {said}");
        said["wrong"].as_array().unwrap().iter().map(|w| w.as_str().unwrap_or_default().to_string()).collect()
    }
}

impl Drop for Person {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Desk {
    d: Daemon,
    base: String,
    _data: tempfile::TempDir,
}

impl Desk {
    async fn open() -> Option<Desk> {
        let chrome = chrome()?;
        let data = tempfile::tempdir().unwrap();
        let cfg = LaunchConfig { headless: Some(false), ..config(&chrome, data.path()) };
        let d = daemon(cfg, ProfileNaming::Process);
        let (status, said) = crate::control::testkit::post(&d, "/start", None, json!({})).await;
        assert_eq!(status, 200, "{said}");
        Some(Desk { d, base: fixture_server().await, _data: data })
    }

    fn inst(&self) -> Arc<BrowserInstance> {
        self.d.state.instance().unwrap()
    }

    async fn page(&self) -> Page {
        self.inst().focused_page().await.unwrap()
    }

    async fn ask(&self, code: &str) -> Value {
        self.page().await.evaluate(code).await.unwrap()
    }

    async fn does(&self, action: &str, params: Value) -> Value {
        let (status, said) = act(&self.d, None, action, params).await;
        assert_eq!(status, 200, "{action}: {said}");
        said
    }

    /// The tab that is there now and was not before.
    async fn opened(&self, before: &[String]) -> Page {
        let t0 = Instant::now();
        loop {
            let new = self.tabs().into_iter().find(|t| !before.contains(t));
            if let Some(new) = new {
                self.inst().opened().await;
                self.does("switch", json!({"tab_id": crate::session::tab_id(&new)})).await;
                let page = self.page().await;
                assert_eq!(page.target_id(), new);
                if page.evaluate("document.readyState + document.title").await.is_ok_and(|t| t == "completeSign in") {
                    return page;
                }
            }
            assert!(t0.elapsed() < Duration::from_secs(10), "no new tab");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// The index of the last link on the page.
    async fn last_link(&self) -> u64 {
        let (status, state) = crate::control::testkit::get(&self.d, "/state", None, &[]).await;
        let link = state["dom"].as_str().and_then(|dom| dom.rsplit_once("]<a")).and_then(|(before, _)| before.rsplit('[').next()?.parse().ok());
        link.unwrap_or_else(|| panic!("{status} {state}"))
    }

    fn tabs(&self) -> Vec<String> {
        self.inst().targets().into_iter().filter(|t| t.is_page()).map(|t| t.target_id).collect()
    }

    /// Until the system says that the person is in this browser: on a slow
    /// computer their click takes its time.
    async fn is_entered(&self) {
        let t0 = Instant::now();
        while self.inst().beside.as_ref().unwrap().front().is_null() {
            assert!(t0.elapsed() < Duration::from_secs(10), "the person's click never came to the browser");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Chrome ends the extension's worker when it likes. The next event starts
    /// it again, and Meccha is not there yet.
    async fn worker_ends(&self) {
        let session = match &*self.inst().beside.as_ref().unwrap().worker.lock().await {
            super::Worker::There(session) => session.clone(),
            _ => panic!("no worker"),
        };
        let inst = self.inst();
        let cdp = inst.cdp();
        let workers = || async { cdp.send("Target.getTargets", json!({"filter": [{"type": "service_worker"}]}), None).await.unwrap()["targetInfos"].as_array().unwrap().clone() };
        let id = workers().await.iter().find(|t| t["url"].as_str().unwrap().ends_with("/worker.js")).unwrap()["targetId"].clone();
        cdp.send("Target.closeTarget", json!({"targetId": id}), None).await.unwrap();
        let _ = cdp.send("Target.detachFromTarget", json!({"sessionId": session}), None).await;
        let t0 = Instant::now();
        while workers().await.iter().any(|t| t["targetId"] == id) {
            assert!(t0.elapsed() < Duration::from_secs(10), "the worker does not end");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn refused(&self, action: &str, params: Value) -> String {
        let (status, said) = act(&self.d, None, action, params).await;
        assert_ne!(status, 200, "{action}: {said}");
        said["error"].as_str().unwrap_or_default().to_string()
    }

    /// The page runs at full speed, seen or not.
    async fn runs(&self, when: &str) {
        let before = self.ask("({...seen})").await;
        let t0 = Instant::now();
        tokio::time::sleep(Duration::from_secs(2)).await;
        let after = self.ask("({...seen})").await;
        let rate = |k: &str| (after[k].as_f64().unwrap() - before[k].as_f64().unwrap()) / t0.elapsed().as_secs_f64();
        println!("{when}: {:.0} frames and {:.0} ticks a second", rate("frames"), rate("ticks"));
        // A slow machine draws less than 60; a tab held back draws one.
        assert!(rate("frames") > 10.0 && rate("ticks") > 50.0, "{when}: {before} {after}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs a screen and takes its focus"]
async fn nothing_the_browser_does_disturbs_the_person() {
    let mut person = Person::sit_down();
    assert_eq!(person.met_with("nothing yet"), [""; 0]);
    let Some(desk) = Desk::open().await else { return };
    let mut wrong: Vec<(&str, Vec<String>)> = vec![("the start", person.met_with("the start"))];

    desk.does("navigate", json!({"url": format!("{}/beside.html", desk.base)})).await;
    wrong.push(("a page", person.met_with("a page")));

    desk.runs("covered").await;
    assert_eq!(desk.ask("[document.hasFocus(), document.visibilityState]").await, json!([true, "visible"]));

    desk.does("mouse_move", json!({"x": 100, "y": 40})).await;
    assert_eq!(desk.ask("getComputedStyle($('over')).backgroundColor").await, "rgb(1, 2, 3)");
    desk.does("mouse_click", json!({"x": 100, "y": 100})).await;
    assert_eq!(desk.ask("seen.clicks").await, 1);
    desk.does("mouse_click", json!({"x": 100, "y": 160})).await;
    desk.does("type_paced", json!({"text": "hello", "cps": 60})).await;
    assert_eq!(desk.ask("$('field').value").await, "hello");
    desk.does("key_press", json!({"key": "a", "modifiers": ["ctrl"]})).await;
    desk.does("key_press", json!({"key": "x"})).await;
    assert_eq!(desk.ask("$('field').value").await, "x");
    // Copied, cut and pasted beside the person's own clipboard.
    let field = "$('field').value";
    for (key, now) in [("a", "x"), ("c", "x"), ("v", "x"), ("v", "xx"), ("a", "xx"), ("x", ""), ("v", "xx")] {
        desk.does("key_press", json!({"key": key, "modifiers": ["ctrl"]})).await;
        assert_eq!(desk.ask(field).await, now, "after ctrl+{key}");
    }
    // So does a page's own button for it, by either way there is.
    for (y, copied) in [(280, "copied so"), (340, "written so")] {
        desk.does("mouse_click", json!({"x": 490, "y": y})).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        desk.does("mouse_click", json!({"x": 100, "y": 160})).await;
        for key in ["a", "v"] {
            desk.does("key_press", json!({"key": key, "modifiers": ["ctrl"]})).await;
        }
        assert_eq!(desk.ask(field).await, copied);
    }
    assert_eq!(desk.ask("[seen.copied, seen.wrote]").await, json!([true, true]));
    desk.does("mouse_drag", json!({"x1": 60, "y1": 220, "x2": 400, "y2": 220})).await;
    let at = desk.ask("$('box').offsetLeft").await.as_i64().unwrap();
    assert!((378..=382).contains(&at), "dragged to {at}");
    wrong.push(("mouse and keys", person.met_with("mouse and keys")));

    // Another tab, and back: each is drawn as soon as it is taken up.
    let first = desk.page().await.target_id().to_string();
    desk.does("navigate", json!({"url": format!("{}/normal.html", desk.base), "new_tab": true})).await;
    assert_ne!(desk.page().await.target_id(), first);
    for tab in [first.clone(), desk.page().await.target_id().to_string(), first] {
        desk.does("switch", json!({"tab_id": crate::session::tab_id(&tab)})).await;
        let t0 = Instant::now();
        desk.does("screenshot", json!({})).await;
        println!("a picture after a change of tab: {} ms", t0.elapsed().as_millis());
        assert!(t0.elapsed() < Duration::from_secs(1));
    }
    desk.runs("another tab and back").await;
    wrong.push(("tabs", person.met_with("tabs")));

    desk.ask("setTimeout(() => alert('hello'), 0), 1").await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    desk.ask("setTimeout(() => confirm('sure?'), 0), 1").await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let t0 = Instant::now();
    desk.does("resolve_dialog", json!({"accept": false})).await;
    println!("a dialog answered: {} ms", t0.elapsed().as_millis());
    assert!(t0.elapsed() < Duration::from_secs(1));
    wrong.push(("dialogs", person.met_with("dialogs")));

    desk.ask("(() => { const a = document.createElement('a'); a.href = URL.createObjectURL(new Blob(['x'])); a.download = 'x.txt'; a.click(); })()").await;
    tokio::time::sleep(Duration::from_millis(700)).await;
    wrong.push(("a download", person.met_with("a download")));

    // What the page itself opens: a sign-in that talks back to it and closes,
    // a tab, and a link whose tab may talk to it.
    let from = desk.page().await;
    let referrer = format!("{}/beside.html", desk.base);
    for (y, what) in [(40, "a sign-in in a window"), (100, "a tab a page opens"), (160, "a link that talks back")] {
        from.evaluate("seen.login = ''").await.unwrap();
        let before = desk.tabs();
        desk.does("mouse_click", json!({"x": 490, "y": y})).await;
        let new = desk.opened(&before).await;
        assert_eq!(new.evaluate("[!!opener, document.referrer]").await.unwrap(), json!([true, referrer]), "{what}");
        wrong.push((what, person.met_with(what)));
        let t0 = Instant::now();
        desk.does("mouse_click", json!({"x": 100, "y": 60})).await;
        while desk.tabs().contains(&new.target_id().to_string()) || from.evaluate("seen.login").await.unwrap() != "signed in" {
            assert!(t0.elapsed() < Duration::from_secs(5), "{what}: it does not end");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        // The work goes on where it was.
        assert_eq!(desk.page().await.target_id(), from.target_id(), "{what}");
        wrong.push(("its end", person.met_with("its end")));
    }

    // A link that opens a new tab, as the page would see it.
    desk.ask("$('more').onclick = () => { seen.followed = 1; }, 1").await;
    let link = desk.last_link().await;
    let t0 = Instant::now();
    let said = desk.does("click", json!({"index": link})).await;
    println!("a click on a link to a new tab: {} ms", t0.elapsed().as_millis());
    // It is the tab the agent is in, as after any such click.
    assert_ne!(desk.page().await.target_id(), from.target_id(), "{said}");
    assert_eq!(from.evaluate("seen.followed").await.unwrap(), 1);
    tokio::time::sleep(Duration::from_millis(500)).await;
    wrong.push(("a link to a new tab", person.met_with("a link to a new tab")));

    // How long until the agent is in the new tab, once downloads are watched
    // elsewhere, as Meccha does.
    desk.d.state.ext::<crate::actions::builtin::click::Watched>().0.store(true, std::sync::atomic::Ordering::Relaxed);
    desk.does("switch", json!({"tab_id": crate::session::tab_id(from.target_id())})).await;
    let mut times = Vec::new();
    for _ in 0..12 {
        let link = desk.last_link().await;
        let t0 = Instant::now();
        desk.does("click", json!({"index": link})).await;
        let new = desk.page().await;
        assert_ne!(new.target_id(), from.target_id());
        while !new.evaluate("document.readyState + document.title").await.is_ok_and(|t| t == "completeSign in") {
            assert!(t0.elapsed() < Duration::from_secs(5), "the page does not come");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        times.push(t0.elapsed());
        assert_eq!(new.evaluate("[!!opener, document.referrer]").await.unwrap(), json!([false, referrer]));
        desk.does("close", json!({"tab_id": crate::session::tab_id(new.target_id())})).await;
        desk.does("switch", json!({"tab_id": crate::session::tab_id(from.target_id())})).await;
    }
    times.sort();
    println!("from the click to the page in its new tab: typical {:?}, worst {:?}", times[6], times[11]);
    // Machines at GitHub draw without a card, and slowly.
    assert!(times[6] < Duration::from_millis(400), "{times:?}");
    wrong.push(("links to new tabs", person.met_with("links to new tabs")));

    // Tabs with logins of their own have a window of their own.
    let place = desk.inst().new_place().await.unwrap();
    let apart = desk.inst().new_page_in(Some(&place), Some(&format!("{}/beside.html", desk.base))).await.unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    apart.bring_to_front().await.unwrap();
    for kind in ["mousePressed", "mouseReleased"] {
        apart.send("Input.dispatchMouseEvent", json!({"type": kind, "x": 100, "y": 100, "button": "left", "clickCount": 1})).await.unwrap();
    }
    assert_eq!(apart.evaluate("seen.clicks").await.unwrap(), 1);
    wrong.push(("a place of its own", person.met_with("a place of its own")));
    desk.inst().close_place(&place).await;

    // What the two questions to the extension cost.
    let (inst, page) = (desk.inst(), desk.page().await);
    let (mut picks, mut looks) = (Vec::new(), Vec::new());
    for _ in 0..40 {
        let t0 = Instant::now();
        page.bring_to_front().await.unwrap();
        picks.push(t0.elapsed());
        let t0 = Instant::now();
        inst.met(page.target_id(), false).await.unwrap();
        looks.push(t0.elapsed());
    }
    for (what, times) in [("to have the tab out of the way", &mut picks), ("to see where the person is", &mut looks)] {
        times.sort();
        println!("{what}: typical {:?}, worst {:?}", times[20], times[39]);
        assert!(times[20] < Duration::from_millis(60), "{what}: {times:?}");
    }
    wrong.push(("the whole time", person.met_with("the whole time")));
    wrong.retain(|(_, w)| !w.is_empty());
    assert!(wrong.is_empty(), "{wrong:?}");
}

#[test]
fn without_an_answer_the_title_of_the_window_says_which_tab_it_shows() {
    let shows = |window, title| super::shows(window, title, "http://127.0.0.1:80/beside.html");
    assert_eq!(shows("Beside - Google Chrome", "Beside"), Some(true));
    assert_eq!(shows("Resting - Google Chrome", "Beside"), Some(false));
    // Nothing to tell it by: that is no "nobody is there".
    assert_eq!((shows("Beside - Google Chrome", ""), shows("127.0.0.1/beside.html - Chromium", "127.0.0.1:80/beside.html")), (None, None));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs a screen and takes its focus"]
async fn a_tab_the_person_is_in_is_theirs() {
    let mut person = Person::sit_down();
    let Some(desk) = Desk::open().await else { return };
    desk.does("navigate", json!({"url": format!("{}/beside.html", desk.base)})).await;
    assert_eq!(person.met_with("the start"), [""; 0]);
    let tab = desk.page().await.target_id().to_string();

    // They want to see it, and are in it from then on.
    desk.does("show_window", json!({})).await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    person.visits();
    desk.is_entered().await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    let why = desk.refused("mouse_click", json!({"x": 100, "y": 100})).await;
    assert!(why.contains("the person is in this tab"), "{why}");
    assert_eq!(desk.ask("seen.clicks").await, 0);
    // Somebody touched the computer, and it was Meccha itself.
    super::hands_are(Some(|| Some(Duration::from_secs(120))));
    let met = desk.inst().met(&tab, true).await.unwrap();
    super::hands_are(Some(|| Some(Duration::from_secs(1))));
    let again = desk.inst().met(&tab, false).await.unwrap();
    super::hands_are(None);
    assert!(!met.here && again.here, "{met:?} {again:?}");
    // The work goes on in another, and theirs stays before them.
    desk.does("navigate", json!({"url": format!("{}/normal.html", desk.base), "new_tab": true})).await;
    let other = desk.page().await;
    assert_ne!(other.target_id(), tab);
    desk.does("mouse_click", json!({"x": 100, "y": 100})).await;
    desk.does("screenshot", json!({})).await;
    assert!(desk.inst().met(&tab, false).await.unwrap().here, "their tab was turned away");

    // Back in their own window: the tab is looked at before it is taken up.
    person.met_with("their turn");
    tokio::time::sleep(Duration::from_millis(300)).await;
    desk.does("switch", json!({"tab_id": crate::session::tab_id(&tab)})).await;
    let why = desk.refused("mouse_click", json!({"x": 100, "y": 100})).await;
    assert!(why.contains("since you last looked"), "{why}");
    desk.inst().met(&tab, true).await;
    desk.does("mouse_click", json!({"x": 100, "y": 100})).await;
    assert_eq!(desk.ask("seen.clicks").await, 1);
    desk.runs("shown, and put back").await;
    assert_eq!(person.met_with("after it"), [""; 0]);

    // The same where the tab has logins of its own.
    let place = desk.inst().new_place().await.unwrap();
    let apart = desk.inst().new_page_in(Some(&place), Some(&format!("{}/beside.html", desk.base))).await.unwrap();
    let id = apart.target_id().to_string();
    desk.does("switch", json!({"tab_id": crate::session::tab_id(&id)})).await;
    desk.does("mouse_click", json!({"x": 100, "y": 100})).await;
    assert_eq!(person.met_with("work in a place"), [""; 0]);
    desk.does("show_window", json!({})).await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    person.visits();
    desk.is_entered().await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    let why = desk.refused("mouse_click", json!({"x": 100, "y": 100})).await;
    assert!(why.contains("the person is in this tab"), "{why}");
    person.met_with("their turn in a place");
    tokio::time::sleep(Duration::from_millis(300)).await;
    let met = desk.inst().met(&id, true).await.unwrap();
    assert!(!met.here && met.been, "{met:?}");
    desk.does("mouse_click", json!({"x": 100, "y": 100})).await;
    // Its links stay with its logins.
    apart.evaluate("document.cookie = 'who=another'").await.unwrap();
    let before = desk.tabs();
    desk.does("mouse_click", json!({"x": 490, "y": 220})).await;
    let new = desk.opened(&before).await;
    assert_eq!(new.evaluate("document.cookie").await.unwrap(), "who=another");
    assert_eq!(person.met_with("after the place"), [""; 0]);
}

/// The page a link opens in a new tab is told where the visitor comes from, as
/// far as the page with the link lets it, and has the same logins: whoever
/// opens it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs a screen and takes its focus"]
async fn a_link_tells_where_it_came_from() {
    let mut person = Person::sit_down();
    let Some(desk) = Desk::open().await else { return };
    let url = format!("{}/beside.html", desk.base);
    desk.does("navigate", json!({"url": url})).await;
    let inst = desk.inst();
    let own = desk.page().await;
    let place = inst.new_place().await.unwrap();
    let apart = inst.new_page_in(Some(&place), Some(&url)).await.unwrap();
    let mut wrong = Vec::new();
    for (from, logins) in [(&own, "who=me"), (&apart, "who=another")] {
        let id = crate::session::tab_id(from.target_id());
        for who in ["Meccha", "the person", "nobody hears of it"] {
            for (rel, policy, told) in [("", "", url.clone()), ("noreferrer", "", String::new()), ("", "no-referrer", String::new()), ("", "origin", format!("{}/", desk.base))] {
                let t0 = Instant::now();
                desk.does("switch", json!({"tab_id": id})).await;
                // Looked at anew, by a worker that is there; and the page is
                // one that worker knows.
                inst.met(from.target_id(), true).await.unwrap();
                println!("the extension answers after {} ms", t0.elapsed().as_millis());
                assert!(t0.elapsed() < Duration::from_secs(5), "the extension stands still");
                from.navigate(&url).await.unwrap();
                let t0 = Instant::now();
                while !from.evaluate("document.readyState + typeof seen").await.is_ok_and(|s| s == "completeobject") {
                    assert!(t0.elapsed() < Duration::from_secs(10), "the page does not come");
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                from.evaluate(&format!("document.cookie = '{logins}'; $('more').rel = '{rel}'; $('more').referrerPolicy = '{policy}'; \
                     addEventListener('click', (e) => {{ seen.pressed = [e.isTrusted, e.target.id]; }}, true); 1")).await.unwrap();
                match who {
                    "the person" => {
                        desk.does("show_window", json!({})).await;
                        tokio::time::sleep(Duration::from_millis(400)).await;
                        person.visits();
                        desk.is_entered().await;
                        // Their click is over before the next one.
                        let t0 = Instant::now();
                        while from.evaluate("seen.pressed || 0").await.unwrap() == 0 {
                            assert!(t0.elapsed() < Duration::from_secs(10), "the person's click never came to the page");
                            tokio::time::sleep(Duration::from_millis(20)).await;
                        }
                        from.evaluate("seen.pressed = 0").await.unwrap();
                    }
                    "nobody hears of it" => desk.worker_ends().await,
                    _ => {}
                }
                let before = desk.tabs();
                for kind in ["mousePressed", "mouseReleased"] {
                    from.send("Input.dispatchMouseEvent", json!({"type": kind, "x": 490, "y": 220, "button": "left", "clickCount": 1})).await.unwrap();
                }
                let case = format!("{who}, rel {rel:?}, policy {policy:?}, {logins}");
                // Only looked at: what an agent does would wake the extension.
                let t0 = Instant::now();
                let mut is = Value::Null;
                while is.is_null() && t0.elapsed() < Duration::from_secs(8) {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    let Some(new) = desk.tabs().into_iter().find(|t| !before.contains(t)) else { continue };
                    let Ok(new) = inst.page(&new).await else { continue };
                    if new.evaluate("document.readyState + document.title").await.is_ok_and(|t| t == "completeSign in") {
                        is = new.evaluate("[!!opener, document.referrer, document.cookie]").await.unwrap();
                    }
                }
                println!("{case}: {is} after {} ms", t0.elapsed().as_millis());
                if is.is_null() {
                    let page = from.evaluate("[seen.pressed, document.visibilityState, document.hasFocus()]").await;
                    let tabs: Vec<_> = inst.targets().into_iter().filter(|t| t.is_page()).map(|t| (before.contains(&t.target_id), t.url)).collect();
                    wrong.push(format!("{case}: no page came; the click was {page:?}, in front {}, tabs {tabs:?}", inst.beside.as_ref().unwrap().front()));
                } else if is != json!([false, told, logins]) {
                    wrong.push(format!("{case}: {is}"));
                }
                person.met_with(who);
                for new in desk.tabs().iter().filter(|t| !before.contains(t)) {
                    inst.page(new).await.unwrap().close().await.unwrap();
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
