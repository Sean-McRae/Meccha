//! The cursor a person watching the window sees: Meccha's own pointer, a
//! folded dart in its brand colour. It glides to what the agent is about to use,
//! rings on a press, turns amber while it holds something, and shows a key
//! going down beside it for typing and a wheel turning for scrolling.
//!
//! **Several agents** in one browser have a pointer each, of its own colour and
//! in a layer of its own. The overlay writes no text, so who has which colour
//! is said in the answers. What takes the pointer away takes all of them.
//!
//! **Where it is drawn.** By Chrome's inspector overlay (the CDP `Overlay`
//! domain), the layer DevTools highlights elements on. That layer is painted
//! over the page by the browser and is no part of the document: no element,
//! global, style, event, layout or paint entry of the page comes from it, and
//! input passes through it. An element added from an isolated world would be
//! hidden from the page's scripts' variables but not from its DOM.
//!
//! An overlay that is on also makes Chrome hand mouse moves to the page at
//! once instead of with the next frame, which a page can tell and which
//! changes the pace of `mouse_*`. `Overlay.disable` ends that for the whole
//! tab but clears only the drawing of the session that sends it, so the
//! cursor draws in a session of its own and the tab's session sends the
//! `disable` ([`Cursor::set_up`]), again in every new document. One session,
//! one overlay: the pointer is a single shape because two would land in
//! different frames, and every overlay is painted again with each of them.
//!
//! **What it does show up in** is Chrome's own captures of the tab. A person
//! following the live screencast wants that; the agent must not mistake it
//! for the page. So [`Cursor::before`], which [`CdpClient::send_timeout`]
//! calls for every command, takes it away before any `Page.captureScreenshot`,
//! and who reads cast frames for the agent holds a [`Covered`] meanwhile.
//!
//! **What it costs.** [`Cursor::approach`] gives the glide at most
//! [`GLIDE_MAX`] before an action, and nothing while the person is in another
//! program; everything else is drawn beside the input by a task of its own
//! and waited for by nobody. Without a window there is no `Cursor` at all.

use super::actions::common::{element_coordinates, CdpSession};
use super::host::still_cursor;
use super::cdp::{CdpClient, CdpError, EventFilter, EventStream, Sent};
use super::host::called;
use super::input::frames::frame_box;
use super::session::{BrowserEvent, TargetRegistry};
use super::traits::ActionCtx;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, Notify};

/// When to draw the cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Show {
    Off,
    /// In a visible window; nothing at all when headless.
    #[default]
    Visible,
    /// Headless too: how the tests look at it.
    Always,
}

/// The longest an action waits for the cursor to arrive: long enough to be
/// followed by eye across a wide page.
pub const GLIDE_MAX: Duration = Duration::from_millis(220);
const GLIDE_MIN: Duration = Duration::from_millis(120);
/// The same for the steps of one call, which nobody follows one by one.
const GLIDE_BRISK: Duration = Duration::from_millis(80);
/// Input that jumps is drawn as a short glide nobody waits for.
const CATCH_UP: Duration = Duration::from_millis(90);
const FRAME: Duration = Duration::from_millis(16);
/// Input on its way goes before pictures, unless it stays away this long.
const GIVE_WAY: Duration = Duration::from_millis(60);
const PULSE: Duration = Duration::from_millis(280);
const CUE: Duration = Duration::from_millis(420);
/// How long after a picture the cursor comes back: one that is taken over and
/// over does not make it flicker.
const BACK_AFTER: Duration = Duration::from_millis(150);
/// The longest a command to the overlay is waited for (a dialog or a busy
/// script holds the page's thread).
const PATIENCE: Duration = Duration::from_secs(1);

/// The pointer, tip first.
const DART: [Point; 4] = [(0.0, 0.0), (8.0, 29.0), (14.0, 14.0), (29.0, 8.0)];
// The terminal theme's bright brand and amber, on the fox's night blue.
const LIGHT: Rgb = (0x5e, 0xea, 0xd4);
const AMBER: Rgb = (0xfb, 0xbf, 0x24);
const NIGHT: Rgb = (0x0b, 0x13, 0x2b);

/// One for each agent, in the order they come.
const COLOURS: [(&str, Rgb); 5] =
    [("teal", LIGHT), ("violet", (0xa7, 0x8b, 0xfa)), ("pink", (0xf4, 0x72, 0xb6)), ("blue", (0x3b, 0x82, 0xf6)), ("green", (0x84, 0xcc, 0x16))];

type Point = (f64, f64);
type Rgb = (u8, u8, u8);

#[derive(Debug, Clone, Copy, PartialEq)]
enum Cue {
    Typing,
    /// Down is positive.
    Scroll(f64),
}

/// A rectangle beside the pointer or round its tip.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Mark {
    /// `x, y, w, h`.
    at: [i64; 4],
    /// Each with its opacity in percent.
    fill: (Rgb, i64),
    line: (Rgb, i64),
}

/// One picture of the cursor, in steps too small to see. An overlay draws
/// one quad and one rectangle for a session: there is no more to it.
#[derive(Debug, Clone, Default, PartialEq)]
struct Look {
    /// Half pixels.
    dart: [i64; 8],
    fill: Rgb,
    mark: Option<Mark>,
}

#[derive(Default)]
struct State {
    colour: Rgb,
    /// Its agent has left.
    over: bool,
    /// The page session it belongs in.
    session: Option<String>,
    from: Point,
    to: Point,
    /// When the glide to `to` began and how long it takes.
    glide: Option<(Instant, Duration)>,
    placed: bool,
    press: Option<Instant>,
    /// A button or a finger is down.
    held: bool,
    cue: Option<(Cue, Instant)>,
    /// What is on screen, and in which page session.
    drawn: Option<(String, Look)>,
    /// The layer last asked to take the cursor away, until it is known to
    /// have done so.
    leaving: Option<String>,
    /// Page session to the cursor's own session of that tab.
    layers: HashMap<String, String>,
    /// Page sessions with a new document.
    fresh: HashSet<String>,
    /// Pictures being taken or watched by an agent, whichever it is.
    covered: Arc<AtomicUsize>,
    /// Fast batches running.
    quiet: usize,
    /// Calls of several steps running.
    brisk: usize,
    /// Input commands not yet answered, and since when there are any.
    busy: usize,
    busy_since: Option<Instant>,
    back_at: Option<Instant>,
}

