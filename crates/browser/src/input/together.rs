//! Several agents with their hands in one tab.
//!
//! A page has one keyboard, one mouse and one focus, and an event does not
//! say whose hand it came from. Chrome keeps no account of it either: the
//! first of two that let go of a key lets go of it for the page, and a click
//! of one is the end of what the other drags. So it is written down here, for
//! each tab, who holds what, and every input on its way to Chrome
//! ([`super::super::cdp::CdpClient::begin`]) goes by it:
//!
//! - A key is up when the last one who holds it lets go. Pressed by a second
//!   one it is a key that repeats, as on one keyboard.
//! - While one holds a button of the mouse nobody else moves or presses it.
//!   Whoever wants to waits for [`PATIENCE`], and is then told who has it.
//! - While one writes nobody else presses anything: it would land in the
//!   field, or take the keyboard out of it.
//! - Who ends lets go of what is theirs alone ([`Together::theirs`]).

use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

/// How long one waits for the other's click, or the end of a short drag.
pub const PATIENCE: Duration = Duration::from_millis(500);

/// The hands an input comes from: an agent's call, or the order it gave that
/// runs on beside its calls.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hand {
    pub who: String,
    pub order: bool,
}

/// What one input becomes.
#[derive(Debug, PartialEq)]
pub(crate) enum Goes {
    /// To the page, so.
    On(Value),
    /// Nowhere: for the page nothing changes.
    Nowhere,
    /// Not now, and why.
    No(String),
}

/// A key or a button that is let go, and where: the tab, the session it was
/// pressed in, the command.
#[derive(Debug, Clone, PartialEq)]
pub struct Up {
    pub hand: Hand,
    pub tab: String,
    pub session: String,
    pub method: &'static str,
    pub params: Value,
}

struct Key {
    code: String,
    session: String,
    /// What lets go of it.
    up: Value,
    by: Vec<Hand>,
}

struct Mouse {
    by: Hand,
    session: String,
    button: String,
    at: (Value, Value),
    /// It is a drag that stands still until its agent decides: the end of the
    /// call does not let go of it ([`super::drag`]).
    stands: bool,
}

#[derive(Default)]
struct Tab {
    keys: Vec<Key>,
    mouse: Option<Mouse>,
    /// Who writes in a field just now.
    writes: Option<String>,
}

#[derive(Default)]
struct Inner {
    /// Whose call runs. There is one at a time, and what does not say whose
    /// it is belongs to it.
    turn: String,
    tabs: HashMap<String, Tab>,
    /// What somebody has to be told.
    news: Vec<(String, String)>,
}

/// Who holds what, in every tab of a browser.
#[derive(Default)]
pub struct Together(Mutex<Inner>);

const KEY: &str = "Input.dispatchKeyEvent";
const MOUSE: &str = "Input.dispatchMouseEvent";

fn word<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

/// The modifier a key is, by its code.
fn bit(code: &str) -> i64 {
    match code {
        c if c.starts_with("Alt") => 1,
        c if c.starts_with("Control") => 2,
        c if c.starts_with("Meta") => 4,
        c if c.starts_with("Shift") => 8,
        _ => 0,
    }
}

/// Stops writing down that somebody writes.
pub(crate) struct Writing<'a>(&'a Together);

impl Drop for Writing<'_> {
    fn drop(&mut self) {
        for tab in self.0.lock().tabs.values_mut() {
            tab.writes = None;
        }
    }
}

/// An action that holds nothing on purpose.
pub(crate) struct Action<'a>(&'a Together, Vec<Up>);

impl Drop for Action<'_> {
    fn drop(&mut self) {
        self.0.forget(&self.1);
    }
}

impl Together {
    /// What is in the hands of whoever has the turn, before an action.
    pub(crate) fn action(&self) -> Action<'_> {
        Action(self, self.theirs(&self.whose_turn()))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The next call is this one's.
    pub fn turn(&self, who: &str) {
        let mut all = self.lock();
        if all.turn != who {
            all.turn = who.to_string();
        }
    }

    pub fn whose_turn(&self) -> String {
        self.lock().turn.clone()
    }

