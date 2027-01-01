//! A thing taken along with the button down, from the press to the release.
//! It can stand still on its way ([`super::hands`]): the button stays down,
//! and the agent says whether it goes on, is put back, or is dropped where it
//! is. Whatever ends the call puts it back too: no button stays down behind
//! anybody's back.

use super::super::capture::change::{change, still, Lookout};
use super::super::capture::img;
use super::super::capture::region::Clip;
use super::super::capture::rest;
use super::super::cdp::{CdpClient, EventFilter, EventStream};
use super::super::daemon_state::DaemonState;
use super::super::session::Page;
use super::super::traits::{ActionCtx, ActionError, ActionResult};
use super::hands::{Hands, HELD, STANDS};
use super::together::Hand;
use super::heard::Heard;
use super::mouse::{came, mouse_event, sleep_s};
use super::num::PyNum;
use super::press::Lies;
use super::reach::{pressed, Ear};
use super::state::set_mouse_pos;
use super::stealth_timer::report_stealth_delay;
use super::targeting::send;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// With less than this to go a drag is not held: it is over as soon.
const ALL_BUT_DONE: Duration = Duration::from_millis(150);
/// The words that say what becomes of a drag that stands.
pub const WORDS: [&str; 3] = ["go on", "put back", "drop"];
/// A page that does not answer is not waited for longer.
const PATIENCE: Duration = Duration::from_millis(2_500);
/// The world a page cannot see, in which a click is kept from it.
const WORLD: &str = "meccha-hands";

/// Keeps the click from the page that a release at the point would be, until
/// it is undone; `false` where that cannot be done from here.
const NO_CLICK: &str = "(x, y) => { const all = []; const undo = () => { all.forEach(([w, f]) => w.removeEventListener('click', f, true)); }; window.mecchaUndo = undo; setTimeout(undo, 3000); \
for (let w = window; ;) { const f = (e) => { e.preventDefault(); e.stopImmediatePropagation(); }; w.addEventListener('click', f, true); all.push([w, f]); \
const at = w.document.elementFromPoint(x, y); if (!at || !/^(iframe|frame|embed|object)$/i.test(at.localName)) return true; \
let inner = null; try { inner = at.contentDocument && at.contentWindow; } catch (_) {} if (!inner) { undo(); return false; } \
const r = at.getBoundingClientRect(); x -= r.left + at.clientLeft; y -= r.top + at.clientTop; w = inner; } }";

/// What is needed to let go of a thing that is held.
#[derive(Clone)]
pub(crate) struct Grip {
    /// Whose it is, whoever has the turn when it is put back.
    pub hand: Hand,
    pub cdp: CdpClient,
    pub sid: String,
    /// The page's own frame.
    pub frame: String,
    pub button: &'static str,
    pub mods: i64,
    pub from: (f64, f64),
    pub at: (f64, f64),
    /// What the page put into its own drag, once the browser has started one.
    pub data: Option<Value>,
}