impl State {
    fn at(&self, now: Instant) -> Point {
        let Some((start, len)) = self.glide else { return self.to };
        let t = (now.saturating_duration_since(start).as_secs_f64() / len.as_secs_f64()).min(1.0);
        // Quick away, slow to arrive.
        let k = 1.0 - (1.0 - t).powi(3);
        (self.from.0 + (self.to.0 - self.from.0) * k, self.from.1 + (self.to.1 - self.from.1) * k)
    }

    fn head_for(&mut self, to: Point, len: Duration, now: Instant) {
        self.from = self.at(now);
        self.to = to;
        self.glide = (len > Duration::ZERO).then_some((now, len));
    }

    /// Whether anything may be on screen now.
    fn hidden(&self) -> bool {
        self.over || self.quiet > 0 || self.covered.load(Ordering::SeqCst) > 0
    }

    /// Drop what is over; whether something still moves.
    fn moving(&mut self, now: Instant) -> bool {
        self.glide = self.glide.filter(|(s, len)| now.saturating_duration_since(*s) < *len);
        self.press = self.press.filter(|s| now.saturating_duration_since(*s) < PULSE);
        self.cue = self.cue.filter(|(_, s)| now.saturating_duration_since(*s) < CUE);
        self.glide.is_some() || self.press.is_some() || self.cue.is_some()
    }

    fn look(&self, now: Instant) -> Look {
        let (x, y) = self.at(now);
        let part = |start: Instant, len: Duration| (now.saturating_duration_since(start).as_secs_f64() / len.as_secs_f64()).min(1.0);
        let mark = |x: f64, y: f64, w: f64, h: f64, fill, line| {
            Some(Mark { at: [x.max(0.0), y.max(0.0), w, h].map(|v| v.round() as i64), fill, line })
        };
        let mut size = if self.held { 0.86 } else { 1.0 };
        let mut beside = None;
        if let Some((cue, start)) = self.cue {
            let t = part(start, CUE);
            // There, then gone in a few steps.
            let seen = (((1.0 - t) * 2.5).min(1.0) * 4.0).ceil() as i64 * 25;
            let (kx, ky) = (x + 29.0, y + 24.0);
            beside = match cue {
                // A key that goes down and comes up. Still while keys come
                // fast, so that typing does not wait for pictures.
                Cue::Typing => {
                    let down = if t < 0.3 { 3.0 } else { 0.0 };
                    mark(kx, ky + down, 22.0, 20.0 - down, (self.colour, seen), (NIGHT, seen))
                }
                // A bar that runs the way the page does.
                Cue::Scroll(dir) => {
                    mark(kx + 4.0, ky + dir.signum() * 16.0 * (1.0 - (1.0 - t).powi(3)), 6.0, 16.0, (AMBER, seen), (NIGHT, seen))
                }
            };
        }
        if let Some(start) = self.press {
            let t = part(start, PULSE);
            size -= 0.2 * (std::f64::consts::PI * t).sin();
            let r = 4.0 + 18.0 * (1.0 - (1.0 - t).powi(2));
            let seen = ((1.0 - t) * 100.0) as i64;
            beside = mark(x - r, y - r, 2.0 * r, 2.0 * r, (AMBER, seen / 4), (AMBER, seen));
        }
        let mut dart = [0; 8];
        for (i, (dx, dy)) in DART.iter().enumerate() {
            dart[2 * i] = ((x + dx * size) * 2.0).round() as i64;
            dart[2 * i + 1] = ((y + dy * size) * 2.0).round() as i64;
        }
        Look { dart, fill: if self.held { AMBER } else { self.colour }, mark: beside }
    }
}

fn rgba((r, g, b): Rgb, percent: i64) -> Value {
    json!({"r": r, "g": g, "b": b, "a": percent as f64 / 100.0})
}

/// The cursor of one agent in a browser.
pub struct Cursor {
    cdp: CdpClient,
    registry: Arc<TargetRegistry>,
    state: Mutex<State>,
    wake: Notify,
    /// Whose it is. The first one waits for its agent.
    who: OnceLock<String>,
    /// Its place in [`COLOURS`].
    colour: usize,
    all: Arc<All>,
}

/// What the cursors of a browser have in common.
struct All {
    /// Each lives as long as the task that draws it.
    cursors: Mutex<Vec<Weak<Cursor>>>,
    covered: Arc<AtomicUsize>,
    focus: broadcast::Receiver<BrowserEvent>,
    #[allow(clippy::type_complexity)]
    watched: OnceLock<Box<dyn Fn() -> bool + Send + Sync>>,
}

/// Why the cursor is not drawn just now.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Why {
    /// The agent looks at the tab.
    Covered,
    /// A fast batch runs.
    Quiet,
    /// Input is on its way.
    Busy,
}

/// Keeps cursors from being drawn until dropped.
pub struct Covered {
    cursors: Vec<Arc<Cursor>>,
    why: Why,
}

impl Drop for Covered {
    fn drop(&mut self) {
        // Those that came meanwhile are covered too.
        if let (Why::Covered, Some(c)) = (self.why, self.cursors.first()) {
            c.all.covered.fetch_sub(1, Ordering::SeqCst);
            self.cursors = c.all.there();
        }
        for cursor in &self.cursors {
            let mut st = cursor.state.lock().unwrap();
            match self.why {
                Why::Quiet => st.quiet -= 1,
                Why::Busy => st.busy -= 1,
                Why::Covered => st.back_at = Some(Instant::now() + BACK_AFTER),
            }
            if self.why == Why::Busy && (st.busy > 0 || st.hidden() || !st.placed) {
                continue;
            }
            drop(st);
            cursor.wake.notify_one();
        }
    }
}

impl All {
    fn there(&self) -> Vec<Arc<Cursor>> {
        self.cursors.lock().unwrap().iter().filter_map(Weak::upgrade).collect()
    }
}

/// Keeps the glides short until dropped.
pub struct Brisk(Arc<Cursor>);

impl Drop for Brisk {
    fn drop(&mut self) {
        self.0.state.lock().unwrap().brisk -= 1;
    }
}

impl Cursor {
    /// Several steps come in one call: do not linger over each.
    pub fn brisk(self: &Arc<Self>) -> Brisk {
        self.state.lock().unwrap().brisk += 1;
        Brisk(self.clone())
    }