    /// Whoever has the turn writes in this tab, until that is dropped.
    pub(crate) fn writing(&self, tab: &str) -> Writing<'_> {
        let mut all = self.lock();
        let who = all.turn.clone();
        all.tabs.entry(tab.to_string()).or_default().writes = Some(who);
        Writing(self)
    }

    /// Whether this input of whoever has the turn could go to the tab now, or
    /// why not.
    pub(crate) fn free(&self, tab: &str, method: &str, params: &Value) -> Result<(), String> {
        let all = self.lock();
        all.tabs.get(tab).and_then(|t| t.taken(&all.turn, method, params)).map_or(Ok(()), Err)
    }

    /// The modifiers others hold in this tab. A game asks for them with every
    /// key; a click and what is written mean what their own agent says.
    pub fn modifiers(&self, who: &str, tab: &str) -> i64 {
        let all = self.lock();
        let held = all.tabs.get(tab).into_iter().flat_map(|t| &t.keys).filter(|k| k.by.iter().any(|b| b.who != who));
        held.fold(0, |all, k| all | bit(&k.code))
    }

    /// An input of `hand`'s (of the one whose turn it is) on its way. What is
    /// `sent` of it is sent under the lock, so that the page hears it in the
    /// order it is written down here.
    pub(crate) fn passes<T>(&self, hand: Option<&Hand>, tab: &str, session: &str, method: &str, params: Value, sent: impl FnOnce(Goes) -> T) -> T {
        let mut all = self.lock();
        let hand = hand.cloned().unwrap_or_else(|| Hand { who: all.turn.clone(), order: false });
        let mut here = all.tabs.remove(tab).unwrap_or_default();
        let (goes, news) = here.passes(&hand, session, method, params);
        if !here.keys.is_empty() || here.mouse.is_some() || here.writes.is_some() {
            all.tabs.insert(tab.to_string(), here);
        }
        if let Some(what) = news.map(|n| (hand.who, n)).filter(|n| !all.news.contains(n)) {
            all.news.push(what);
        }
        sent(goes)
    }

    /// A new document is in the tab.
    pub(crate) fn anew(&self, tab: &str) {
        if let Some(t) = self.lock().tabs.get_mut(tab) {
            t.keys.clear();
            t.mouse = None;
        }
    }

    /// `who` is told this with its next answer.
    pub(crate) fn say(&self, who: &str, what: String) {
        self.lock().news.push((who.to_string(), what));
    }

    /// What this one has to be told, once.
    pub fn news(&self, who: &str) -> Vec<String> {
        let mut all = self.lock();
        let (own, rest) = std::mem::take(&mut all.news).into_iter().partition(|(w, _)| w == who);
        all.news = rest;
        let own: Vec<(String, String)> = own;
        own.into_iter().map(|(_, what)| what).collect()
    }

    /// An action of whoever has the turn is over that holds nothing on
    /// purpose, also where it was cut off on its way: nobody waits for what it
    /// had in its hands, beside what it `held` before.
    pub(crate) fn forget(&self, held: &[Up]) {
        let mut all = self.lock();
        let hand = Hand { who: all.turn.clone(), order: false };
        for (tab, t) in &mut all.tabs {
            let had = |method: &str, code: &str| held.iter().any(|u| u.tab == *tab && u.method == method && code_of(&u.params) == code);
            t.keys.iter_mut().filter(|k| !had(KEY, &k.code)).for_each(|k| k.by.retain(|b| *b != hand));
            t.keys.retain(|k| !k.by.is_empty());
            t.mouse = t.mouse.take().filter(|m| m.stands || m.by != hand || had(MOUSE, ""));
        }
    }

    /// The button that is down in this tab stays down after the call, or is in
    /// the hands of its agent again.
    pub(crate) fn stands(&self, tab: &str, stands: bool) {
        if let Some(m) = self.lock().tabs.get_mut(tab).and_then(|t| t.mouse.as_mut()) {
            m.stands = stands;
        }
    }

    /// What this one holds, as what lets go of it. Each goes by [`Self::passes`]
    /// again: a key somebody else holds too stays down.
    pub fn theirs(&self, who: &str) -> Vec<Up> {
        let all = self.lock();
        let mut ups = Vec::new();
        for (tab, t) in &all.tabs {
            let up = |hand: &Hand, session: &str, method, params| Up { hand: hand.clone(), tab: tab.clone(), session: session.into(), method, params };
            for k in &t.keys {
                ups.extend(k.by.iter().filter(|b| b.who == who).map(|b| up(b, &k.session, KEY, k.up.clone())));
            }
            ups.extend(t.mouse.iter().filter(|m| m.by.who == who).map(|m| {
                up(&m.by, &m.session, MOUSE, json!({"type": "mouseReleased", "x": m.at.0, "y": m.at.1, "button": m.button, "buttons": 0, "clickCount": 1}))
            }));
        }
        ups
    }
}