impl Grip {
    /// Back to where it was taken, and let go there. The browser's own drag is
    /// broken off, as Esc does.
    pub async fn back(&self) {
        let send = |method: &'static str, params: Value| self.cdp.send_timeout(method, params, Some(&self.sid), PATIENCE);
        let act = |method: &'static str, params: Value| self.cdp.send_as(&self.hand, method, params, &self.sid, PATIENCE);
        if let Some(data) = &self.data {
            let _ = act("Input.dispatchDragEvent", json!({"type": "dragCancel", "x": self.at.0, "y": self.at.1, "data": data, "modifiers": self.mods})).await;
        }
        let mouse = |kind: &str, (x, y): (f64, f64), buttons: i64| {
            json!({"type": kind, "x": x, "y": y, "button": self.button, "buttons": buttons, "clickCount": 1, "modifiers": self.mods})
        };
        let half = ((self.at.0 + self.from.0) / 2.0, (self.at.1 + self.from.1) / 2.0);
        let bit = super::mouse::button_bit(self.button).unwrap_or(1);
        for place in [half, self.from] {
            let _ = act("Input.dispatchMouseEvent", mouse("mouseMoved", place, bit)).await;
        }
        // Let go where it was pressed it would be a click, which nobody meant.
        let world = send("Page.createIsolatedWorld", json!({"frameId": self.frame, "worldName": WORLD})).await.ok().and_then(|w| w["executionContextId"].as_i64());
        let ask = |code: String| send("Runtime.evaluate", json!({"expression": code, "contextId": world, "returnByValue": true}));
        let quiet = match world {
            Some(_) => ask(format!("({NO_CLICK})({}, {})", self.from.0, self.from.1)).await.is_ok_and(|v| v.pointer("/result/value") == Some(&json!(true))),
            None => false,
        };
        // Outside the page nothing is clicked on.
        let _ = act("Input.dispatchMouseEvent", mouse("mouseReleased", if quiet { self.from } else { (-1.0, -1.0) }, 0)).await;
        if quiet {
            let _ = ask("window.mecchaUndo()".into()).await;
        }
    }
}

/// A picture of the page, taken beside something else.
pub(super) struct Before(tokio::task::JoinHandle<Option<(Vec<u8>, Clip)>>);

impl Before {
    pub fn take(page: &Page) -> Before {
        let page = page.clone();
        Before(tokio::spawn(async move {
            let on = Lookout::new(&page, None).await.ok()?;
            Some((on.raw().await.ok()?, on.region))
        }))
    }
}

impl Drop for Before {
    fn drop(&mut self) {
        self.0.abort();
    }
}

enum Ran {
    Done,
    Stands,
}

pub(super) struct Drag {
    grip: Grip,
    page: Page,
    hands: Arc<Hands>,
    drags: Option<EventStream>,
    start: (PyNum, PyNum),
    /// `None`: a button the agent pressed itself, with nowhere to go yet.
    to: Option<(PyNum, PyNum)>,
    /// The points still to pass, and how long to stay at each, in seconds.
    left: VecDeque<(PyNum, PyNum, f64)>,
    passed: (u32, Duration),
    /// The way of `drag_native`: the browser's drag from the start, with data
    /// of its own (`made`) where the page has none.
    native: Option<i64>,
    made: bool,
    /// The end is noted as the pointer's place before it is let go.
    noted: bool,
    /// The button is down.
    down: bool,
    /// What it was pressed on.
    lies: Option<Lies>,
    before: Option<Before>,
    heard: Option<Heard>,
    ear: Option<Ear>,
}

impl Drop for Drag {
    fn drop(&mut self) {
        let (true, Ok(rt)) = (self.down, tokio::runtime::Handle::try_current()) else { return };
        let grip = self.grip.clone();
        self.grip.cdp.gates().take_up(None);
        rt.spawn(async move {
            grip.back().await;
            let _ = send(&grip.cdp, "Input.setInterceptDrags", json!({"enabled": false}), Some(&grip.sid)).await;
        });
    }
}