    /// The cursor for a browser that has just started, and the task that
    /// draws it; `None` when there is nobody to see it.
    pub(crate) fn start(
        show: Show,
        headless: bool,
        cdp: &CdpClient,
        registry: &Arc<TargetRegistry>,
        focus: broadcast::Receiver<BrowserEvent>,
    ) -> Option<Arc<Cursor>> {
        if show == Show::Off || (headless && show != Show::Always) {
            return None;
        }
        let all = All { cursors: Mutex::default(), covered: Arc::default(), focus, watched: OnceLock::new() };
        let cursor = Self::draws(cdp, registry, Arc::new(all), OnceLock::new(), 0);
        cdp.set_cursor(&cursor);
        Some(cursor)
    }

    fn draws(cdp: &CdpClient, registry: &Arc<TargetRegistry>, all: Arc<All>, who: OnceLock<String>, colour: usize) -> Arc<Cursor> {
        let state = State { colour: COLOURS[colour].1, covered: all.covered.clone(), ..State::default() };
        let cursor = Arc::new(Cursor {
            cdp: cdp.clone(),
            registry: registry.clone(),
            state: Mutex::new(state),
            wake: Notify::new(),
            who,
            colour,
            all,
        });
        cursor.all.cursors.lock().unwrap().push(Arc::downgrade(&cursor));
        let pages = cdp.subscribe(EventFilter::methods(["Page.frameNavigated", "Page.domContentEventFired", "Page.loadEventFired"]));
        tokio::spawn(cursor.clone().draw(pages, cursor.all.focus.resubscribe()));
        cursor
    }

    /// The one of the agent whose turn it is.
    pub(crate) fn mine(self: &Arc<Self>) -> Arc<Cursor> {
        let who = self.cdp.together().whose_turn();
        if who.is_empty() || self.who.get() == Some(&who) {
            return self.clone();
        }
        let there: Vec<Arc<Cursor>> = self.all.there().into_iter().filter(|c| !c.state.lock().unwrap().over).collect();
        // Its own, or the first one if that is nobody's yet.
        if let Some(c) = there.iter().find(|c| c.who.get() == Some(&who)).or_else(|| there.iter().find(|c| c.who.set(who.clone()).is_ok())) {
            return c.clone();
        }
        let used = |i: &usize| there.iter().filter(|c| c.colour == *i).count();
        let colour = (0..COLOURS.len()).min_by_key(used).unwrap_or(0);
        for c in &there {
            let other = c.who.get().map_or("", String::as_str);
            let (its, new) = (COLOURS[c.colour].0, COLOURS[colour].0);
            self.cdp.together().say(other, format!("({} works in this browser too. In the window its pointer is {new}, yours is {its}.)", called(&who)));
            self.cdp.together().say(&who, format!("(In the window your pointer is {new}, and the one of {} is {its}.)", called(other)));
        }
        Self::draws(&self.cdp, &self.registry, self.all.clone(), OnceLock::from(who), colour)
    }

    /// The agent `who` has left, and its pointer with it.
    pub(crate) fn leaves(&self, who: &str) {
        for c in self.all.there().iter().filter(|c| c.who.get().is_some_and(|w| w == who)) {
            let mut st = c.state.lock().unwrap();
            c.erase(&mut st);
            st.over = true;
            drop(st);
            c.wake.notify_one();
        }
    }

    /// Start towards a point of the page `sid`. How long to wait until the
    /// cursor is there, when the action itself leaves `lead` before it
    /// presses.
    fn head_for(&self, sid: &str, to: Point, lead: Duration) -> Duration {
        let now = Instant::now();
        let mut st = self.state.lock().unwrap();
        st.session = Some(sid.to_string());
        if !st.placed {
            // From nowhere: in from the side.
            st.placed = true;
            st.to = (to.0 + 120.0, to.1 + 90.0);
        }
        let from = st.at(now);
        let far = (to.0 - from.0).hypot(to.1 - from.1);
        if st.hidden() || far < 1.0 || still_cursor() {
            st.head_for(to, Duration::ZERO, now);
            drop(st);
            self.wake.notify_one();
            return Duration::ZERO;
        }
        let wait = (GLIDE_MIN + Duration::from_secs_f64(far / 10_000.0)).min(if st.brisk > 0 { GLIDE_BRISK } else { GLIDE_MAX });
        st.head_for(to, wait + lead, now);
        drop(st);
        self.wake.notify_one();
        if self.all.watched.get().is_some_and(|before_them| !before_them()) { Duration::ZERO } else { wait }
    }

    /// How to find out whether the person has the window before them.
    pub(crate) fn watched_by(&self, before_them: impl Fn() -> bool + Send + Sync + 'static) {
        let _ = self.all.watched.set(Box::new(before_them));
    }

    /// What a command about to be sent means for the cursor: input is
    /// followed, and a picture of the page is taken without it.
    pub(crate) async fn before(self: &Arc<Self>, method: &str, params: &Value, sid: Option<&str>) -> Option<Covered> {
        let num = |k: &str| params.get(k).and_then(Value::as_f64);
        let kind = params.get("type").and_then(Value::as_str).unwrap_or("");
        let point = |v: &Value| Some((v.get("x")?.as_f64()?, v.get("y")?.as_f64()?));
        match method {
            "Input.dispatchMouseEvent" | "Input.dispatchDragEvent" => {
                let cue = (kind == "mouseWheel").then(|| Cue::Scroll(num("deltaY").unwrap_or(0.0)));
                let held = match kind {
                    "mousePressed" => Some(true),
                    "mouseReleased" => Some(false),
                    _ => None,
                };
                Some(self.input(sid, point(params), held, cue))
            }
            "Input.dispatchTouchEvent" => {
                let touch = params.pointer("/touchPoints/0").and_then(point);
                let held = match kind {
                    "touchStart" => Some(true),
                    "touchMove" => None,
                    _ => Some(false),
                };
                Some(self.input(sid, touch, held, None))
            }
            "Input.synthesizeScrollGesture" => {
                Some(self.input(sid, None, None, Some(Cue::Scroll(-num("yDistance").unwrap_or(0.0)))))
            }
            "Input.dispatchKeyEvent" | "Input.insertText" if kind != "keyUp" => {
                Some(self.input(sid, None, None, Some(Cue::Typing)))
            }
            "Page.captureScreenshot" => Some(self.cover().await.0),
            _ => None,
        }
    }

