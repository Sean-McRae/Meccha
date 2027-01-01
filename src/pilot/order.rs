//! `play` with an order: Computer's own player in a page.
//!
//! What moves does not wait for a model that thinks, so the agent gives its
//! hands an order and goes on thinking while they follow it
//! ([`meccha_desk::order`]). Here a tab is the desk they work at: one window,
//! the pictures the page draws, its trusted keys and mouse. The words, what
//! ends an order and what is told of it are those of Computer, because it is
//! the same player; what one learns there goes here.
//!
//! - It has a session of its own with the page, so that neither another tab
//!   nor a picture taken meanwhile gets between it and what it sees.
//! - Never a control: what has the keyboard, and what lies under a click, is
//!   asked of the page right before, and one that would be pressed or written
//!   in ends the order.
//! - Each agent has a player of its own, and several play in one page at
//!   once. Who holds which key and the mouse there is written down for all of
//!   them ([`meccha_browser::input::together`]).
//! - It ends when the page goes elsewhere, when the agent does something else
//!   there, when the turn is broken off, and when nobody looks at it.

use super::film;
use super::*;
use crate::browser::cdp::{CdpClient, CdpError, EventFilter};
use crate::browser::input::dialogs;
use crate::browser::input::keys::{dom_key, key_event, vk_for};
use crate::browser::input::together::{Hand, PATIENCE};
use crate::browser::stream::frames::decode_frame;
use crate::browser::stream::screencast::{cast_params, ConsumerGuard, SizeGate};
use crate::tools::browser::client_id_for;
use meccha_desk::hands::{Ask, Hands, Reply as Told, Shared, Shown, Watch as Follows};
use meccha_desk::{Act, Button, Desk, Focus, Node, Picture, Pointer, Rect, Screen, Sent, Step, Tree, Window, WindowDo};
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::sync::{Condvar, Weak};
use tokio::runtime::Handle;

/// What an order says it runs in, where that is a page.
pub const PAGE: &str = "the page";

type Job = Box<dyn FnOnce(&mut Hands) + Send>;
type Done<T> = meccha_desk::Result<T>;

/// The page's controls that can be seen, and what has the keyboard.
const CONTROLS_JS: &str = include_str!("controls.js");
/// How long the page is waited for: its first picture, and what it says.
const FIRST: Duration = Duration::from_secs(3);
const SAYS: Duration = Duration::from_secs(2);

/// Whether a call of `play` gives an order, or is about one. With steps, or
/// only a time to watch, it is the other `play`, which films.
pub fn is(params: &Map<String, Value>) -> bool {
    params.contains_key("code") || !params.contains_key("steps") && !params.contains_key("seconds")
}

/// What the page shows, as it comes.
#[derive(Default)]
struct Live {
    newest: Mutex<Newest>,
    came: Condvar,
}

#[derive(Clone, Default)]
struct Newest {
    id: u64,
    data: Arc<String>,
    size: (i32, i32),
    /// When the browser drew it.
    drawn: Option<Instant>,
    /// How often the page has gone elsewhere, and whether it is gone itself.
    went: u64,
    over: bool,
}

impl Live {
    fn now(&self) -> Newest {
        self.newest.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    fn change(&self, f: impl FnOnce(&mut Newest)) {
        f(&mut self.newest.lock().unwrap_or_else(|p| p.into_inner()));
        self.came.notify_all();
    }

    /// Until there is a newer picture than this one, or `most` is over.
    fn after(&self, id: u64, most: Duration) -> bool {
        let newest = self.newest.lock().unwrap_or_else(|p| p.into_inner());
        let (now, _) = self.came.wait_timeout_while(newest, most, |n| n.id <= id && !n.over).unwrap_or_else(|p| p.into_inner());
        now.id > id
    }
}

/// The page's live pictures: on while an order runs.
struct Cast {
    /// The browser's own state holds the player.
    state: Weak<DaemonState>,
    cdp: CdpClient,
    session: String,
    rt: Handle,
    live: Arc<Live>,
    /// Keeps the page awake meanwhile.
    on: Mutex<Option<ConsumerGuard>>,
}

impl Cast {
    fn on(&self) -> Done<()> {
        let mut on = self.on.lock().unwrap_or_else(|p| p.into_inner());
        if on.is_some() {
            return Ok(());
        }
        let had = self.live.now().id;
        let state = self.state.upgrade().ok_or("the browser is gone")?;
        *on = Some(self.rt.block_on(ConsumerGuard::new(&state)));
        self.rt.block_on(self.cdp.send("Page.startScreencast", cast_params(), Some(&self.session))).map_err(|e| format!("the browser gives no live pictures: {e}"))?;
        if self.live.after(had, FIRST) { Ok(()) } else { Err("the page has shown no picture yet: look at it with shot, and try again".into()) }
    }