impl Drag {
    /// The button goes down at `start`; what the page lets be dragged is
    /// caught where the browser starts to drag it, which with a window the
    /// system would take over.
    #[allow(clippy::too_many_arguments)]
    pub async fn press(ctx: &ActionCtx, cdp: &CdpClient, sid: &str, mods: i64, start: (PyNum, PyNum), to: (PyNum, PyNum), heard: Option<Heard>, ear: Option<Ear>, before: Option<Before>) -> Result<Drag, ActionError> {
        let drags = cdp.subscribe(EventFilter::method("Input.dragIntercepted").session(sid.to_string()));
        send(cdp, "Input.setInterceptDrags", json!({"enabled": true}), Some(sid)).await?;
        let from = (start.0.f(), start.1.f());
        let mut drag = Drag {
            grip: Grip { hand: Hand { who: cdp.together().whose_turn(), order: false }, cdp: cdp.clone(), sid: sid.to_string(), frame: ctx.page.target_id().to_string(), button: "left", mods, from, at: from, data: None },
            page: ctx.page.clone(),
            hands: ctx.state.ext::<Hands>(),
            drags: Some(drags),
            start,
            to: Some(to),
            left: VecDeque::new(),
            passed: (0, Duration::ZERO),
            native: None,
            made: false,
            noted: false,
            down: false,
            lies: None,
            // One that is not there by now would show what the press did.
            before: before.filter(|b| b.0.is_finished()),
            heard,
            ear,
        };
        let event = json!({"type": "mousePressed", "x": start.0.to_json(), "y": start.1.to_json(), "button": "left", "buttons": 1, "clickCount": 1, "modifiers": mods});
        // Given up in the middle of it, the button may be down.
        drag.down = true;
        let pressed = mouse_event(cdp, sid, event).await;
        let came = match pressed {
            Ok(()) => came(cdp, sid, &drag.heard, "left", start.0, start.1).await,
            Err(e) => Err(e),
        };
        if let Err(e) = came {
            drag.down = false;
            drag.disarm().await?;
            return Err(e);
        }
        Ok(drag)
    }

    /// The way it goes; `noted`: see [`Drag::noted`].
    pub fn along(mut self, way: impl IntoIterator<Item = (PyNum, PyNum, f64)>, noted: bool) -> Drag {
        self.left = way.into_iter().collect();
        self.noted = noted;
        self
    }

    /// With the button down to that point, before it is known whether the
    /// browser drags by itself.
    pub async fn pull(&mut self, to: (PyNum, PyNum)) -> Result<(), ActionError> {
        self.mouse("mouseMoved", to, 1).await?;
        self.grip.at = (to.0.f(), to.1.f());
        Ok(())
    }

    /// One of `drag_native`, in `steps`, after the browser has or has not
    /// started a drag of the page's.
    pub async fn native(mut self, steps: i64, data: Option<Value>, instead: Value, at: (PyNum, PyNum)) -> Result<Drag, ActionError> {
        self.made = data.is_none();
        self.grip.data = Some(data.unwrap_or(instead));
        self.native = Some(steps);
        self.drag("dragEnter", at).await?;
        Ok(self)
    }

    pub fn drags(&mut self) -> Option<&mut EventStream> {
        self.drags.as_mut()
    }

    /// A button the agent has pressed itself and left down.
    fn by_hand_of(hands: Arc<Hands>, page: Page, grip: Grip) -> Drag {
        let start = (PyNum::Float(grip.from.0), PyNum::Float(grip.from.1));
        Drag {
            page,
            hands,
            drags: None,
            start,
            to: None,
            left: VecDeque::new(),
            passed: (0, Duration::ZERO),
            native: None,
            made: false,
            noted: true,
            down: true,
            lies: None,
            before: None,
            heard: None,
            ear: None,
            grip,
        }
    }

    pub fn by_hand(&self) -> bool {
        self.to.is_none()
    }

    /// The agent has the button in its own hands again.
    pub fn let_be(mut self) -> Grip {
        self.down = false;
        self.grip.cdp.stands(&self.grip.sid, false);
        self.grip.cdp.gates().take_up(self.lies.take());
        self.grip.clone()
    }

    async fn disarm(&self) -> Result<(), ActionError> {
        if self.drags.is_none() {
            return Ok(());
        }
        send(&self.grip.cdp, "Input.setInterceptDrags", json!({"enabled": false}), Some(&self.grip.sid)).await.map(|_| ())
    }

    async fn drag(&self, kind: &str, (x, y): (PyNum, PyNum)) -> Result<(), ActionError> {
        let event = json!({"type": kind, "x": x.to_json(), "y": y.to_json(), "data": self.grip.data, "modifiers": self.grip.mods});
        send(&self.grip.cdp, "Input.dispatchDragEvent", event, Some(&self.grip.sid)).await.map(|_| ())
    }