    /// Input on its way to the page. Nothing waits for this.
    fn input(self: &Arc<Self>, sid: Option<&str>, to: Option<Point>, held: Option<bool>, cue: Option<Cue>) -> Covered {
        let now = Instant::now();
        let still = still_cursor();
        let cue = cue.filter(|_| !still);
        // A frame of another process has coordinates of its own; the action
        // has said where on the page it is.
        let page = to.and(sid).filter(|s| self.registry.by_session(s).is_some_and(|t| t.is_page()));
        let mut st = self.state.lock().unwrap();
        if let (Some(to), Some(sid)) = (to, page) {
            st.session = Some(sid.to_string());
            if !st.placed {
                (st.placed, st.to) = (true, to);
            }
            // Already on its way there, or there.
            if (st.to.0 - to.0).hypot(st.to.1 - to.1) >= 1.0 {
                let at = st.at(now);
                let jump = (at.0 - to.0).hypot(at.1 - to.1) > 40.0 && !st.hidden() && !still;
                st.head_for(to, if jump { CATCH_UP } else { Duration::ZERO }, now);
            }
        }
        if let Some(down) = held {
            st.held = down;
            st.press = if down && !still { Some(now) } else { st.press };
        }
        if let Some(c) = cue {
            st.cue = Some((c, now));
        }
        if st.busy == 0 {
            st.busy_since = Some(now);
        }
        st.busy += 1;
        // Drawn when this has been answered.
        Covered { cursors: vec![self.clone()], why: Why::Busy }
    }

    /// Off the screen while a batch runs as fast as it can; the cursor is
    /// then where the batch left it.
    pub(crate) fn quiet(self: &Arc<Self>) -> Covered {
        let cursors = self.all.there();
        for c in &cursors {
            let mut st = c.state.lock().unwrap();
            st.quiet += 1;
            // Nothing to paint again with every frame of the batch either.
            c.erase(&mut st);
        }
        Covered { cursors, why: Why::Quiet }
    }

    /// Off the screen while the agent looks at the tab, and whether it was
    /// on it, or may still be: behind a dialog nothing is taken away until
    /// the dialog is gone.
    pub(crate) async fn cover(self: &Arc<Self>) -> (Covered, bool) {
        self.all.covered.fetch_add(1, Ordering::SeqCst);
        // One that has left may still be on its way off the screen.
        let cursors = self.all.there();
        let gone: Vec<(Arc<Cursor>, Sent)> = cursors.iter().filter_map(|c| Some((c.clone(), c.leave()?))).collect();
        let covered = Covered { cursors: vec![self.clone()], why: Why::Covered };
        let drawn = !gone.is_empty();
        for (c, gone) in gone {
            // An error is an answer too: the session is gone, or its overlay.
            if !matches!(gone.answer("Overlay.hideHighlight", PATIENCE).await, Err(CdpError::Timeout { .. })) {
                c.state.lock().unwrap().leaving = None;
            }
        }
        (covered, drawn)
    }

    fn leave(&self) -> Option<Sent> {
        let mut st = self.state.lock().unwrap();
        self.erase(&mut st).or_else(|| self.cdp.begin("Overlay.hideHighlight", Value::Null, Some(st.leaving.as_ref()?)).ok())
    }

    /// Take away what is drawn. Under the lock, so that no picture of the
    /// cursor is sent after it. The mark goes first: with one there,
    /// `hideHighlight` alone does not repaint.
    fn erase(&self, st: &mut State) -> Option<Sent> {
        let (sid, _) = st.drawn.take()?;
        let layer = st.layers.get(&sid)?;
        st.leaving = Some(layer.clone());
        let _ = self.cdp.begin("Overlay.setShowHinge", Value::Null, Some(layer));
        self.cdp.begin("Overlay.hideHighlight", Value::Null, Some(layer)).ok()
    }

    /// The page session whose layer has to be set up: one with a new
    /// document, or the one to draw in next.
    fn missing(&self) -> Option<String> {
        let mut st = self.state.lock().unwrap();
        if let Some(sid) = st.fresh.iter().next().cloned() {
            st.fresh.remove(&sid);
            return Some(sid);
        }
        let sid = st.session.clone().filter(|_| st.placed && !st.hidden())?;
        (!st.layers.contains_key(&sid)).then_some(sid)
    }