    fn off(&self) {
        let Some(guard) = self.on.lock().unwrap_or_else(|p| p.into_inner()).take() else { return };
        let _ = self.cdp.hand("Page.stopScreencast", Value::Null, Some(&self.session));
        let _in = self.rt.enter();
        drop(guard);
    }
}

/// A tab as the desk of the hands.
struct Tab {
    /// The agent whose hands these are.
    hand: Hand,
    inst: Arc<BrowserInstance>,
    target: String,
    cast: Arc<Cast>,
    /// The newest picture, read.
    seen: (u64, Option<Picture>),
    drawn: Option<Instant>,
    /// The buttons and keys that are down, and where the pointer is.
    keys: Vec<String>,
    button: Option<Button>,
    at: (i32, i32),
}

const ONLY: &str = "an order in a page has only its keys and its mouse";

impl Tab {
    fn ask(&self, code: &str) -> Done<Value> {
        let c = &self.cast;
        let ask = json!({"expression": code, "returnByValue": true});
        let said = c.rt.block_on(async { tokio::time::timeout(SAYS, c.cdp.send("Runtime.evaluate", ask, Some(&c.session))).await });
        match said {
            Ok(Ok(r)) if r.get("exceptionDetails").is_none() => Ok(r.pointer("/result/value").cloned().unwrap_or(Value::Null)),
            _ => Err("the page does not say what its controls are, so nothing more was pressed there".into()),
        }
    }

    fn modifiers(&self) -> i64 {
        let own: i64 = [("alt", 1), ("ctrl", 2), ("win", 4), ("shift", 8)].iter().filter(|(k, _)| self.keys.iter().any(|d| d.trim_start_matches("right") == *k)).map(|(_, bit)| bit).sum();
        own | self.cast.cdp.together().modifiers(&self.hand.who, &self.target)
    }

    /// Everything goes out in this order and nobody waits for an answer, only
    /// for another agent's click to be over.
    fn send(&self, method: &str, params: Value) -> Done<()> {
        let until = Instant::now() + PATIENCE;
        loop {
            match self.cast.cdp.hand_as(&self.hand, &self.target, method, params.clone(), &self.cast.session) {
                Err(CdpError::Refused(_)) if Instant::now() < until => std::thread::sleep(Duration::from_millis(5)),
                r => return r.map_err(|e| e.to_string()),
            }
        }
    }

    /// Whether a key that presses, or any that writes, may go out: not to a
    /// control. An order looks at that now and then; the page says it at once.
    fn fence(&self, presses: bool) -> Done<()> {
        let has = self.ask(&format!("({CONTROLS_JS})(false)"))?;
        let Some(c) = has.get(0) else { return Ok(()) };
        let (role, name) = (c["role"].as_str().unwrap_or("control"), c["name"].as_str().unwrap_or(""));
        if !presses && matches!(role, "button" | "link" | "checkbox" | "switch") {
            return Ok(());
        }
        Err(format!("the keys would go to the {role} \"{name}\", which has the keyboard now. An order is only for what moves, not for writing or pressing controls"))
    }

    fn key(&mut self, name: &str, down: bool) -> Done<()> {
        // The page knows some of them by other names.
        let key = match name {
            "up" | "down" | "left" | "right" => format!("arrow{name}"),
            "win" => "meta".into(),
            "altgr" => "alt".into(),
            k => k.strip_prefix("right").or(k.strip_prefix("num")).filter(|k| !k.is_empty()).unwrap_or(k).to_string(),
        };
        let spec = vk_for(&key).map_err(|e| e.message)?;
        // What has the keyboard now would be pressed by it, or written in.
        if down && (spec.text.is_some() || matches!(key.as_str(), "delete" | "backspace")) {
            self.fence(matches!(key.as_str(), "space" | "enter"))?;
        }
        if down {
            self.keys.push(name.into());
        } else {
            self.keys.retain(|k| k != name);
        }
        let with = self.modifiers();
        let mut event = key_event(if down { "keyDown" } else { "keyUp" }, &dom_key(&key, &spec.code, spec.text.as_deref()), &spec, with);
        if let Some(text) = spec.text.filter(|_| down && with & !8 == 0) {
            event.insert("text".into(), json!(text));
        }
        self.send("Input.dispatchKeyEvent", Value::Object(event))
    }