    async fn mouse(&self, kind: &str, (x, y): (PyNum, PyNum), buttons: i64) -> Result<(), ActionError> {
        let mut event = json!({"type": kind, "x": x.to_json(), "y": y.to_json(), "button": self.grip.button, "buttons": buttons, "modifiers": self.grip.mods});
        if buttons == 0 {
            event["clickCount"] = json!(1);
        }
        mouse_event(&self.grip.cdp, &self.grip.sid, event).await
    }

    fn started(&mut self) -> bool {
        self.grip.data = self.drags.as_mut().and_then(EventStream::try_recv).and_then(|e| e.params.get("data").cloned());
        self.grip.data.is_some()
    }

    /// With the button down to that point.
    pub async fn to(&mut self, to: (PyNum, PyNum)) -> Result<(), ActionError> {
        let dragged = self.grip.data.is_some();
        // The browser sends no more of the mouse once it drags by itself.
        if !dragged || self.made {
            self.pull(to).await?;
        }
        self.grip.at = (to.0.f(), to.1.f());
        if dragged {
            self.drag("dragOver", to).await
        } else if self.started() {
            self.drag("dragEnter", to).await
        } else {
            Ok(())
        }
    }

    async fn release(&mut self, at: (PyNum, PyNum)) -> Result<(), ActionError> {
        if self.grip.data.is_none() {
            if let Some(drags) = &mut self.drags {
                // One that started with the last move.
                self.grip.data = drags.wait_for(Duration::from_millis(30), |_| true).await.ok().flatten().and_then(|e| e.params.get("data").cloned());
                if self.grip.data.is_some() {
                    self.drag("dragEnter", at).await?;
                }
            }
        }
        if self.grip.data.is_some() {
            if self.native.is_none() {
                self.drag("dragOver", at).await?;
            }
            // A drop that is refused is put back by the gate.
            let dropped = self.drag("drop", at).await;
            if dropped.is_err() {
                self.down = false;
                return dropped;
            }
        }
        let released = self.mouse("mouseReleased", at, 0).await;
        self.down = false;
        released
    }

    /// How long the rest of the way takes, by what it took so far.
    fn remains(&self) -> Duration {
        let (points, took) = self.passed;
        match points {
            0 => Duration::from_secs_f64(self.left.iter().map(|(_, _, s)| s + 0.005).sum()),
            _ => took / points * self.left.len() as u32,
        }
    }

    async fn run(&mut self, ctx: &ActionCtx) -> Result<Ran, ActionError> {
        while let Some(&(x, y, delay)) = self.left.front() {
            if self.hands.held() && self.remains() >= ALL_BUT_DONE {
                return Ok(Ran::Stands);
            }
            let from = Instant::now();
            self.to((x, y)).await?;
            self.left.pop_front();
            if delay > 0.0 {
                sleep_s(delay).await;
                report_stealth_delay(delay);
            }
            self.passed = (self.passed.0 + 1, self.passed.1 + from.elapsed());
        }
        let to = self.to.unwrap_or((PyNum::Float(self.grip.at.0), PyNum::Float(self.grip.at.1)));
        if self.noted {
            set_mouse_pos(ctx, to.0, to.1);
        }
        self.release(to).await?;
        Ok(Ran::Done)
    }

    /// From where it is to its end, or until the hands are held.
    pub async fn carry(mut self, ctx: &ActionCtx) -> Result<ActionResult, ActionError> {
        match self.run(ctx).await {
            Ok(Ran::Stands) => {
                set_mouse_pos(ctx, PyNum::Float(self.grip.at.0), PyNum::Float(self.grip.at.1));
                Ok(ActionResult::content(format!("{HELD} {}", self.stand(&ctx.state))))
            }
            Ok(Ran::Done) => {
                let held = self.hands.held();
                self.ended(ctx).await?;
                let said = self.done();
                Ok(ActionResult::content(if held { format!("{said} (the person wrote when it was all but done, so it went to its end)") } else { said }))
            }
            Err(e) => {
                self.disarm().await?;
                Err(e)
            }
        }
    }