impl Tab {
    /// Why this input of `who`'s has to wait.
    fn taken(&self, who: &str, method: &str, params: &Value) -> Option<String> {
        let kind = word(params, "type");
        let goes_down = matches!(kind, "mousePressed" | "keyDown" | "rawKeyDown" | "touchStart");
        if let Some(by) = self.writes.as_ref().filter(|by| goes_down && *by != who) {
            return Some(format!("{} is writing in this page just now, and what you press would get into it. A page has one place for the keyboard: wait until it is done, or work in a tab of your own", called(by)));
        }
        let mouse = matches!(method, MOUSE | "Input.dispatchDragEvent") && kind != "mouseWheel";
        let by = self.mouse.as_ref().filter(|m| mouse && m.by.who != who).map(|m| &m.by.who)?;
        Some(format!("{} holds the mouse button down in this page (a drag), and a page has only one mouse: wait until it lets go, or work in a tab of your own", called(by)))
    }

    fn passes(&mut self, hand: &Hand, session: &str, method: &str, mut params: Value) -> (Goes, Option<String>) {
        if let Some(why) = self.taken(&hand.who, method, &params) {
            return (Goes::No(why), None);
        }
        let kind = word(&params, "type").to_string();
        match (method, kind.as_str()) {
            (KEY, "keyDown" | "rawKeyDown") => {
                let news = self.down(hand, session, &mut params);
                (Goes::On(params), news)
            }
            (KEY, "keyUp") => {
                let code = code_of(&params);
                let Some(at) = self.keys.iter().position(|k| k.code == code) else {
                    // An order's was let go already.
                    return (if hand.order { Goes::Nowhere } else { Goes::On(params) }, None);
                };
                self.keys[at].by.retain(|b| b != hand);
                if !self.keys[at].by.is_empty() {
                    return (Goes::Nowhere, None);
                }
                self.keys.remove(at);
                (Goes::On(params), None)
            }
            (MOUSE, "mousePressed") => {
                let at = (params["x"].clone(), params["y"].clone());
                self.mouse = Some(Mouse { by: hand.clone(), session: session.into(), button: word(&params, "button").into(), at, stands: false });
                (Goes::On(params), None)
            }
            (MOUSE, "mouseReleased") => {
                let gone = self.mouse.take().is_none() && hand.order;
                (if gone { Goes::Nowhere } else { Goes::On(params) }, None)
            }
            (MOUSE, "mouseMoved") => {
                if let Some(m) = &mut self.mouse {
                    m.at = (params["x"].clone(), params["y"].clone());
                }
                (Goes::On(params), None)
            }
            _ => (Goes::On(params), None),
        }
    }

    /// A key goes down, and what its agent has to know of it.
    fn down(&mut self, hand: &Hand, session: &str, params: &mut Value) -> Option<String> {
        let code = code_of(params);
        let Some(key) = self.keys.iter_mut().find(|k| k.code == code) else {
            let mut up = json!({"type": "keyUp"});
            for k in ["key", "code", "windowsVirtualKeyCode", "nativeVirtualKeyCode", "location"] {
                if let Some(v) = params.get(k) {
                    up[k] = v.clone();
                }
            }
            self.keys.push(Key { code, session: session.into(), up, by: vec![hand.clone()] });
            return None;
        };
        if key.by.contains(hand) {
            return None;
        }
        let others: Vec<String> = key.by.iter().filter(|b| b.who != hand.who).map(|b| called(&b.who)).collect();
        key.by.push(hand.clone());
        params["autoRepeat"] = json!(true);
        (!others.is_empty()).then(|| format!("(The key \"{}\" was held down by {} already. A page has one keyboard: it takes yours for the same press, and the key is up when the last of you lets go.)", word(params, "key"), others.join(" and ")))
    }
}

fn code_of(params: &Value) -> String {
    let code = word(params, "code");
    if code.is_empty() { word(params, "key").to_lowercase() } else { code.to_string() }
}