    fn mouse(&self, kind: &str, button: Option<Button>, count: u8) -> Done<()> {
        let name = |b: Option<Button>| match b {
            Some(Button::Left) => ("left", 1),
            Some(Button::Right) => ("right", 2),
            Some(Button::Middle) => ("middle", 4),
            None => ("none", 0),
        };
        self.send("Input.dispatchMouseEvent", json!({"type": kind, "x": self.at.0, "y": self.at.1, "button": name(button).0, "buttons": name(self.button).1, "clickCount": count, "modifiers": self.modifiers()}))
    }
}

impl Desk for Tab {
    fn kind(&self) -> &'static str {
        "a page"
    }

    fn screens(&mut self) -> Done<Vec<Screen>> {
        let (w, h) = self.cast.live.now().size;
        Ok(vec![Screen { name: "page".into(), rect: Rect::new(0, 0, w, h), scale: 1.0, main: true }])
    }

    fn windows(&mut self) -> Done<Vec<Window>> {
        let now = self.cast.live.now();
        let tab = self.inst.registry().get(&self.target).filter(|t| t.is_page() && !now.over && self.inst.is_alive());
        // One that went elsewhere is another one.
        let window = |title: String| Window { id: now.went + 1, title, program: PAGE.into(), file: "page".into(), pid: now.went as u32 + 1, rect: Rect::new(0, 0, now.size.0, now.size.1), front: true, ..Window::default() };
        Ok(tab.map(|t| window(t.title.clone())).into_iter().collect())
    }

    fn tree(&mut self, _: u64, most: usize) -> Done<Tree> {
        let said = self.ask(&format!("({CONTROLS_JS})(true)"))?;
        let nodes = said.as_array().into_iter().flatten().take(most).filter_map(|c| {
            let n = |k: &str| c.get(k).and_then(Value::as_f64).unwrap_or(0.0).round() as i32;
            Some(Node { role: c["role"].as_str()?.into(), name: c["name"].as_str().unwrap_or("").into(), rect: Rect::new(n("x"), n("y"), n("w"), n("h")), focused: c["focused"] == true, secret: c["role"] == "password box", ..Node::default() })
        });
        Ok(Tree { nodes: nodes.collect(), ..Tree::default() })
    }

    fn node(&mut self, _: &str) -> Done<Option<Node>> {
        Ok(None)
    }

    fn focus(&mut self) -> Done<Focus> {
        Ok(Focus::default())
    }

    fn act(&mut self, _: &str, _: &Act) -> Done<bool> {
        Ok(false)
    }

    fn capture(&mut self, area: Rect) -> Done<Picture> {
        let now = self.cast.live.now();
        if self.seen.0 != now.id {
            let p = decode_frame(&now.data).map_err(|e| e.message)?;
            let p = Picture { w: p.width(), h: p.height(), rgb: p.into_raw() };
            self.seen = (now.id, Some(p.sized(now.size.0.max(1) as u32, now.size.1.max(1) as u32)));
        }
        let all = self.seen.1.as_ref().ok_or("the page has shown no picture yet")?;
        self.drawn = now.drawn;
        let whole = Rect::new(0, 0, all.w as i32, all.h as i32);
        Ok(if area == whole { all.clone() } else { all.cut(area) })
    }

    fn taken(&mut self) -> Option<Instant> {
        self.drawn
    }

    fn next(&mut self, most: Duration) {
        self.cast.live.after(self.seen.0, most);
    }

    fn pointer(&mut self) -> Done<Pointer> {
        Ok(Pointer { x: self.at.0, y: self.at.1, ..Pointer::default() })
    }

    /// Nobody but the order is in this tab: a person who goes into one of
    /// Meccha's gets it, and then no call works there.
    fn person(&mut self) -> Done<meccha_desk::Person> {
        Ok(meccha_desk::Person::default())
    }

    fn takes(&mut self, _: u64, _: Option<&str>, _: &Step) -> Done<Sent> {
        Ok(Sent::Yes)
    }

    fn deliver(&mut self, _: u64, _: Option<&str>, steps: &[Step]) -> Done<()> {
        self.input(steps)
    }