    async fn ended(&mut self, ctx: &ActionCtx) -> Result<(), ActionError> {
        self.disarm().await?;
        pressed(&self.ear, self.start.0, self.start.1).await?;
        if let (Some(to), Some(_)) = (self.to, self.native) {
            set_mouse_pos(ctx, to.0, to.1);
        }
        Ok(())
    }

    fn done(&self) -> String {
        let (sx, sy) = self.start;
        let (ex, ey) = self.to.unwrap_or((PyNum::Float(self.grip.at.0), PyNum::Float(self.grip.at.1)));
        match self.native {
            Some(steps) => super::super::pyfmt::py_json(&json!({
                "from": [sx.to_json(), sy.to_json()],
                "to": [ex.to_json(), ey.to_json()],
                "steps": steps,
                "page_started_drag": !self.made,
            })),
            None => format!("dragged ({sx},{sy})->({ex},{ey}){}", if self.grip.data.is_some() { "; the page took it as its own drag and drop" } else { "" }),
        }
    }

    /// It stands from here on. What to say of it.
    fn stand(mut self, state: &Arc<DaemonState>) -> String {
        // Another agent's press in between must not be taken for this one's.
        self.lies = self.grip.cdp.gates().lay_down();
        // Nobody else gets the mouse of this page, and it stays down when the
        // call is over.
        self.grip.cdp.stands(&self.grip.sid, true);
        let (said, hands) = (self.told(), self.hands.clone());
        hands.stand(state, self);
        said
    }

    /// What is held, where, and the words that say what becomes of it.
    pub fn told(&self) -> String {
        let (at, from) = (point(self.grip.at), point(self.grip.from));
        let what = match (self.to, self.lies.as_ref().and_then(Lies::name)) {
            (Some((x, y)), Some(name)) => format!("\"{name}\", which you drag from {from} to ({x},{y}), stands still at {at} with the button down."),
            (Some((x, y)), None) => format!("What you drag from {from} to ({x},{y}) stands still at {at} with the button down."),
            (None, _) => format!("The mouse button that went down at {from} is still down, at {at}."),
        };
        let on = if self.to.is_some() { "goes on to the end" } else { "leaves it to your mouse_move and mouse_up" };
        let word = |w: &str| json!({"action": "drag", "do": w});
        format!("{what} Decide: {} {on}, {} takes it back to where it began, {} lets go where it is. After {} s it is put back by itself.", word(WORDS[0]), word(WORDS[1]), word(WORDS[2]), STANDS.as_secs())
    }

    /// Where it began and where it is let go, by the word that is said to it.
    pub fn leads(&self, word: &str) -> [f64; 4] {
        let (from, at) = (self.grip.from, self.grip.at);
        let end = match (word_of(word), self.to) {
            (Some("go on"), Some((x, y))) => (x.f(), y.f()),
            (Some("put back"), _) | (Some("go on"), None) => from,
            _ if self.hardly_moved() => from,
            _ => at,
        };
        [from.0, from.1, end.0, end.1]
    }

    /// Let go here it would press what it was taken from, which nobody has
    /// judged: it was only to be taken along.
    fn hardly_moved(&self) -> bool {
        let (from, at) = (self.grip.from, self.grip.at);
        !self.by_hand() && (from.0 - at.0).hypot(from.1 - at.1) <= 10.0
    }

    async fn put_back(&mut self) -> String {
        self.down = false;
        self.lies = None;
        self.grip.cdp.gates().take_up(None);
        // To its end, also when nobody waits for the answer any more.
        let grip = self.grip.clone();
        let _ = tokio::spawn(async move { grip.back().await }).await;
        let _ = self.disarm().await;
        let how = match &self.grip.data {
            Some(_) if !self.made => "the browser's drag was broken off, as with Esc, and nothing was dropped".to_string(),
            _ => format!("it went back to {} and was let go there, without a click", point(self.grip.from)),
        };
        format!("{how}; {}", self.compared().await)
    }