/// What the agent with this id is called.
fn called(who: &str) -> String {
    super::super::host::called(who)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(kind: &str, code: &str) -> Value {
        json!({"type": kind, "key": code.to_lowercase(), "code": code, "modifiers": 0})
    }

    fn mouse(kind: &str, x: i64) -> Value {
        json!({"type": kind, "x": x, "y": 5, "button": "left"})
    }

    fn hand(who: &str) -> Hand {
        Hand { who: who.into(), order: who != "a" }
    }

    /// Whether whoever has the turn could press the mouse there.
    fn free(t: &Together, tab: &str) -> bool {
        t.free(tab, MOUSE, &mouse("mousePressed", 1)).is_ok()
    }

    fn goes(t: &Together, who: &str, params: Value) -> Goes {
        let method = if params.get("x").is_some() { MOUSE } else { KEY };
        t.passes(Some(&hand(who)), "tab", "s", method, params, |g| g)
    }

    #[test]
    fn a_key_two_hold_is_up_when_the_last_lets_go() {
        let t = Together::default();
        assert_eq!(goes(&t, "a", key("keyDown", "KeyD")), Goes::On(key("keyDown", "KeyD")));
        assert_eq!(goes(&t, "b", key("keyDown", "ArrowUp")), Goes::On(key("keyDown", "ArrowUp")));
        assert!(t.news("a").is_empty() && t.news("b").is_empty());
        let Goes::On(second) = goes(&t, "b", key("keyDown", "KeyD")) else { panic!() };
        assert_eq!(second["autoRepeat"], true);
        assert!(t.news("a").is_empty());
        let news = t.news("b");
        assert!(news.len() == 1 && news[0].contains("\"keyd\" was held down by a already"), "{news:?}");
        assert!(t.news("b").is_empty(), "told once");
        assert_eq!(goes(&t, "a", key("keyUp", "KeyD")), Goes::Nowhere);
        assert_eq!(goes(&t, "b", key("keyUp", "KeyD")), Goes::On(key("keyUp", "KeyD")));
        // One that nobody is known to hold: a call means what it says.
        assert_eq!(goes(&t, "a", key("keyUp", "KeyQ")), Goes::On(key("keyUp", "KeyQ")));
        assert_eq!(goes(&t, "b", key("keyUp", "KeyQ")), Goes::Nowhere);
        // Its own again is no news: a key that repeats.
        goes(&t, "b", key("keyDown", "ArrowUp"));
        assert!(t.news("b").is_empty());
    }

    #[test]
    fn who_ends_lets_go_of_its_own_only() {
        let t = Together::default();
        for (who, code) in [("a", "KeyA"), ("a", "KeyD"), ("b", "KeyD"), ("b", "ArrowLeft")] {
            goes(&t, who, key("keyDown", code));
        }
        goes(&t, "a", mouse("mousePressed", 10));
        goes(&t, "a", mouse("mouseMoved", 30));
        let ups = t.theirs("a");
        assert_eq!(ups.iter().map(|u| (u.method, code_of(&u.params))).collect::<Vec<_>>(), [(KEY, "KeyA".into()), (KEY, "KeyD".into()), (MOUSE, String::new())]);
        assert_eq!((&ups[2].params["x"], &ups[2].params["button"]), (&json!(30), &json!("left")));
        let went: Vec<bool> = ups.into_iter().map(|u| t.passes(Some(&u.hand), &u.tab, &u.session, u.method, u.params, |g| matches!(g, Goes::On(_)))).collect();
        assert_eq!(went, [true, false, true], "the key the other holds, too, stays down");
        assert!(t.theirs("a").is_empty());
        assert_eq!(t.theirs("b").len(), 2);
    }

    #[test]
    fn a_drag_and_a_text_are_not_broken_into() {
        let t = Together::default();
        t.turn("b");
        goes(&t, "a", mouse("mousePressed", 10));
        for kind in ["mouseMoved", "mousePressed", "mouseReleased"] {
            assert!(matches!(goes(&t, "b", mouse(kind, 50)), Goes::No(why) if why.starts_with("a holds the mouse button")), "{kind}");
        }
        assert!(!free(&t, "tab"));
        assert!(matches!(goes(&t, "b", mouse("mouseWheel", 50)), Goes::On(_)) && matches!(goes(&t, "b", key("keyDown", "KeyW")), Goes::On(_)));
        // Another tab has a mouse of its own.
        assert!(free(&t, "other"));
        goes(&t, "a", mouse("mouseReleased", 40));
        assert!(matches!(goes(&t, "b", mouse("mousePressed", 50)), Goes::On(_)));
        goes(&t, "b", mouse("mouseReleased", 50));

        t.turn("a");
        let writing = t.writing("tab");
        assert!(matches!(goes(&t, "b", key("keyDown", "KeyX")), Goes::No(why) if why.starts_with("a is writing")));
        assert!(matches!(goes(&t, "b", key("keyUp", "KeyW")), Goes::On(_)), "letting go is always possible");
        assert!(free(&t, "tab"), "it presses in its field itself");
        assert!(t.passes(None, "tab", "s", KEY, key("keyDown", "KeyH"), |g| matches!(g, Goes::On(_))));
        drop(writing);
        assert!(matches!(goes(&t, "b", key("keyDown", "KeyX")), Goes::On(_)));
    }

    #[test]
    fn an_action_that_is_cut_off_leaves_nobody_waiting() {
        let t = Together::default();
        t.turn("a");
        goes(&t, "a", key("keyDown", "ShiftLeft"));
        let action = t.action();
        goes(&t, "a", mouse("mousePressed", 10));
        goes(&t, "a", key("keyDown", "KeyC"));
        goes(&t, "b", key("keyDown", "KeyB"));
        drop(action);
        assert_eq!(t.theirs("a").iter().map(|u| code_of(&u.params)).collect::<Vec<_>>(), ["ShiftLeft"]);
        t.turn("b");
        assert!(t.theirs("b").len() == 1 && free(&t, "tab"));
        // What an order of the agent holds is not its call's.
        let action = t.action();
        goes(&t, "b", key("keyDown", "KeyE"));
        drop(action);
        assert_eq!(t.theirs("b").len(), 2);
    }

    #[test]
    fn a_game_hears_the_shift_of_the_other() {
        let t = Together::default();
        goes(&t, "a", key("keyDown", "ShiftLeft"));
        assert_eq!((t.modifiers("a", "tab"), t.modifiers("b", "tab"), t.modifiers("b", "other")), (0, 8, 0));
    }
}