    fn input(&mut self, steps: &[Step]) -> Done<()> {
        for step in steps {
            match step {
                Step::Press { key } => self.key(key, true)?,
                Step::Let { key } => self.key(key, false)?,
                Step::Move { x, y } => {
                    self.at = (*x, *y);
                    self.mouse("mouseMoved", self.button, 0)?;
                }
                Step::MoveBy { x, y } => {
                    self.at = (self.at.0 + x, self.at.1 + y);
                    self.mouse("mouseMoved", self.button, 0)?;
                }
                Step::Down { button, count } => {
                    self.button = Some(*button);
                    self.mouse("mousePressed", Some(*button), *count)?;
                }
                Step::Up { button, count } => {
                    self.button = None;
                    self.mouse("mouseReleased", Some(*button), *count)?;
                }
                Step::Wheel { .. } | Step::Text { .. } => return Err(ONLY.into()),
            }
        }
        Ok(())
    }

    fn window(&mut self, _: u64, _: WindowDo) -> Done<()> {
        Err(ONLY.into())
    }

    fn open(&mut self, _: &str, _: &[String]) -> Done<()> {
        Err(ONLY.into())
    }

    fn clipboard(&mut self) -> Done<String> {
        Err(ONLY.into())
    }

    fn set_clipboard(&mut self, _: &str) -> Done<()> {
        Err(ONLY.into())
    }

    fn own(&mut self) -> Vec<u32> {
        Vec::new()
    }

    fn closed(&mut self) -> Option<String> {
        dialogs::blocked_by(self.cast.state.upgrade()?.as_ref(), &self.inst)
    }

    fn release(&mut self) {
        for key in self.keys.clone() {
            let _ = self.key(&key, false);
        }
        if let Some(button) = self.button.take() {
            let _ = self.mouse("mouseReleased", Some(button), 1);
        }
    }
}

/// The hands in one tab.
struct Player {
    pid: u32,
    target: String,
    jobs: Arc<Sender<Job>>,
    cast: Arc<Cast>,
}

impl Drop for Player {
    fn drop(&mut self) {
        self.cast.live.change(|n| n.over = true);
        self.cast.off();
        let _ = self.cast.cdp.hand("Target.detachFromTarget", json!({"sessionId": self.cast.session}), None);
    }
}

/// Those of this browser: each agent has one, in the tab of its last order.
#[derive(Default)]
struct Players(Mutex<HashMap<String, Arc<Player>>>);

impl Players {
    fn of(&self, who: &str) -> Option<Arc<Player>> {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).get(who).cloned()
    }
}

/// This agent is done with the browser: its order ends with its player.
pub(crate) async fn forget(state: &DaemonState, who: &str) {
    let gone = state.ext::<Players>().0.lock().unwrap_or_else(|p| p.into_inner()).remove(who);
    if let Some(player) = gone {
        let session = session_of(who);
        // While it still has its session with the page.
        player.does(move |h| h.let_go(&session, "you are done")).await;
    }
}

/// Those of every browser, to be told that a session is over.
static ALL: Mutex<Vec<Weak<Sender<Job>>>> = Mutex::new(Vec::new());

/// The turn of this session was broken off, or it has ended: so has its order.
pub fn let_go(session: &str) {
    ALL.lock().unwrap_or_else(|p| p.into_inner()).retain(|jobs| {
        let session = session.to_string();
        jobs.upgrade().is_some_and(|j| j.send(Box::new(move |h| h.let_go(&session, "the person stopped you"))).is_ok())
    });
    crate::tools::browser::let_go(session);
}

/// How long a picture drawn at this time of the browser's clock was on its way.
/// A browser on another computer may have another clock: then it is how much
/// longer than the quickest one.
fn on_its_way(at: f64, least: &mut f64) -> Option<Duration> {
    let age = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_secs_f64() - at;
    *least = least.min(age);
    let one_clock = (-0.002..0.25).contains(least);
    Some(Duration::from_secs_f64((if one_clock { age } else { age - *least }).clamp(0.0, 1.0)))
}