    /// Turn on the overlay in a session of the cursor's own, and see that
    /// mouse moves still reach the page with its frames.
    async fn set_up(&self, sid: &str) -> Option<()> {
        let ask = |method: &'static str, params: Value, to: Option<String>| async move {
            self.cdp.begin(method, params, to.as_deref()).ok()?.answer(method, PATIENCE).await.ok()
        };
        // Back once it works; a session that is gone is not asked again.
        let known = self.state.lock().unwrap().layers.remove(sid);
        let layer = match known {
            Some(l) => l,
            None => {
                let target = self.registry.by_session(sid)?.target_id;
                self.registry.expect_guest(&target);
                let r = ask("Target.attachToTarget", json!({"targetId": target, "flatten": true}), None).await?;
                r.get("sessionId")?.as_str()?.to_string()
            }
        };
        // Answered, the overlay is on: the `disable` comes after it.
        ask("DOM.enable", Value::Null, Some(layer.clone())).await?;
        ask("Overlay.enable", Value::Null, Some(layer.clone())).await?;
        ask("Overlay.disable", Value::Null, Some(sid.to_string())).await?;
        self.state.lock().unwrap().layers.insert(sid.to_string(), layer);
        Some(())
    }

    /// Send what is new in the picture for now. The answers to wait for, and
    /// when to look again (`None`: when something happens).
    fn frame(&self) -> (Vec<Sent>, Option<Duration>) {
        let now = Instant::now();
        let mut st = self.state.lock().unwrap();
        if st.hidden() || !st.placed {
            return (Vec::new(), None);
        }
        if let Some(wait) = st.back_at.map(|t| t.saturating_duration_since(now)).filter(|d| !d.is_zero()) {
            return (Vec::new(), Some(wait));
        }
        let waited = st.busy_since.map_or(GIVE_WAY, |t| now.saturating_duration_since(t));
        if st.busy > 0 && waited < GIVE_WAY {
            return (Vec::new(), Some(GIVE_WAY - waited));
        }
        let Some(sid) = st.session.clone() else { return (Vec::new(), None) };
        let Some(layer) = st.layers.get(&sid).cloned() else { return (Vec::new(), None) };
        let next = st.moving(now).then_some(FRAME);
        let look = st.look(now);
        if st.drawn.as_ref().is_some_and(|(s, _)| *s != sid) {
            self.erase(&mut st);
        }
        let had = st.drawn.take().map(|(_, l)| l).unwrap_or_default();
        let mut sent = Vec::new();
        let mut send = |method: &str, params: Value| sent.extend(self.cdp.begin(method, params, Some(&layer)));
        if look.mark != had.mark {
            let mark = look.mark.map(|m| {
                let [x, y, w, h] = m.at;
                json!({"hingeConfig": {
                    "rect": {"x": x, "y": y, "width": w, "height": h},
                    "contentColor": rgba(m.fill.0, m.fill.1),
                    "outlineColor": rgba(m.line.0, m.line.1),
                }})
            });
            send("Overlay.setShowHinge", mark.unwrap_or(Value::Null));
        }
        if (look.dart, look.fill) != (had.dart, had.fill) {
            let quad = look.dart.map(|v| v as f64 / 2.0);
            send("Overlay.highlightQuad", json!({"quad": quad, "color": rgba(look.fill, 100), "outlineColor": rgba(NIGHT, 100)}));
        }
        st.drawn = Some((sid, look));
        (sent, next)
    }

    /// A new document has an empty overlay.
    fn redraw(&self, sid: Option<&str>) {
        let mut st = self.state.lock().unwrap();
        let Some(sid) = sid.filter(|s| st.layers.contains_key(*s)) else { return };
        st.fresh.insert(sid.to_string());
        if let Some((_, look)) = st.drawn.as_mut().filter(|(s, _)| s == sid) {
            *look = Look::default();
        }
    }

    /// Its layers go with it.
    async fn end(&self) {
        let layers: Vec<String> = self.state.lock().unwrap().layers.drain().map(|(_, layer)| layer).collect();
        for layer in layers {
            if let Ok(sent) = self.cdp.begin("Target.detachFromTarget", json!({"sessionId": layer}), None) {
                let _ = sent.answer("Target.detachFromTarget", PATIENCE).await;
            }
        }
    }

    /// The task that draws: at most one picture on its way at a time, so a
    /// busy page gets fewer of them and never a queue.
    async fn draw(self: Arc<Self>, mut pages: EventStream, mut focus: broadcast::Receiver<BrowserEvent>) {
        let mut focus_open = true;
        loop {
            let t0 = Instant::now();
            if self.state.lock().unwrap().over {
                return self.end().await;
            }
            while let Some(sid) = self.missing() {
                if self.set_up(&sid).await.is_none() {
                    break;
                }
            }
            let (sent, next) = self.frame();
            for sent in sent {
                if let Err(CdpError::Protocol { .. }) = sent.answer("Overlay.highlightQuad", PATIENCE).await {
                    let sid = self.state.lock().unwrap().drawn.take().map(|(s, _)| s);
                    self.redraw(sid.as_deref());
                }
            }
            let pause = async {
                match next {
                    Some(d) => tokio::time::sleep(d.saturating_sub(t0.elapsed())).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                _ = pause => {}
                _ = self.wake.notified() => {
                    // Input can come faster than frames.
                    tokio::time::sleep(FRAME.saturating_sub(t0.elapsed())).await;
                }
                ev = pages.recv() => match ev {
                    Some(ev) if ev.params.pointer("/frame/parentId").is_none() => self.redraw(ev.session_id.as_deref()),
                    Some(_) => {}
                    None => return,
                },
                ev = focus.recv(), if focus_open => match ev {
                    // The tab another agent goes to is not its own.
                    Ok(BrowserEvent::FocusChanged { target_id }) if self.who.get().is_none_or(|w| *w == self.cdp.together().whose_turn()) => {
                        if let Some(sid) = self.registry.get(&target_id).and_then(|t| t.session_id) {
                            self.state.lock().unwrap().session = Some(sid);
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => focus_open = false,
                    _ => {}
                },
            }
        }
    }
}

/// Let a watching person see the cursor go to `(x, y)`, a point in the
/// coordinates of `s`, before the action there. `lead`: how long the action
/// itself waits before it presses.
pub(crate) async fn approach(ctx: &ActionCtx, s: &CdpSession, x: f64, y: f64, lead: Duration) {
    let wait = set_off(ctx, s, x, y, lead).await;
    if !wait.is_zero() {
        tokio::time::sleep(wait).await;
    }
}

/// The first half of [`approach`]: the cursor is on its way, and there after
/// the time returned. For an action with something to do meanwhile.
pub(crate) async fn set_off(ctx: &ActionCtx, s: &CdpSession, x: f64, y: f64, lead: Duration) -> Duration {
    let Some(cursor) = ctx.instance.cursor() else { return Duration::ZERO };
    let main = ctx.page.session_id();
    let mut to = (x, y);
    if s.session_id != main {
        match frame_box(&s.cdp, main, &s.target_id).await {
            Some(b) => to = (x + b.x.f(), y + b.y.f()),
            None => return Duration::ZERO,
        }
    }
    cursor.head_for(main, to, lead)
}

/// [`approach`] the middle of an element, for actions that need no point.
pub(crate) async fn approach_node(ctx: &ActionCtx, s: &CdpSession, backend_node_id: i64) {
    if ctx.instance.cursor().is_none() {
        return;
    }
    if let Some(r) = element_coordinates(s, backend_node_id).await {
        approach(ctx, s, r.x + r.width / 2.0, r.y + r.height / 2.0, Duration::ZERO).await;
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::control::testkit::{act, chrome, config, daemon, get, post};
    use crate::control::{stop, Daemon, ProfileNaming};
    use crate::launch::LaunchConfig;
    use crate::session::Page;
    use base64::Engine as _;

    /// Writes down everything a page can observe of itself.
    const PAGE: &str = r#"<!doctype html><title>t</title>
<body style="margin:0;background:#fff;height:3000px">
<button id=far style="position:absolute;left:700px;top:500px;width:120px;height:40px">Far</button>
<button id=near style="position:absolute;left:20px;top:20px;width:120px;height:40px">Near</button>
<input id=text aria-label="Text" style="position:absolute;left:300px;top:300px;width:200px">
<script>
window.seen = [];
const say = (...a) => seen.push(a.join(' '));
for (const t of ['mousemove','mouseover','mouseout','mousedown','mouseup','click','pointermove','pointerdown','keydown',
  'input','focus','blur','resize','visibilitychange','wheel','touchstart','dragstart','animationstart','error'])
  addEventListener(t, (e) => say(t, e.target && e.target.id || '', e.clientX, e.clientY, e.isTrusted), true);
new MutationObserver((l) => l.forEach((m) => say('mutation', m.type, m.target.nodeName, m.addedNodes.length, m.removedNodes.length)))
  .observe(document, {subtree: true, childList: true, attributes: true, characterData: true});
new ResizeObserver(() => say('size')).observe(document.documentElement);
new PerformanceObserver((l) => l.getEntries().forEach((e) => say('entry', e.entryType, e.name)))
  .observe({entryTypes: ['layout-shift', 'resource', 'mark', 'measure']});
window.report = () => JSON.stringify({seen,
  globals: Object.getOwnPropertyNames(window).length, nodes: document.querySelectorAll('*').length,
  sheets: document.styleSheets.length + document.adoptedStyleSheets.length, animations: document.getAnimations().length,
  hit: [[705, 505], [760, 520], [400, 310]].map(([x, y]) => document.elementFromPoint(x, y).id),
  size: [innerWidth, innerHeight, document.documentElement.scrollHeight], active: document.activeElement.id});
</script>"#;

    fn html(body: &str) -> String {
        format!("data:text/html;base64,{}", base64::engine::general_purpose::STANDARD.encode(body))
    }

    async fn open(cfg: LaunchConfig, show: Show) -> (Daemon, Page) {
        let d = daemon(LaunchConfig { cursor: show, ..cfg }, ProfileNaming::Process);
        let (st, r) = post(&d, "/start", None, json!({})).await;
        assert_eq!(st, 200, "{r}");
        go(&d, PAGE).await;
        let page = d.state.instance().unwrap().focused_page().await.unwrap();
        (d, page)
    }

    async fn go(d: &Daemon, body: &str) {
        let (st, r) = act(d, None, "navigate", json!({"url": html(body)})).await;
        assert_eq!(st, 200, "{r}");
    }

    async fn index_of(d: &Daemon, id: &str) -> i64 {
        let (_, s) = get(d, "/state", None, &[]).await;
        let dom = s["dom"].as_str().unwrap();
        let line = dom.lines().find(|l| l.contains(&format!("id={id}"))).unwrap_or_else(|| panic!("{id} in {dom}"));
        line.split_once('[').unwrap().1.split(']').next().unwrap().parse().unwrap()
    }

    async fn click(d: &Daemon, id: &str) -> Duration {
        let i = index_of(d, id).await;
        let t0 = Instant::now();
        let (st, r) = act(d, None, "click", json!({"index": i})).await;
        assert!(st == 200 && r["error"].is_null(), "{r}");
        t0.elapsed()
    }

    /// Pixels of the pointer's own colour, as a JPEG keeps it too.
    fn teal(data: &str) -> usize {
        of_colour(data, LIGHT)
    }

    fn of_colour(data: &str, c: Rgb) -> usize {
        let bytes = base64::engine::general_purpose::STANDARD.decode(data).unwrap();
        let near = |a: u8, b: u8| a.abs_diff(b) < 40;
        let img = image::load_from_memory(&bytes).unwrap().to_rgb8();
        img.pixels().filter(|p| near(p[0], c.0) && near(p[1], c.1) && near(p[2], c.2)).count()
    }

    /// The page filmed as a person sees it: a word for each frame that shows
    /// the cursor.
    async fn live_view(d: &Daemon) -> tokio::sync::mpsc::UnboundedReceiver<()> {
        let film = crate::stream::stream_state(&d.state);
        film.cast.add_client(film.cast.new_token());
        let (seen, shows) = tokio::sync::mpsc::unbounded_channel();
        crate::stream::screencast_acquire_watched(&d.state).await.unwrap();
        tokio::spawn(async move {
            let mut last = 0;
            while !seen.is_closed() {
                if !film.frames.wait_frame_after(last, Duration::from_millis(500)).await {
                    continue;
                }
                let frame = film.frames.frame().unwrap();
                last = frame.id;
                if teal(&frame.data) > 30 && seen.send(()).is_err() {
                    return;
                }
            }
        });
        shows
    }

    /// The tab as the person sees it: a capture the cursor is not told of.
    async fn window(page: &Page) -> usize {
        let sent = page.cdp().begin("Page.captureScreenshot", json!({"format": "png"}), Some(page.session_id())).unwrap();
        let r = sent.answer("Page.captureScreenshot", Duration::from_secs(20)).await.unwrap();
        teal(r["data"].as_str().unwrap())
    }

    async fn appears(page: &Page) -> bool {
        let end = Instant::now() + Duration::from_secs(20);
        while Instant::now() < end {
            if window(page).await > 50 {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        false
    }

    async fn picture(page: &Page) -> usize {
        let r = page.send("Page.captureScreenshot", json!({"format": "png"})).await.unwrap();
        teal(r["data"].as_str().unwrap())
    }

    /// What `/shot` shows of it.
    async fn shot(d: &Daemon) -> usize {
        let (st, r) = tokio::time::timeout(Duration::from_secs(20), get(d, "/shot", None, &[])).await.expect("an answer");
        assert_eq!(st, 200, "{r}");
        teal(&base64::engine::general_purpose::STANDARD.encode(std::fs::read(r["path"].as_str().unwrap()).unwrap()))
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_page_and_the_agent_see_the_same_with_and_without_it() {
        let Some(chrome) = chrome() else { return };
        let mut told = Vec::new();
        // Chrome numbers the nodes anew each time.
        let number = regex::Regex::new(r"\[\d+\]").unwrap();
        for show in [Show::Off, Show::Always] {
            let data = tempfile::tempdir().unwrap();
            let (d, page) = open(config(&chrome, data.path()), show).await;
            click(&d, "far").await;
            click(&d, "near").await;
            let text = index_of(&d, "text").await;
            act(&d, None, "input", json!({"index": text, "text": "hello"})).await;
            assert!(show == Show::Off || appears(&page).await, "drawn");
            // Over the button, where the cursor now is.
            act(&d, None, "mouse_click", json!({"x": 705, "y": 505, "straight": true})).await;
            // The marker drawn into the page without a cursor is gone.
            let gone = "new Promise((done) => { const f = () => document.querySelector('[data-browser-use-interaction-highlight]') ? setTimeout(f, 50) : done(1); f(); })";
            page.evaluate_with(gone, crate::EvalOptions { await_promise: true, ..Default::default() }).await.unwrap();
            let (_, state) = get(&d, "/state", None, &[]).await;
            let report: Value = serde_json::from_str(page.evaluate("report()").await.unwrap().as_str().unwrap()).unwrap();
            assert_eq!(report["hit"], json!(["far", "far", "text"]));
            let dom = number.replace_all(state["dom"].as_str().unwrap(), "[]").into_owned();
            told.push((report, dom, picture(&page).await));
            stop::kill_session_bounded(&d.state, 10.0).await;
        }
        let (without, with) = (&told[0], &told[1]);
        let sorted = |r: &Value| {
            let seen = r["seen"].as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string());
            let mut v: Vec<String> = seen.filter(|x| !x.starts_with("mutation")).collect();
            v.sort();
            v
        };
        assert_eq!(sorted(&without.0), sorted(&with.0));
        assert!(!with.0["seen"].to_string().contains("mutation"), "{}", with.0["seen"]);
        for k in ["globals", "nodes", "sheets", "animations", "size", "active"] {
            assert_eq!(without.0[k], with.0[k], "{k}");
        }
        assert_eq!(without.1, with.1, "the state an agent reads");
        assert_eq!((without.2, with.2), (0, 0), "a screenshot");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn no_capture_shows_it_and_it_comes_back() {
        let Some(chrome) = chrome() else { return };
        let data = tempfile::tempdir().unwrap();
        let (d, page) = open(config(&chrome, data.path()), Show::Always).await;
        for i in 0..12 {
            // In the middle of a glide, a pulse and a cue.
            let (x, y) = (100 + 90 * (i % 8), 150 + 40 * i);
            act(&d, None, "mouse_click", json!({"x": x, "y": y, "straight": true})).await;
            tokio::time::sleep(Duration::from_millis(20 * (i % 5))).await;
            assert_eq!(picture(&page).await, 0, "capture {i}");
        }
        assert!(appears(&page).await);

        // A person's live view shows it; the agent's shot does not.
        let mut shows = live_view(&d).await;
        for i in 0..6 {
            while shows.try_recv().is_ok() {}
            act(&d, None, "mouse_click", json!({"x": 100 + 90 * i, "y": 400})).await;
            let shown = tokio::time::timeout(Duration::from_secs(20), shows.recv()).await;
            assert_eq!(shown, Ok(Some(())), "the live view");
            assert_eq!(shot(&d).await, 0, "shot {i}");
        }
        stop::kill_session_bounded(&d.state, 10.0).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn it_stays_through_navigation_and_goes_along_to_another_tab() {
        let Some(chrome) = chrome() else { return };
        let data = tempfile::tempdir().unwrap();
        let (d, page) = open(config(&chrome, data.path()), Show::Always).await;
        click(&d, "far").await;
        assert!(appears(&page).await, "after a click");
        go(&d, "<title>two</title><p>Two</p>").await;
        assert!(appears(&page).await, "in the next document");
        let (st, r) = act(&d, None, "navigate", json!({"url": html("<title>three</title><p>Three</p>"), "new_tab": true})).await;
        assert_eq!(st, 200, "{r}");
        let other = d.state.instance().unwrap().focused_page().await.unwrap();
        assert_ne!(other.target_id(), page.target_id());
        assert!(appears(&other).await, "in the new tab");
        stop::kill_session_bounded(&d.state, 10.0).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn each_agent_has_a_pointer_of_its_own() {
        let Some(chrome) = chrome() else { return };
        let data = tempfile::tempdir().unwrap();
        let (d, page) = open(config(&chrome, data.path()), Show::Always).await;
        assert_eq!(post(&d, "/handoff", None, json!({"to": "b", "co": true})).await.0, 200);
        act(&d, None, "mouse_move", json!({"x": 200, "y": 400})).await;
        act(&d, Some("b"), "mouse_move", json!({"x": 700, "y": 200})).await;
        let both = async |want: [bool; 2]| {
            let end = Instant::now() + Duration::from_secs(20);
            loop {
                let sent = page.cdp().begin("Page.captureScreenshot", json!({"format": "png"}), Some(page.session_id())).unwrap();
                let r = sent.answer("Page.captureScreenshot", Duration::from_secs(20)).await.unwrap();
                let seen = [COLOURS[0].1, COLOURS[1].1].map(|c| of_colour(r["data"].as_str().unwrap(), c));
                if seen.map(|n| n > 50) == want {
                    return;
                }
                assert!(Instant::now() < end, "{seen:?}, not {want:?}");
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        both([true, true]).await;
        let r = page.send("Page.captureScreenshot", json!({"format": "png"})).await.unwrap();
        assert_eq!([COLOURS[0].1, COLOURS[1].1].map(|c| of_colour(r["data"].as_str().unwrap(), c)), [0, 0], "a picture for an agent");
        both([true, true]).await;
        assert!(page.cdp().together().news("b").join(" ").contains("your pointer is violet"));
        page.cdp().leaves("b");
        both([true, false]).await;
        stop::kill_session_bounded(&d.state, 10.0).await;
    }

    /// A dialog holds the page's thread, which is the one that takes the
    /// cursor away: the frames of the live view keep it until then.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_picture_behind_a_dialog_does_not_show_it() {
        const PAGE: &str = "<title>d</title><body style='background:linear-gradient(90deg,#802,#24a)'>\
<button onclick=\"alert('there')\" style='position:absolute;left:500px;top:300px'>Open</button>";
        let Some(chrome) = chrome() else { return };
        let data = tempfile::tempdir().unwrap();
        let (d, page) = open(config(&chrome, data.path()), Show::Always).await;
        act(&d, None, "dialog_mode", json!({"mode": "manual"})).await;
        go(&d, PAGE).await;
        act(&d, None, "mouse_move", json!({"x": 700, "y": 500})).await;
        assert!(appears(&page).await);
        let mut shows = live_view(&d).await;
        let shown = tokio::time::timeout(Duration::from_secs(20), shows.recv()).await;
        assert_eq!(shown, Ok(Some(())), "the live view");
        let look = async {
            let inst = d.state.instance().unwrap();
            let end = Instant::now() + Duration::from_secs(10);
            while crate::input::pending_dialog(&d.state, &inst).is_none() {
                assert!(Instant::now() < end, "no dialog");
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            for i in 0..3 {
                // Chrome may take none until the dialog is closed.
                if let Ok(seen) = tokio::time::timeout(Duration::from_secs(3), picture(&page)).await {
                    assert_eq!(seen, 0, "picture {i}");
                }
            }
            page.send("Page.handleJavaScriptDialog", json!({"accept": true})).await.unwrap();
            assert_eq!(picture(&page).await, 0, "after it");
        };
        let press = act(&d, None, "mouse_click", json!({"x": 505, "y": 305, "straight": true}));
        tokio::join!(press, look);
        assert!(appears(&page).await, "back");
        stop::kill_session_bounded(&d.state, 10.0).await;
    }

    /// A page is handed mouse moves with its frames, not between them.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn mouse_moves_keep_the_pace_of_the_page() {
        const FRAMES: &str = r#"<body style="height:900px"><script>
let open = false; window.moves = 0; window.between = 0;
const ch = new MessageChannel();
ch.port1.onmessage = () => { if (open) between++; open = false; };
(function f() { open = false; requestAnimationFrame(f); })();
addEventListener('mousemove', () => { moves++; open = true; ch.port2.postMessage(0); }, true);
</script>"#;
        let Some(chrome) = chrome() else { return };
        let data = tempfile::tempdir().unwrap();
        let (d, page) = open(config(&chrome, data.path()), Show::Always).await;
        act(&d, None, "mouse_move", json!({"x": 300, "y": 300})).await;
        assert!(appears(&page).await);
        for document in ["the next", "the one after"] {
            go(&d, FRAMES).await;
            assert!(appears(&page).await);
            act(&d, None, "mouse_move", json!({"x": 900, "y": 600})).await;
            act(&d, None, "mouse_move", json!({"x": 100, "y": 100})).await;
            let r = page.evaluate("[moves, between]").await.unwrap();
            let (moves, between) = (r[0].as_i64().unwrap(), r[1].as_i64().unwrap());
            assert!(moves > 20 && between * 10 < moves, "{document} document: {between} of {moves} between frames");
        }
        stop::kill_session_bounded(&d.state, 10.0).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn nothing_is_there_without_a_window_or_when_turned_off() {
        let Some(chrome) = chrome() else { return };
        let data = tempfile::tempdir().unwrap();
        let (d, page) = open(config(&chrome, data.path()), Show::Visible).await;
        click(&d, "far").await;
        assert!(d.state.instance().unwrap().cursor().is_none() && page.cdp().cursor().is_none());
        let e = page.send("Overlay.highlightQuad", json!({"quad": [0, 0, 9, 0, 9, 9, 0, 9]})).await.unwrap_err();
        assert!(e.to_string().contains("enabled"), "the overlay was never turned on: {e}");
        stop::kill_session_bounded(&d.state, 10.0).await;
    }

    #[tokio::test]
    async fn the_wait_is_short_and_only_for_what_is_seen() {
        let (_a, b) = tokio::io::duplex(1 << 16);
        let (r, w) = tokio::io::split(b);
        let cdp = CdpClient::connect(r, w);
        let (_bus, rx) = broadcast::channel(4);
        let registry = Arc::new(TargetRegistry::default());
        assert!(Cursor::start(Show::Visible, true, &cdp, &registry, _bus.subscribe()).is_none());
        assert!(Cursor::start(Show::Off, false, &cdp, &registry, _bus.subscribe()).is_none());
        let c = Cursor::start(Show::Visible, false, &cdp, &registry, rx).unwrap();
        let lead = Duration::from_millis(50);
        for to in [(5.0, 5.0), (1900.0, 1000.0), (30.0, 20.0)] {
            let wait = c.head_for("s", to, lead);
            assert!(wait >= GLIDE_MIN && wait <= GLIDE_MAX, "{wait:?}");
        }
        tokio::time::sleep(GLIDE_MAX + lead).await;
        assert_eq!(c.head_for("s", (30.0, 20.0), lead), Duration::ZERO, "there already");
        let brisk = c.brisk();
        assert!(c.head_for("s", (1900.0, 1000.0), lead) <= GLIDE_BRISK, "one of several steps");
        drop(brisk);
        c.head_for("s", (30.0, 20.0), lead);
        tokio::time::sleep(GLIDE_MAX + lead).await;
        let quiet = c.quiet();
        assert_eq!(c.head_for("s", (900.0, 20.0), lead), Duration::ZERO, "a fast batch");
        drop(quiet);
        assert!(c.head_for("s", (30.0, 20.0), lead) > Duration::ZERO);
        let _covered = c.cover().await;
        assert_eq!(c.head_for("s", (900.0, 20.0), lead), Duration::ZERO, "the agent is looking");
    }

    /// Filled, so that it is a key on a dark page as well, not an empty box.
    #[test]
    fn the_sign_for_typing_is_as_solid_as_the_one_for_scrolling() {
        let now = Instant::now();
        let sign = |cue| State { colour: LIGHT, placed: true, cue: Some((cue, now)), ..State::default() }.look(now).mark.unwrap();
        let (typing, scroll) = (sign(Cue::Typing), sign(Cue::Scroll(1.0)));
        assert_eq!((typing.fill, typing.line), ((LIGHT, 100), (NIGHT, 100)));
        assert_eq!((scroll.fill, scroll.line), ((AMBER, 100), (NIGHT, 100)));
    }

    #[test]
    fn a_setting_turns_it_off() {
        let from = |env: Option<&str>, file: Value| {
            LaunchConfig::from_sources(|k| env.filter(|_| k == "MECCHA_BROWSER_CURSOR").map(str::to_string), Some(&file)).cursor
        };
        assert_eq!(from(None, json!({})), Show::Visible);
        assert_eq!(from(None, json!({"cursor": false})), Show::Off);
        assert_eq!(from(Some("0"), json!({})), Show::Off);
        assert_eq!(from(Some("1"), json!({"cursor": false})), Show::Visible);
    }
}