/// Two agents in one page of a real browser.
#[cfg(test)]
mod live {
    use super::*;
    use crate::control::testkit::{act, chrome, config, daemon, post};
    use crate::control::{stop, Daemon, ProfileNaming};
    use crate::session::Page;
    use base64::Engine as _;
    use std::time::{Duration, Instant};

    /// What is down now, and all that came.
    const PAGE: &str = "<title>two</title><body style='margin:0;height:600px'><input id=text style='position:absolute;left:20px;top:20px;width:300px'>\
<button id=b style='position:absolute;left:500px;top:20px;width:100px;height:40px'>Press</button><script>\
window.down=new Set();window.said=[];window.clicks=0;b.onclick=()=>clicks++;\
onkeydown=e=>{down.add(e.code);said.push((e.repeat?'again ':'down ')+e.code)};onkeyup=e=>{down.delete(e.code);said.push('up '+e.code)};\
for(const t of ['mousedown','mouseup'])addEventListener(t,e=>{said.push(t+' '+e.clientX);t=='mousedown'?down.add('mouse'):down.delete('mouse')});\
addEventListener('mousemove',e=>{if(down.has('mouse'))said.push('drag '+e.clientX)})</script>";

    async fn open() -> Option<(Daemon, Page, tempfile::TempDir)> {
        let chrome = chrome()?;
        let data = tempfile::tempdir().unwrap();
        let d = daemon(config(&chrome, data.path()), ProfileNaming::Process);
        assert_eq!(post(&d, "/start", None, json!({})).await.0, 200);
        assert_eq!(post(&d, "/handoff", None, json!({"to": "b", "co": true})).await.0, 200);
        let url = format!("data:text/html;base64,{}", base64::engine::general_purpose::STANDARD.encode(PAGE));
        a(&d, "navigate", json!({"url": url})).await;
        let page = d.state.instance().unwrap().focused_page().await.unwrap();
        Some((d, page, data))
    }

    async fn does(d: &Daemon, who: Option<&str>, action: &str, params: Value) {
        let (status, r) = act(d, who, action, params).await;
        assert!(status == 200 && r["error"].is_null(), "{who:?} {action}: {status} {r}");
    }

    async fn a(d: &Daemon, action: &str, params: Value) {
        does(d, None, action, params).await;
    }

    async fn b(d: &Daemon, action: &str, params: Value) {
        does(d, Some("b"), action, params).await;
    }