/// The pictures and the address of the page, as long as it is there.
async fn follow(cdp: CdpClient, own: String, page: String, live: Weak<Live>) {
    let mut events = cdp.subscribe(EventFilter::methods(["Page.screencastFrame", "Page.frameNavigated"]));
    let mut gate = SizeGate::new(None);
    let mut least = f64::MAX;
    while let Some(e) = events.recv().await {
        let Some(live) = live.upgrade() else { return };
        if live.now().over {
            return;
        }
        let from = e.session_id.as_deref().unwrap_or("");
        if e.method == "Page.frameNavigated" {
            if from == page && e.params.pointer("/frame/parentId").is_none() {
                live.change(|n| n.went += 1);
            }
            continue;
        }
        if from != own {
            continue;
        }
        let _ = cdp.hand("Page.screencastFrameAck", json!({"sessionId": e.params["sessionId"]}), Some(&own));
        let size = SizeGate::key(&e.params["metadata"]);
        // A picture of a part, taken meanwhile, shows up here in its size.
        if let (Some(data), Some((w, h)), true) = (e.params["data"].as_str(), size, gate.admit(size, Instant::now())) {
            let drawn = e.params.pointer("/metadata/timestamp").and_then(Value::as_f64).and_then(|at| on_its_way(at, &mut least)).and_then(|age| Instant::now().checked_sub(age));
            live.change(|n| *n = Newest { id: n.id + 1, drawn, data: Arc::new(data.to_string()), size: (w as i32, h as i32), ..n.clone() });
        }
    }
    if let Some(live) = live.upgrade() {
        live.change(|n| n.over = true);
    }
}

/// The hands at their desk: what they are asked, and their order in between.
fn at_work(tab: Tab, cast: Arc<Cast>, jobs: Receiver<Job>) {
    let mut hands = Hands::new(Box::new(tab));
    loop {
        let mut nap = None;
        let job = if hands.playing_on() {
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| hands.tick())) {
                Ok(n) => nap = n,
                Err(_) => hands.drop_all(),
            }
            match jobs.try_recv() {
                Ok(job) => Some(job),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => break,
            }
        } else {
            cast.off();
            match jobs.recv() {
                Ok(job) => Some(job),
                Err(_) => break,
            }
        };
        match job {
            Some(job) => {
                if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job(&mut hands))).is_err() {
                    hands.drop_all();
                }
            }
            None => std::thread::sleep(nap.unwrap_or_default().min(Duration::from_millis(20))),
        }
    }
    hands.drop_all();
    cast.off();
}

/// Nobody waits for the answer any more once this is dropped.
struct Stop(Arc<AtomicBool>);

impl Drop for Stop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// What the page lets Meccha do was settled before the call came here.
struct Settled;

impl Follows for Settled {
    fn may(&mut self, _: &str, _: &Value) -> Done<()> {
        Ok(())
    }

    fn shown(&mut self, _: &Shown) {}
}

impl Player {
    async fn of(state: &Arc<DaemonState>, inst: &Arc<BrowserInstance>, page: &Page, who: &str) -> Result<Arc<Player>, String> {
        let players = state.ext::<Players>();
        let (pid, target) = (inst.pid(), page.target_id().to_string());
        let there = players.of(who).filter(|p| p.pid == pid && p.target == target && !p.cast.live.now().over);
        if let Some(there) = there {
            return Ok(there);
        }
        let session = inst.attach_beside(&target).await.map_err(|e| e.to_string())?;
        let (cdp, live) = (inst.cdp().clone(), Arc::new(Live::default()));
        tokio::spawn(follow(cdp.clone(), session.clone(), page.session_id().to_string(), Arc::downgrade(&live)));
        let cast = Arc::new(Cast { state: Arc::downgrade(state), cdp, session, rt: Handle::current(), live, on: Mutex::default() });
        let tab = Tab { hand: Hand { who: who.to_string(), order: true }, inst: inst.clone(), target: target.clone(), cast: cast.clone(), seen: (0, None), drawn: None, keys: Vec::new(), button: None, at: (0, 0) };
        let (jobs, work) = channel::<Job>();
        let at = cast.clone();
        std::thread::Builder::new().name("play".into()).spawn(move || at_work(tab, at, work)).map_err(|e| e.to_string())?;
        let new = Arc::new(Player { pid, target, jobs: Arc::new(jobs), cast });
        ALL.lock().unwrap_or_else(|p| p.into_inner()).push(Arc::downgrade(&new.jobs));
        let before = players.0.lock().unwrap_or_else(|p| p.into_inner()).insert(who.to_string(), new.clone());
        // One in another tab ends here, and tells so.
        if let Some(before) = before {
            let session = session_of(who);
            before.does(move |h| h.let_go(&session, "you gave an order in another tab")).await;
        }
        Ok(new)
    }