    /// The same for a page that may rest between two calls.
    pub async fn put_back_awake(&mut self, state: &Arc<DaemonState>) -> String {
        rest::raise(state, &self.page).await;
        self.put_back().await
    }

    /// Whether the page looks as it did before the drag.
    async fn compared(&mut self) -> String {
        let before = match self.before.as_mut().map(|b| &mut b.0) {
            Some(task) => task.await.ok().flatten(),
            None => None,
        };
        let Some((png, region)) = before else { return "how the page looked before was not kept: look whether it is as it was".into() };
        // What flies back has a moment to arrive.
        let _ = still(&self.page, None, Duration::from_millis(200), Duration::from_millis(1_500)).await;
        let now = match Lookout::new(&self.page, Some(region)).await {
            Ok(on) => on.look().await.ok(),
            Err(_) => None,
        };
        let (Ok(before), Some(now)) = (img::open(&png).map(|p| p.rgb()), now) else { return "the page could not be compared with how it was: look at it".into() };
        match change(&before, &now, region, 16) {
            None => "the page looks as it did before".into(),
            Some(c) => {
                let [x, y, w, h] = c.area.map(|v| v.round() as i64);
                format!("the page does not look as it did before: {}% of it differs, at left {x}, top {y}, {w} wide, {h} high", c.percent)
            }
        }
    }
}

fn point((x, y): (f64, f64)) -> String {
    format!("({},{})", x.round(), y.round())
}

/// `go_on`, `Put back`: the word that is meant.
fn word_of(said: &str) -> Option<&'static str> {
    let said = said.trim().to_lowercase().replace(['_', '-'], " ");
    WORDS.into_iter().find(|w| *w == said)
}

/// What the agent says of the drag that stands.
pub(super) async fn told(ctx: &ActionCtx, said: &str) -> Result<ActionResult, ActionError> {
    let Some(word) = word_of(said) else {
        return Err(ActionError::value(format!("do is one of \"{}\"; nothing done", WORDS.join("\", \""))));
    };
    let hands = ctx.state.ext::<Hands>();
    let Some(mut drag) = hands.take() else { return Err(ActionError::value("no drag is held; nothing done")) };
    if word == "put back" || word == "drop" && drag.hardly_moved() {
        let said = drag.put_back().await;
        set_mouse_pos(ctx, drag.start.0, drag.start.1);
        return Ok(ActionResult::content(format!("Put back: {said}")));
    }
    if word == "go on" && drag.by_hand() {
        let at = point(drag.grip.at);
        hands.button_down(drag.let_be());
        return Ok(ActionResult::content(format!("The button is still down at {at}: mouse_move and mouse_up go on with it")));
    }
    drag.grip.cdp.gates().take_up(drag.lies.take());
    if word == "drop" {
        drag.left.clear();
        drag.to = Some((PyNum::Float(drag.grip.at.0), PyNum::Float(drag.grip.at.1)));
    }
    drag.passed = (0, Duration::ZERO);
    drag.carry(ctx).await
}

/// After the hands were held: a button the agent had pressed itself and left
/// down stands too. What to say of it.
pub async fn button_stands(state: &Arc<DaemonState>) -> Option<String> {
    let hands = state.ext::<Hands>();
    let grip = hands.take_button()?;
    let page = state.instance()?.page(&grip.frame).await.ok()?;
    Some(Drag::by_hand_of(hands, page, grip).stand(state))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_words_are_read_as_they_are_meant() {
        assert_eq!(word_of(" Go_on "), Some("go on"));
        assert_eq!(word_of("put-back"), Some("put back"));
        assert_eq!(word_of("drop"), Some("drop"));
        assert_eq!(word_of("release"), None);
    }
}