    // What watches a tab beside its own session neither takes its place nor
    // ends the pictures of another one.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn live_pictures_of_one_tab_go_on_when_those_of_another_end() {
        let Some((d, page, _data)) = open().await else { return };
        let inst = d.state.instance().unwrap();
        let cdp = inst.cdp().clone();
        let tab = page.target_id().to_string();
        let own = |inst: &crate::BrowserInstance| inst.registry().get(&tab).and_then(|t| t.session_id);
        let had = own(&inst);
        assert!(had.is_some());
        page.evaluate("setInterval(()=>b.style.left=(400+Date.now()/10%200)+'px',30),1").await.unwrap();
        let how = json!({"format": "jpeg", "quality": 50, "everyNthFrame": 1});
        let first = inst.attach_beside(&tab).await.unwrap();
        let mut frames = cdp.subscribe(crate::EventFilter::method("Page.screencastFrame").session(first.clone()));
        cdp.send("Page.startScreencast", how.clone(), Some(&first)).await.unwrap();
        // Again and again: each begins at once, whatever the one before did.
        for _ in 0..3 {
            let other = inst.attach_beside(&tab).await.unwrap();
            cdp.send("Page.startScreencast", how.clone(), Some(&other)).await.unwrap();
            cdp.send("Target.detachFromTarget", json!({"sessionId": other}), None).await.unwrap();
        }
        while frames.try_recv().is_some_and(|e| cdp.hand("Page.screencastFrameAck", json!({"sessionId": e.params["sessionId"]}), Some(&first)).is_ok()) {}
        for n in 0..5 {
            let e = tokio::time::timeout(Duration::from_secs(10), frames.recv()).await.unwrap_or_else(|_| panic!("no more pictures after {n}")).unwrap();
            cdp.hand("Page.screencastFrameAck", json!({"sessionId": e.params["sessionId"]}), Some(&first)).unwrap();
        }
        assert_eq!(own(&inst), had);
        // The tab is worked in as before, and at once.
        let from = Instant::now();
        a(&d, "send_keys", json!({"keys": "Tab"})).await;
        assert!(from.elapsed() < Duration::from_secs(8), "{:?}", from.elapsed());
        stop::kill_session_bounded(&d.state, 10.0).await;
    }

    async fn says(page: &Page, code: &str) -> String {
        page.evaluate(code).await.unwrap().as_str().unwrap_or("").to_string()
    }

    async fn down(page: &Page) -> String {
        says(page, "[...down].sort().join(' ')").await
    }

    /// The hands of an order `b` gave, which work beside the calls of all.
    fn order(page: &Page, method: &str, params: Value) -> Result<(), crate::CdpError> {
        page.cdp().hand_as(&Hand { who: "b".into(), order: true }, page.target_id(), method, params, page.session_id())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn what_one_holds_stays_down_whatever_the_other_does() {
        let Some((d, page, _data)) = open().await else { return };
        a(&d, "key_down", json!({"key": "w"})).await;
        b(&d, "key_down", json!({"key": "ArrowUp"})).await;
        b(&d, "mouse_click", json!({"x": 550, "y": 40})).await;
        b(&d, "key_press", json!({"key": "ArrowLeft"})).await;
        assert_eq!(down(&page).await, "ArrowUp KeyW");
        assert_eq!(page.evaluate("clicks").await.unwrap(), json!(1));
        a(&d, "key_up", json!({"key": "w"})).await;
        assert_eq!(down(&page).await, "ArrowUp");
        // The same key: one press for the page, up with the last of them.
        a(&d, "key_down", json!({"key": "ArrowUp"})).await;
        assert!(page.cdp().together().news("anonymous").join(" ").contains("was held down by b already"));
        b(&d, "key_up", json!({"key": "ArrowUp"})).await;
        assert_eq!(down(&page).await, "ArrowUp");
        a(&d, "key_up", json!({"key": "ArrowUp"})).await;
        assert_eq!(down(&page).await, "");
        let said = says(&page, "said.filter(s=>s.includes('ArrowUp')).join(', ')").await;
        assert_eq!(said, "down ArrowUp, again ArrowUp, up ArrowUp");
        stop::kill_session_bounded(&d.state, 10.0).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn who_breaks_off_lets_go_of_its_own_only() {
        let Some((d, page, _data)) = open().await else { return };
        a(&d, "key_down", json!({"key": "w"})).await;
        b(&d, "key_down", json!({"key": "ArrowUp"})).await;
        order(&page, KEY, json!({"type": "keyDown", "key": "l", "code": "KeyL"})).unwrap();
        b(&d, "mouse_down", json!({"x": 300, "y": 300})).await;
        assert_eq!(down(&page).await, "ArrowUp KeyL KeyW mouse");
        page.cdp().let_go("b");
        // Nobody waits for the answers: the page hears it a moment later.
        let from = Instant::now();
        while down(&page).await != "KeyW" {
            assert!(from.elapsed() < Duration::from_secs(10), "{}", down(&page).await);
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let said = says(&page, "said.filter(s=>s.includes('up')).sort().join(', ')").await;
        assert_eq!(said, "mouseup 300, up ArrowUp, up KeyL");
        // The mouse is free again.
        a(&d, "mouse_click", json!({"x": 550, "y": 40})).await;
        assert_eq!(page.evaluate("clicks").await.unwrap(), json!(1));
        stop::kill_session_bounded(&d.state, 10.0).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn two_who_drag_do_so_one_after_the_other() {
        let Some((d, page, _data)) = open().await else { return };
        // While one holds the button the other is told, and nothing is done.
        a(&d, "mouse_down", json!({"x": 100, "y": 300})).await;
        let from = Instant::now();
        let (_, r) = act(&d, Some("b"), "mouse_click", json!({"x": 550, "y": 40})).await;
        assert!(r.to_string().contains("holds the mouse button down in this page") && from.elapsed() < Duration::from_secs(10), "{r}");
        b(&d, "key_press", json!({"key": "k"})).await;
        a(&d, "mouse_move", json!({"x": 200, "y": 300})).await;
        a(&d, "mouse_up", json!({"x": 200, "y": 300})).await;
        assert_eq!(page.evaluate("clicks").await.unwrap(), json!(0));
        let said = says(&page, "said.filter(s=>s.startsWith('mouse')).join(', ')").await;
        assert_eq!(said, "mousedown 100, mouseup 200");
        assert_eq!(says(&page, "said.filter(s=>s.startsWith('drag')).pop()").await, "drag 200");
        page.evaluate("said.length=0").await.unwrap();
        // Two whole drags asked for at the same moment: each is one piece.
        let (one, two) = (json!({"x1": 100, "y1": 300, "x2": 250, "y2": 300}), json!({"x1": 700, "y1": 300, "x2": 900, "y2": 300}));
        tokio::join!(a(&d, "mouse_drag", one), b(&d, "mouse_drag", two));
        let said = says(&page, "said.map(s=>s.startsWith('drag')?(s.slice(5)<500?'left':'right'):s).filter((s,i,l)=>s!=l[i-1]).join(', ')").await;
        let (left, right) = ("mousedown 100, left, mouseup 250", "mousedown 700, right, mouseup 900");
        assert!(said == format!("{left}, {right}") || said == format!("{right}, {left}"), "{said}");
        stop::kill_session_bounded(&d.state, 10.0).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_text_stays_whole_while_the_other_plays() {
        let Some((d, page, _data)) = open().await else { return };
        a(&d, "mouse_click", json!({"x": 100, "y": 30})).await;
        let text = "The quick brown fox jumps over it";
        let pressed = async {
            let (mut held_back, mut moved) = (0, 0);
            for i in 0..40 {
                match order(&page, KEY, json!({"type": "keyDown", "key": "x", "code": "KeyX", "text": "x"})) {
                    Err(e) => {
                        assert!(e.to_string().contains("is writing in this page just now"), "{e}");
                        held_back += 1;
                        // To move the mouse disturbs no text.
                        order(&page, MOUSE, json!({"type": "mouseMoved", "x": 400 + i, "y": 400})).unwrap();
                        moved += 1;
                    }
                    Ok(()) => order(&page, KEY, json!({"type": "keyUp", "key": "x", "code": "KeyX"})).unwrap(),
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            (held_back, moved)
        };
        let typed = a(&d, "type_paced", json!({"text": text, "cps": 40}));
        let ((), (held_back, moved)) = tokio::join!(typed, pressed);
        assert!(held_back > 5 && moved == held_back, "{held_back}");
        let all = says(&page, "text.value").await;
        assert!(all.trim_matches('x') == text, "{all}");
        stop::kill_session_bounded(&d.state, 10.0).await;
    }
}