    /// Have the hands do this and wait for what they say.
    async fn does<T: Send + 'static>(&self, f: impl FnOnce(&mut Hands) -> T + Send + 'static) -> Option<T> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.jobs.send(Box::new(move |h| drop(tx.send(f(h))))).ok()?;
        rx.await.ok()
    }
}

fn session_of(who: &str) -> String {
    who.strip_prefix(client_id_for("").as_str()).unwrap_or(who).to_string()
}

/// The agent does something else in the browser: an order of it that runs in
/// the tab in front ends. What only looks lets it go on, and so does a script,
/// which needs neither the keys nor the mouse.
pub(super) async fn other(state: &DaemonState, inst: &Arc<BrowserInstance>, who: &str) {
    let player = state.ext::<Players>().of(who);
    if let Some(p) = player.filter(|p| Some(&p.target) == inst.focused_target().as_ref()) {
        let session = session_of(who);
        p.does(move |h| h.let_go(&session, "you went on to something else")).await;
    }
}

/// That an order of this agent's has ended, told once with whatever comes next.
pub(super) async fn ended(state: &DaemonState, who: &str) -> Option<String> {
    let player = state.ext::<Players>().of(who)?;
    let session = session_of(who);
    let said = player.does(move |h| h.ended(&session)).await.flatten();
    if said.is_some() {
        crate::tools::order_news::was_read(&session_of(who), true, true);
    }
    said
}

/// Give an order, look at the one that runs, change or end it.
pub(super) async fn play(state: &Arc<DaemonState>, inst: &Arc<BrowserInstance>, page: &Page, who: &str, params: &Map<String, Value>) -> Result<Told, String> {
    crate::tools::order_news::follow();
    let player = Player::of(state, inst, page, who).await?;
    let session = session_of(who);
    let mut input = Value::Object(params.clone());
    input["action"] = json!("play");
    let stop = Stop(Arc::new(AtomicBool::new(false)));
    let stopped = stop.0.clone();
    let cast = player.cast.clone();
    let told = player.does(move |hands| {
        let mut small = None;
        let ask = |input: Value| Ask { session: session.clone(), input, sees: true, pointer: false, shared: Shared::Never, stop: stopped.clone(), hold: Arc::default(), more: None };
        if input.get("code").is_some() {
            cast.on()?;
            // Its places are pixels of the page, whichever picture of it the
            // agent has: the one of an order that runs, else how it is now.
            if !hands.playing_on() {
                let first = hands.run(&ask(json!({"action": "screenshot", "window": PAGE})), &mut Settled);
                if first.error {
                    return Err(first.text);
                }
                let (w, h) = cast.live.now().size;
                small = first.shown.picture.map(|p| (p.w as i32, p.h as i32)).filter(|s| *s != (w, h)).map(|s| format!("The page is {w}x{h}; an order's places are pixels of it shown at {}x{}.\n", s.0, s.1));
            }
            if input.get("picture").is_none() {
                input["picture"] = json!(hands.pictures(&session));
            }
        }
        let mut told = hands.run(&ask(input), &mut Settled);
        told.text.push_str(&small.unwrap_or_default());
        Ok(told)
    });
    let told = told.await;
    crate::tools::order_news::was_read(&session_of(who), true, false);
    told.unwrap_or_else(|| Err("something went wrong inside while playing; every key was let go".into()))
}

impl Drive<'_> {
    pub(super) async fn order(&self, call: &Call) -> Reply {
        if let Some(why) = dialogs::blocked_by(self.state, &self.inst) {
            return self.reply(Outcome::failed(why), String::new());
        }
        let page = match self.focused().await {
            Ok(p) => p,
            Err(e) => return self.reply(Outcome::failed(e), String::new()),
        };
        let told = match play(self.state, &self.inst, &page, self.who, &call.params).await {
            Ok(told) => told,
            Err(e) => return self.reply(Outcome::failed(e), String::new()),
        };
        let mut body = Map::new();
        body.insert("ok".into(), json!(!told.error));
        let picture = told.shown.picture.clone();
        let path = tokio::task::spawn_blocking(move || film::stored(&picture?.png().ok()?)).await.ok().flatten();
        if let Some(path) = path {
            body.insert("path".into(), json!(path.display().to_string()));
        }
        self.reply(Outcome { ok: !told.error, status: 200, body }, told.text.trim_end().to_string())
    }
}
